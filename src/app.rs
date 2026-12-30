//! The interface: what each button does, and what happens when recordings start and finish.

use crate::win::{
    Handle, audio, clipboard,
    ffmpeg::{self, Ended, Facts},
    input::Shortcut,
    log,
    recorder::{Event, Options, Recorder, Take},
    settings::{self, LIMITS, RATES, REPLAYS, Settings},
    shell::{Command, Shell, State, Switch},
    targets::{self, Monitor, Rect, Target, Window},
    wide,
};
use crate::editor::Editor;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Image, ModelRc, PhysicalPosition, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel, Model, Weak};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use taketwo_core::formats::{FORMATS, Format, format};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, RECT, WPARAM},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow},
        System::{
            Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree},
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
        },
        UI::{
            Input::KeyboardAndMouse::ReleaseCapture,
            Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH, ShellExecuteW},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

slint::include_modules!();

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAP: (f64, f64) = (460.0, 206.0);

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
}

/// Runs something on the interface's thread.
fn ui(f: impl FnOnce(&Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || APP.with(|a| a.get().map(f).unwrap_or_default()));
}

struct App {
    ui: MainWindow,
    bar: RefCell<Option<RecordingBar>>,
    bar_timer: Timer,
    settings: RefCell<Settings>,
    monitors: RefCell<Vec<Monitor>>,
    windows: RefCell<Vec<Window>>,
    pictures: RefCell<HashMap<Handle, Image>>,
    picked: Cell<Handle>,
    mics: RefCell<Vec<(String, String)>>,
    recorder: RefCell<Option<Recorder>>,
    starting: Cell<bool>,
    take: RefCell<Option<Take>>,
    saved: RefCell<Option<PathBuf>>,
    exported: Cell<bool>,
    exporting: RefCell<Option<Arc<AtomicBool>>>,
    close_when_done: Cell<bool>,
    looking: Arc<AtomicBool>,
    in_front: Cell<bool>,
    menu: Arc<Mutex<State>>,
    shell: Shell,
    placed: Cell<bool>,
    replay: RefCell<Option<Recorder>>,
    /// Which run of instant replay is the current one, when it began, and how often it ended early.
    replay_run: Cell<u64>,
    replay_began: Cell<Option<Instant>>,
    replay_trouble: Cell<u32>,
    replay_timer: Timer,
    replay_saving: Cell<bool>,
    taken: RefCell<Vec<Shortcut>>,
    editor: RefCell<Option<Rc<Editor>>>,
}

pub fn run(background: bool) {
    std::panic::set_hook(Box::new(|p| log::write(format_args!("Crash: {p}"))));
    // Already running: bring that window forward instead.
    let show = unsafe { CreateEventW(None, false, false, w!("Taketwo.Show")) };
    let first = unsafe { GetLastError() } != ERROR_ALREADY_EXISTS;
    if let Ok(show) = show {
        if !first {
            if !background {
                let _ = unsafe { SetEvent(show) };
            }
            return;
        }
        let show = Handle(show.0 as _);
        std::thread::spawn(move || {
            while unsafe { WaitForSingleObject(windows::Win32::Foundation::HANDLE(show.0 as _), INFINITE) }.0 == 0 {
                ui(|a| a.come_forward());
            }
        });
    }
    if let Err(e) = open(background) {
        log::write(format_args!("The window could not open: {e}"));
        unsafe { MessageBoxW(None, &wide(format!("Taketwo couldn't open its window.\n\n{e}")), w!("Taketwo"), MB_ICONERROR) };
    }
}

fn open(background: bool) -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select()?;
    let menu = Arc::new(Mutex::new(State::default()));
    let app = Rc::new(App {
        ui: MainWindow::new()?,
        bar: RefCell::default(),
        bar_timer: Timer::default(),
        settings: RefCell::new(Settings::load()),
        monitors: RefCell::default(),
        windows: RefCell::default(),
        pictures: RefCell::default(),
        picked: Cell::default(),
        mics: RefCell::default(),
        recorder: RefCell::default(),
        starting: Cell::default(),
        take: RefCell::default(),
        saved: RefCell::default(),
        exported: Cell::default(),
        exporting: RefCell::default(),
        close_when_done: Cell::default(),
        looking: Arc::default(),
        in_front: Cell::default(),
        menu: menu.clone(),
        shell: Shell::start(menu, |c| ui(move |a| a.command(c))),
        placed: Cell::default(),
        replay: RefCell::default(),
        replay_run: Cell::default(),
        replay_began: Cell::default(),
        replay_trouble: Cell::default(),
        replay_timer: Timer::default(),
        replay_saving: Cell::default(),
        taken: RefCell::default(),
        editor: RefCell::default(),
    });
    APP.with(|a| a.set(app.clone()).ok());
    app.connect();
    app.load_settings();
    app.set_keys();
    let _ = fs::remove_dir_all(ffmpeg::session().join("replay"));
    std::thread::spawn(|| match ffmpeg::path() {
        Ok(_) => _ = ffmpeg::best_encoder(),
        Err(e) => log::write(format_args!("FFmpeg: {e}")),
    });
    if !background {
        app.ui.show()?;
        app.fit_screen();
    }
    app.load_targets();
    app.recover();
    app.run_replay();
    let ticker = Timer::default();
    let ticks = Cell::new(0u32);
    let weak = Rc::downgrade(&app);
    ticker.start(TimerMode::Repeated, Duration::from_millis(500), move || {
        if let Some(a) = weak.upgrade() {
            ticks.set(ticks.get() + 1);
            a.tick(ticks.get().is_multiple_of(4));
        }
    });
    slint::run_event_loop_until_quit()?;
    app.stop_replay();
    app.shell.close();
    // Give instant replay a moment to clear up after itself.
    std::thread::sleep(Duration::from_millis(300));
    let _ = fs::remove_dir_all(ffmpeg::session().join("replay"));
    Ok(())
}

pub fn window_of(w: &slint::Window) -> Option<Handle> {
    match w.window_handle().window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(Handle(h.hwnd.get())),
        _ => None,
    }
}

/// Leaves a window out of recordings while you still see it (Windows 10 2004 and later).
fn hide_from_video(w: Handle, on: bool) {
    let _ = unsafe { SetWindowDisplayAffinity(w.window(), if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }) };
}

pub fn image(width: u32, height: u32, rgba: &[u8]) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, width, height))
}

pub fn list<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from_iter(items))
}

/// Changes only the rows that are different, so lists don't jump back to the top.
fn update<T: Clone + PartialEq + 'static>(model: &ModelRc<T>, now: Vec<T>) -> Option<ModelRc<T>> {
    if model.row_count() != now.len() {
        return Some(list(now));
    }
    for (i, v) in now.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&v) {
            model.set_row_data(i, v);
        }
    }
    None
}

fn length(s: f64) -> String {
    if s < 60.0 { format!("{s:.1} seconds") } else { format!("{} min {} sec", s as u64 / 60, s as u64 % 60) }
}

fn size(b: u64) -> String {
    match b {
        0..0x10_0000 => format!("{} KB", (b / 1024).max(1)),
        0x10_0000..0x4000_0000 => format!("{:.1} MB", b as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", b as f64 / 1_073_741_824.0),
    }
}

fn pixels(r: &Rect) -> String {
    format!("{} × {}", r.width(), r.height())
}

fn shell_open(file: &Path) {
    unsafe { ShellExecuteW(None, w!("open"), &wide(file), None, None, SW_SHOWNORMAL) };
}

impl App {
    fn connect(self: &Rc<Self>) {
        let u = &self.ui;
        macro_rules! on {
            ($event:ident, |$a:ident $(, $x:ident)*| $body:expr) => {{
                let weak = Rc::downgrade(self);
                u.$event(move |$($x),*| if let Some($a) = weak.upgrade() { $body; });
            }};
        }
        on!(on_pick_mode, |a, m| {
            a.settings.borrow_mut().mode = m.into();
            a.settings.borrow().save();
            a.load_targets()
        });
        on!(on_pick_screen, |a, i| {
            if let Some(m) = a.monitors.borrow().get(i as usize) {
                a.picked.set(m.handle);
            }
            if a.mode() == "full" && a.monitors.borrow().len() > 1 {
                a.settings.borrow_mut().mode = "monitor".into();
                a.settings.borrow().save();
            }
            a.load_targets()
        });
        on!(on_pick_window, |a, i| {
            a.ui.set_window(i);
            a.describe()
        });
        on!(on_toggle, |a, what| a.toggle(match what.as_str() {
            "cursor" => Switch::Cursor,
            "sound" => Switch::Sound,
            "microphone" => Switch::Microphone,
            "copy" => Switch::Copy,
            "replay" => Switch::Replay,
            other => return a.toggle_setting(other),
        }));
        on!(on_make_fit, |a, mb| a.export(&FORMATS[0], mb.parse().unwrap_or(0), false));
        on!(on_edit, |a| a.edit());
        on!(on_save_replay, |a| a.save_replay());
        on!(on_page_changed, |a| a.keep_on_screen());
        on!(on_listen, |a, i| a.listen(i));
        on!(on_heard, |a, k| a.heard(&k));
        on!(on_options_changed, |a| a.options_changed());
        on!(on_record, |a| a.start(None));
        on!(on_change_folder, |a| a.change_folder());
        on!(on_again, |a| a.show_setup());
        on!(on_cancel, |a| if let Some(c) = &*a.exporting.borrow() {
            c.store(true, Ordering::Relaxed)
        });
        on!(on_play, |a| if let Some(f) = &*a.saved.borrow() {
            shell_open(f)
        });
        on!(on_show, |a| if let Some(f) = &*a.saved.borrow() {
            let args = format!("/select,\"{}\"", f.display());
            unsafe { ShellExecuteW(None, None, w!("explorer.exe"), &wide(args), None, SW_SHOWNORMAL) };
        });
        on!(on_copy_file, |a| a.copy_saved());
        on!(on_export, |a, id| a.export(format(&id), 0, false));
        let weak = Rc::downgrade(self);
        u.window().on_close_requested(move || {
            if let Some(a) = weak.upgrade() {
                a.tuck_away();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    // ---- Choosing what to record ----

    fn mode(&self) -> &'static str {
        match self.settings.borrow().mode.as_str() {
            "window" => "window",
            "monitor" => "monitor",
            _ => "full",
        }
    }

    fn load_settings(&self) {
        let (u, s) = (&self.ui, self.settings.borrow().clone());
        u.set_formats(list(FORMATS.iter().map(|f| SharedString::from(f.name))));
        u.set_format_index(FORMATS.iter().position(|f| f.id == s.format).unwrap_or(0) as i32);
        u.set_rates(list(RATES.iter().map(|r| SharedString::from(format!("{r} fps")))));
        u.set_rate_index(RATES.iter().position(|&r| r == s.fps).unwrap_or(1) as i32);
        u.set_quality_index(s.quality as i32);
        u.set_version(format!("Taketwo {VERSION}").into());
        u.set_limits(list(LIMITS.iter().map(|&m| SharedString::from(if m == 0 { "No limit".into() } else { format!("{m} MB") }))));
        u.set_limit_index(LIMITS.iter().position(|&m| m == s.size_limit).unwrap_or(0) as i32);
        u.set_lengths(list(REPLAYS.iter().map(|r| SharedString::from(r.1))));
        u.set_length_index(REPLAYS.iter().position(|r| r.0 == s.replay_seconds).unwrap_or(1) as i32);
        u.set_replay_screens(list(std::iter::once("Main screen".into()).chain(targets::monitors().iter().map(|m| SharedString::from(format!("Monitor {}", m.number))))));
        u.set_replay_screen(s.replay_monitor as i32);
        u.set_sizes(list([10, 25, 50, 100].map(|m| Chip { name: format!("Under {m} MB").into(), id: m.to_string().into() })));
        u.set_at_start(settings::starts_with_windows());
        self.show_options();
    }

    fn load_targets(&self) {
        let mode = self.mode();
        self.ui.set_mode(mode.into());
        let now = targets::monitors();
        if !now.iter().any(|m| m.handle == self.picked.get()) {
            self.picked.set(now.iter().find(|m| m.primary).or(now.first()).map_or(Handle::default(), |m| m.handle));
        }
        *self.monitors.borrow_mut() = now;
        if mode == "window" {
            let chosen = self.windows.borrow().get(self.ui.get_window() as usize).map(|w| w.handle);
            let now = targets::windows();
            let at = now.iter().position(|w| Some(w.handle) == chosen).or((!now.is_empty()).then_some(0));
            self.ui.set_window(at.map_or(-1, |i| i as i32));
            *self.windows.borrow_mut() = now;
        }
        self.draw();
        self.describe();
        self.look();
    }

    /// Puts the monitors or windows, and their latest pictures, on the page.
    fn draw(&self) {
        let pictures = self.pictures.borrow();
        let picture = |h: Handle| pictures.get(&h).cloned().unwrap_or_default();
        if self.mode() == "window" {
            let rows = self.windows.borrow().iter().map(|w| WindowRow { title: w.title.as_str().into(), app: w.app.as_str().into(), picture: picture(w.handle) }).collect();
            if let Some(m) = update(&self.ui.get_windows(), rows) {
                self.ui.set_windows(m);
            }
            return;
        }
        let monitors = self.monitors.borrow();
        let all = targets::union(&monitors);
        if all.width() < 1 || all.height() < 1 {
            return;
        }
        let k = (MAP.0 / f64::from(all.width())).min(MAP.1 / f64::from(all.height()));
        let (ox, oy) = ((MAP.0 - f64::from(all.width()) * k) / 2.0, (MAP.1 - f64::from(all.height()) * k) / 2.0);
        let screens = monitors
            .iter()
            .map(|m| Screen {
                label: format!("Monitor {}", m.number).into(),
                picture: picture(m.handle),
                on: self.mode() == "full" || m.handle == self.picked.get(),
                x: (ox + f64::from(m.bounds.left - all.left) * k + 2.0) as f32,
                y: (oy + f64::from(m.bounds.top - all.top) * k + 2.0) as f32,
                width: (f64::from(m.bounds.width()) * k - 4.0) as f32,
                height: (f64::from(m.bounds.height()) * k - 4.0) as f32,
            })
            .collect();
        if let Some(m) = update(&self.ui.get_screens(), screens) {
            self.ui.set_screens(m);
        }
    }

    fn describe(&self) {
        let monitors = self.monitors.borrow();
        let text = match (self.mode(), monitors.len()) {
            ("window", _) => if self.ui.get_window() >= 0 { "Only this window is recorded".into() } else { "Pick a window".into() },
            ("monitor", _) => monitors.iter().find(|m| m.handle == self.picked.get()).map(|m| format!("Monitor {}, {}", m.number, pixels(&m.bounds))).unwrap_or_default(),
            (_, 0) => String::new(),
            (_, 1) => format!("Everything on screen, {}", pixels(&monitors[0].bounds)),
            (_, 2) => format!("Both monitors in one video, {}", pixels(&targets::union(&monitors))),
            (_, n) => format!("All {n} monitors in one video, {}", pixels(&targets::union(&monitors))),
        };
        self.ui.set_target_text(text.into());
        self.ui.set_problem(SharedString::new());
    }

    /// Takes fresh pictures of what can be recorded, away from the interface's thread.
    fn look(&self) {
        let idle = self.recorder.borrow().is_none() && !self.starting.get() && !self.ui.get_done() && self.ui.window().is_visible() && !self.ui.window().is_minimized();
        if !idle || self.looking.swap(true, Ordering::Relaxed) {
            return;
        }
        let looking = self.looking.clone();
        let window = self.mode() == "window";
        let monitors = self.monitors.borrow().clone();
        let windows = self.windows.borrow().clone();
        std::thread::spawn(move || {
            let mut found = Vec::new();
            if window {
                found.extend(windows.iter().filter_map(|w| Some((w.handle, 152, 88, targets::window_thumbnail(w.handle, 152, 88)?))));
            } else {
                for m in &monitors {
                    let w = m.bounds.width().min(640);
                    let h = (w * m.bounds.height() / m.bounds.width().max(1)).max(1);
                    found.extend(targets::screen_thumbnail(m.bounds, w, h).map(|p| (m.handle, w, h, p)));
                }
            }
            looking.store(false, Ordering::Relaxed);
            ui(move |a| {
                {
                    let mut all = a.pictures.borrow_mut();
                    for (h, w, t, px) in found {
                        all.insert(h, image(w as u32, t as u32, &px));
                    }
                    let known = |h: &Handle| a.windows.borrow().iter().any(|w| w.handle == *h) || a.monitors.borrow().iter().any(|m| m.handle == *h);
                    all.retain(|h, _| known(h));
                }
                a.draw();
            });
        });
    }

    /// Looks again when you come back to the window, and refreshes its pictures while it is open.
    fn tick(&self, refresh: bool) {
        let front = window_of(self.ui.window()).is_some_and(|w| unsafe { GetForegroundWindow() } == w.window());
        let came = front && !self.in_front.replace(front);
        self.in_front.set(front);
        if self.ui.get_done() || self.ui.get_in_settings() || self.recorder.borrow().is_some() {
            return;
        }
        if came {
            self.load_targets();
        } else if refresh {
            self.look();
        }
    }

    // ---- Options ----

    fn toggle(self: &Rc<Self>, what: Switch) {
        {
            let mut s = self.settings.borrow_mut();
            let it = match what {
                Switch::Cursor => &mut s.cursor,
                Switch::Sound => &mut s.system_sound,
                Switch::Microphone => &mut s.microphone,
                Switch::Copy => &mut s.copy_when_done,
                Switch::Replay => &mut s.replay,
            };
            *it = !*it;
            s.save();
        }
        self.show_options();
        if !matches!(what, Switch::Copy) {
            self.replay_trouble.set(0);
            self.run_replay();
        }
    }

    /// The switches that are only on the settings page.
    fn toggle_setting(self: &Rc<Self>, what: &str) {
        if what == "start" {
            let on = !settings::starts_with_windows();
            if !settings::start_with_windows(on) {
                log::write("Windows didn't let Taketwo change what starts with it.");
            }
            return self.ui.set_at_start(settings::starts_with_windows());
        }
        {
            let mut s = self.settings.borrow_mut();
            let it = match what {
                "separate" => &mut s.separate_tracks,
                "clicks" => &mut s.show_clicks,
                "keys" => &mut s.show_keys,
                _ => &mut s.zoom,
            };
            *it = !*it;
            s.save();
        }
        self.show_options();
        if what == "separate" {
            self.run_replay();
        }
    }

    fn options_changed(self: &Rc<Self>) {
        let before = self.settings.borrow().clone();
        {
            let mut s = self.settings.borrow_mut();
            let at = |i: i32| i.max(0) as usize;
            s.format = FORMATS[at(self.ui.get_format_index()).min(FORMATS.len() - 1)].id.into();
            s.quality = at(self.ui.get_quality_index()).min(2);
            s.fps = RATES[at(self.ui.get_rate_index()).min(RATES.len() - 1)];
            if let Some((id, _)) = self.mics.borrow().get(at(self.ui.get_microphone_index())) {
                s.microphone_id = (!id.is_empty()).then(|| id.clone());
            }
            s.size_limit = LIMITS[at(self.ui.get_limit_index()).min(LIMITS.len() - 1)];
            s.replay_seconds = REPLAYS[at(self.ui.get_length_index()).min(REPLAYS.len() - 1)].0;
            s.replay_monitor = at(self.ui.get_replay_screen());
            s.save();
        }
        self.show_options();
        let s = self.settings.borrow().clone();
        if (before.quality, before.fps, before.microphone_id, before.replay_seconds, before.replay_monitor) != (s.quality, s.fps, s.microphone_id, s.replay_seconds, s.replay_monitor) {
            self.replay_trouble.set(0);
            self.run_replay();
        }
    }

    fn show_options(&self) {
        let (u, s) = (&self.ui, self.settings.borrow());
        u.set_cursor(s.cursor);
        u.set_sound(s.system_sound);
        u.set_microphone(s.microphone);
        u.set_copy(s.copy_when_done);
        u.set_separate(s.separate_tracks);
        u.set_replay(s.replay);
        u.set_clicks(s.show_clicks);
        u.set_keys_shown(s.show_keys);
        u.set_zoom(s.zoom);
        let back = REPLAYS.iter().find(|r| r.0 == s.replay_seconds).map_or("30 seconds", |r| r.1);
        u.set_replay_text(format!("Instant replay is keeping the last {back}.").into());
        if s.microphone && self.mics.borrow().is_empty() {
            let mut mics = vec![(String::new(), "Default microphone".to_owned())];
            mics.extend(audio::microphones());
            u.set_microphones(list(mics.iter().map(|m| SharedString::from(&m.1))));
            u.set_microphone_index(mics.iter().position(|m| Some(&m.0) == s.microphone_id.as_ref()).unwrap_or(0) as i32);
            *self.mics.borrow_mut() = mics;
        }
        let f = format(&s.format);
        let limited = limited(f, s.size_limit);
        let hint = if limited { format!("Saved as MP4, under {} MB.", s.size_limit) } else { f.hint.into() };
        u.set_format_hint(format!("{hint}{}", self.rate_hint(f, s.fps)).into());
        u.set_folder(s.folder.to_string_lossy().as_ref().into());
        u.set_problem(SharedString::new());
        drop(s);
        self.tell_menu();
    }

    fn rate_hint(&self, f: &Format, fps: u32) -> String {
        if f.audio_only || fps <= 60 {
            return String::new();
        }
        if let "gif" | "webp" = f.id {
            return format!(" Saved at {} fps.", if f.id == "gif" { 15 } else { 20 });
        }
        match self.monitors.borrow().iter().map(|m| m.hertz).max() {
            Some(hz) if hz + 1 < fps => format!(" Your screen shows {hz} fps, so {fps} will mostly repeat pictures."),
            _ => String::new(),
        }
    }

    fn change_folder(&self) {
        let owner = window_of(self.ui.window()).unwrap_or_default();
        std::thread::spawn(move || {
            let pick = || -> windows::core::Result<PathBuf> {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
                    d.SetOptions(d.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
                    d.SetTitle(w!("Save recordings to"))?;
                    d.Show(Some(owner.window()))?;
                    let name = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                    let path = PathBuf::from(name.to_string()?);
                    CoTaskMemFree(Some(name.0 as _));
                    Ok(path)
                }
            };
            if let Ok(folder) = pick() {
                ui(move |a| {
                    a.settings.borrow_mut().folder = folder;
                    a.settings.borrow().save();
                    a.show_options();
                });
            }
        });
    }

    // ---- Recording ----

    fn busy(&self) -> bool {
        self.recorder.borrow().is_some() || self.starting.get() || self.exporting.borrow().is_some()
    }

    fn fail(&self, text: &str) {
        self.come_forward();
        self.ui.set_problem(text.into());
    }

    /// `chosen` was picked from the tray menu; otherwise it is whatever is selected in the window.
    fn start(self: &Rc<Self>, chosen: Option<Target>) {
        if self.busy() {
            return;
        }
        self.show_setup();
        let s = self.settings.borrow().clone();
        if format(&s.format).audio_only && !s.system_sound && !s.microphone {
            return self.fail("Turn on PC sound or Microphone to save sound only.");
        }
        let target = match chosen {
            Some(t) => t,
            None if self.mode() == "window" => match self.windows.borrow().get(self.ui.get_window() as usize) {
                Some(w) => Target::Window(w.handle),
                None => return self.fail("Pick a window to record first."),
            },
            None if self.mode() == "monitor" => Target::Monitors(self.monitors.borrow().iter().filter(|m| m.handle == self.picked.get()).cloned().collect()),
            None => Target::Monitors(self.monitors.borrow().clone()),
        };
        if let Target::Window(w) = target {
            if !targets::exists(w) {
                self.load_targets();
                return self.fail("That window has closed. Pick another one.");
            }
            targets::bring_up(w);
        }
        self.close_editor();
        self.ui.set_in_settings(false);
        self.starting.set(true);
        self.ui.set_starting(true);
        self.delete_master();
        self.stop_replay();
        let ours = keys(&s).into_iter().map(|k| k.0).collect();
        let options = Options {
            target,
            cursor: s.cursor,
            system_sound: s.system_sound,
            microphone: s.microphone,
            microphone_id: s.microphone_id,
            fps: s.fps,
            quality: s.quality,
            separate: s.separate_tracks,
            clicks: s.show_clicks,
            keys: s.show_keys,
            zoom: s.zoom,
            ours,
            replay: None,
        };
        let recorder = Recorder::start(options, |e| ui(move |a| a.recording(e)));
        if let Err(e) = self.show_bar(&recorder) {
            log::write(format_args!("Recording bar: {e}"));
        }
        *self.recorder.borrow_mut() = Some(recorder);
        let _ = self.ui.hide();
        self.tell_menu();
        self.shell.refresh();
    }

    fn recording(self: &Rc<Self>, e: Event) {
        self.starting.set(false);
        self.ui.set_starting(false);
        match e {
            Event::Started => self.tell_menu(),
            Event::Finished(done) => {
                *self.recorder.borrow_mut() = None;
                self.bar_timer.stop();
                if let Some(b) = self.bar.borrow_mut().take() {
                    let _ = b.hide();
                }
                self.tell_menu();
                self.shell.refresh();
                self.run_replay();
                match done {
                    Ok(t) => {
                        self.exported.set(false);
                        self.finished(t, None);
                        self.come_forward();
                        let f = format(&self.settings.borrow().format);
                        let sound = self.take.borrow().as_ref().is_some_and(|t| t.tracks > 0);
                        let limit = self.settings.borrow().size_limit;
                        self.export(if f.audio_only && !sound { &FORMATS[0] } else { f }, if limited(f, limit) { limit } else { 0 }, true);
                    }
                    Err(e) => {
                        log::write(format_args!("Recording: {e}"));
                        self.show_setup();
                        if self.close_when_done.get() {
                            return self.quit();
                        }
                        self.fail(&e.0);
                    }
                }
            }
        }
    }

    /// The small strip that stays on top while recording.
    fn show_bar(self: &Rc<Self>, r: &Recorder) -> Result<(), slint::PlatformError> {
        let bar = RecordingBar::new()?;
        bar.set_has_sound(r.has_sound);
        let front = unsafe { GetForegroundWindow() };
        let mine = window_of(self.ui.window());
        let weak = Rc::downgrade(self);
        bar.on_stop(move || _ = weak.upgrade().map(|a| a.stop()));
        let weak = Rc::downgrade(self);
        bar.on_pause(move || _ = weak.upgrade().map(|a| a.pause()));
        let handle: Weak<RecordingBar> = bar.as_weak();
        bar.on_drag(move || {
            if let Some(w) = handle.upgrade().and_then(|b| window_of(b.window())) {
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = PostMessageW(Some(w.window()), WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
                }
            }
        });
        let weak = Rc::downgrade(self);
        bar.window().on_close_requested(move || {
            if let Some(a) = weak.upgrade() {
                a.stop();
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
        let area = work_area(mine.unwrap_or_default());
        let k = self.ui.window().scale_factor();
        bar.window().set_position(PhysicalPosition::new(area.right - (390.0 * k) as i32, area.bottom - (82.0 * k) as i32));
        bar.show()?;
        if let Some(w) = window_of(bar.window()) {
            hide_from_video(w, true);
            unsafe {
                let style = GetWindowLongPtrW(w.window(), GWL_EXSTYLE);
                SetWindowLongPtrW(w.window(), GWL_EXSTYLE, style | (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0 as isize);
                // Whatever you were about to record keeps the keyboard.
                if Some(front.0 as isize) != mine.map(|m| m.0) {
                    let _ = SetForegroundWindow(front);
                }
            }
        }
        let (weak, r, level) = (bar.as_weak(), r.clone(), Cell::new(0.0f32));
        self.bar_timer.start(TimerMode::Repeated, Duration::from_millis(60), move || {
            let Some(b) = weak.upgrade() else { return };
            let t = r.elapsed().as_secs();
            let (h, m, s) = (t / 3600, t / 60 % 60, t % 60);
            b.set_clock(if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }.into());
            b.set_paused(r.paused());
            let peak = r.peak();
            let now = if peak <= 0.0 { 0.0 } else { (1.0 + peak.log10() / 2.5).clamp(0.0, 1.0) };
            level.set(if r.paused() { 0.0 } else { now.max(level.get() * 0.85) });
            b.set_level(level.get());
        });
        *self.bar.borrow_mut() = Some(bar);
        Ok(())
    }

    fn stop(&self) {
        if let Some(r) = &*self.recorder.borrow() {
            r.stop();
        }
        if let Some(b) = &*self.bar.borrow() {
            b.set_stopping(true);
        }
    }

    fn pause(&self) {
        if let Some(r) = &*self.recorder.borrow() {
            r.toggle_pause();
        }
        self.tell_menu();
    }

    // ---- Saving ----

    fn finished(&self, t: Take, title: Option<&str>) {
        let u = &self.ui;
        u.set_done(true);
        u.set_has_file(false);
        *self.saved.borrow_mut() = None;
        u.set_done_title(title.unwrap_or("Recording finished").into());
        u.set_done_text(length(t.seconds).into());
        u.set_done_note(t.warning.clone().unwrap_or_default().into());
        u.set_chips(list(FORMATS.iter().filter(|f| t.tracks > 0 || !f.audio_only).map(|f| Chip { name: f.name.into(), id: f.id.into() })));
        u.set_still(Image::default());
        u.set_can_edit(t.seconds > 0.2);
        self.keep_on_screen();
        let master = t.master.clone();
        *self.take.borrow_mut() = Some(t);
        std::thread::spawn(move || {
            if let Some(p) = ffmpeg::still(&master) {
                ui(move |a| {
                    if a.take.borrow().as_ref().is_some_and(|t| t.master == master) {
                        a.ui.set_still(image(p.width, p.height, &p.rgba));
                    }
                });
            }
        });
    }

    /// `first` is the save that follows a recording by itself.
    /// `limit` in megabytes makes an MP4 no bigger than that; 0 means any size.
    fn export(&self, f: &'static Format, limit: u32, first: bool) {
        let Some(t) = self.take.borrow().clone() else { return };
        if self.exporting.borrow().is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *self.exporting.borrow_mut() = Some(cancel.clone());
        let u = &self.ui;
        u.set_progress(0.0);
        u.set_saving(true);
        u.set_done_title(if limit > 0 { format!("Saving under {limit} MB") } else { format!("Saving {}", f.name) }.into());
        u.set_done_text(length(t.seconds).into());
        self.tell_menu();
        let folder = self.settings.borrow().folder.clone();
        std::thread::spawn(move || {
            let made = save(&t, &folder, f, limit, &|p| ui(move |a| a.ui.set_progress(p as f32)), &cancel);
            ui(move |a| a.export_done(f, made, first));
        });
    }

    fn show_saved(&self, f: &Format, file: PathBuf) -> String {
        self.exported.set(true);
        let u = &self.ui;
        let seconds = self.take.borrow().as_ref().map_or(0.0, |t| t.seconds);
        let bytes = fs::metadata(&file).map_or(0, |m| m.len());
        u.set_done_title(format!("{} saved", if file.extension().is_some_and(|e| e == "mp4") { "MP4" } else { f.name }).into());
        let text = format!("{}\n{}, {}", file.file_name().unwrap_or_default().to_string_lossy(), length(seconds), size(bytes));
        u.set_done_text(text.as_str().into());
        u.set_has_file(true);
        *self.saved.borrow_mut() = Some(file);
        text
    }

    fn export_done(&self, f: &Format, made: Result<PathBuf, Ended>, first: bool) {
        *self.exporting.borrow_mut() = None;
        let u = &self.ui;
        u.set_saving(false);
        match made {
            Ok(file) => {
                let text = self.show_saved(f, file.clone());
                if first && self.settings.borrow().copy_when_done {
                    let note = if clipboard::copy_file(&file) { "Copied. Paste it anywhere with Ctrl+V." } else { "It couldn't be copied. Press Copy file to try again." };
                    u.set_done_text(format!("{text}\n{note}").into());
                }
            }
            Err(Ended::Cancelled) => {
                u.set_done_title("Saving cancelled".into());
                u.set_done_text("The recording is still here. Pick a format below to save it.".into());
            }
            Err(Ended::Failed(e)) => {
                log::write(format_args!("Export {}: {e}", f.id));
                u.set_done_title(format!("{} could not be saved", f.name).into());
                u.set_done_text(format!("{e}\nThe recording is still here. Try another format, or change the folder.").into());
            }
        }
        self.tell_menu();
        if self.close_when_done.get() {
            self.quit();
        }
    }

    // ---- Instant replay ----

    /// Starts, restarts or stops instant replay, whichever the settings ask for now.
    fn run_replay(self: &Rc<Self>) {
        self.stop_replay();
        let s = self.settings.borrow().clone();
        // A recording takes its place, so the PC never records twice at once.
        if !s.replay || self.recorder.borrow().is_some() || self.starting.get() || self.close_when_done.get() {
            return;
        }
        let screens = targets::monitors();
        let screen = screens.iter().find(|m| m.number == s.replay_monitor).or(screens.iter().find(|m| m.primary)).or(screens.first()).cloned();
        let run = self.replay_run.get() + 1;
        self.replay_run.set(run);
        self.replay_began.set(Some(Instant::now()));
        let options = Options {
            target: Target::Monitors(screen.into_iter().collect()),
            cursor: s.cursor,
            system_sound: s.system_sound,
            microphone: s.microphone,
            microphone_id: s.microphone_id,
            fps: s.fps.min(60),
            quality: s.quality,
            separate: s.separate_tracks,
            clicks: false,
            keys: false,
            zoom: false,
            ours: Vec::new(),
            replay: Some(s.replay_seconds),
        };
        *self.replay.borrow_mut() = Some(Recorder::start(options, move |e| ui(move |a| a.replay_event(run, e))));
    }

    fn stop_replay(&self) {
        self.replay_timer.stop();
        self.replay_run.set(self.replay_run.get() + 1);
        if let Some(r) = self.replay.borrow_mut().take() {
            r.stop();
        }
        self.ui.set_replaying(false);
        self.tell_menu();
    }

    fn replay_event(self: &Rc<Self>, run: u64, e: Event) {
        if run != self.replay_run.get() {
            return;
        }
        match e {
            Event::Started => {
                self.ui.set_replaying(true);
                self.tell_menu();
            }
            Event::Finished(done) => {
                // A screen was unplugged, the PC slept or the graphics driver restarted. Try again, but not forever.
                if let Err(e) = done {
                    log::write(format_args!("Instant replay: {e}"));
                }
                self.stop_replay();
                let quick = self.replay_began.get().is_none_or(|t| t.elapsed() < Duration::from_secs(30));
                self.replay_trouble.set(if quick { self.replay_trouble.get() + 1 } else { 0 });
                if self.replay_trouble.get() >= 4 {
                    self.shell.say("Instant replay has stopped", "It couldn't record the screen. Turn it off and on in Settings to try again.");
                    return;
                }
                let weak = Rc::downgrade(self);
                self.replay_timer.start(TimerMode::SingleShot, Duration::from_secs(3), move || _ = weak.upgrade().map(|a| a.run_replay()));
            }
        }
    }

    /// Saves the last moments without getting in the way of whatever is on screen.
    fn save_replay(self: &Rc<Self>) {
        let Some(r) = self.replay.borrow().clone() else {
            if self.recorder.borrow().is_none() {
                self.shell.say("Instant replay is off", "Turn it on in Taketwo's settings first.");
            }
            return;
        };
        if self.replay_saving.replace(true) {
            return;
        }
        let s = self.settings.borrow().clone();
        std::thread::spawn(move || {
            let made = (|| {
                let t = r.save_replay(f64::from(s.replay_seconds))?;
                let f = format(&s.format);
                let f = if f.audio_only && t.tracks == 0 { &FORMATS[0] } else { f };
                let limit = if limited(f, s.size_limit) { s.size_limit } else { 0 };
                match save(&t, &s.folder, f, limit, &|_| {}, &AtomicBool::new(false)) {
                    Ok(file) => Ok((t, file, f)),
                    Err(Ended::Failed(e)) => Err(e),
                    Err(Ended::Cancelled) => Err("Cancelled".into()),
                }
            })();
            ui(move |a| {
                a.replay_saving.set(false);
                match made {
                    Ok((t, file, f)) => {
                        let copied = s.copy_when_done && clipboard::copy_file(&file);
                        let long = length(t.seconds);
                        a.shell.say("Replay saved", &format!("The last {long}{}", if copied { ", copied and ready to paste." } else { ", in your recordings folder." }));
                        // Opening the window shows it, unless something else is going on there.
                        if a.busy() || a.editor.borrow().is_some() {
                            let _ = fs::remove_file(&t.master);
                            return;
                        }
                        a.delete_master();
                        a.finished(t, None);
                        a.show_saved(f, file);
                    }
                    Err(e) => {
                        log::write(format_args!("Replay: {e}"));
                        a.shell.say("The replay wasn't saved", &e.0);
                    }
                }
            });
        });
    }

    // ---- Shortcuts ----

    fn set_keys(&self) {
        let s = self.settings.borrow().clone();
        *self.taken.borrow_mut() = self.shell.set_keys(keys(&s));
        let taken = self.taken.borrow();
        for t in &*taken {
            log::write(format_args!("Another app uses {t}"));
        }
        let row = |name: &str, note: &str, keys: &str| Key { name: name.into(), note: note.into(), keys: keys.into(), taken: Shortcut::parse(keys).is_some_and(|k| taken.contains(&k)) };
        self.ui.set_keys(list([
            row("Start and stop", "", &s.record_key),
            row("Pause", "", &s.pause_key),
            row("Save instant replay", "", &s.replay_key),
            row("Zoom", "", &s.zoom_key),
        ]));
        self.ui.set_keys_hint(
            match Shortcut::parse(&s.record_key) {
                None => String::new(),
                Some(k) if taken.contains(&k) => format!("Another app is using {k}. Pick different keys in Settings."),
                Some(k) => format!("{k} starts and stops from anywhere."),
            }
            .into(),
        );
    }

    /// Waits for new keys for one of the shortcuts. -1 stops waiting.
    fn listen(&self, which: i32) {
        self.ui.set_listening(which);
        if which >= 0 {
            // Otherwise pressing the keys in use now would start a recording.
            self.shell.set_keys(Vec::new());
        } else {
            self.set_keys();
        }
    }

    fn heard(&self, text: &str) {
        let which = self.ui.get_listening();
        if which < 0 {
            return;
        }
        let new = match text {
            "\u{1b}" => return self.listen(-1),
            "\u{7f}" | "\u{8}" => String::new(),
            _ => match Shortcut::held() {
                Some(k) if k.sensible() => k.to_string(),
                _ => return, // only Ctrl so far, or a plain letter
            },
        };
        {
            let mut s = self.settings.borrow_mut();
            let s = &mut *s;
            for (i, k) in [&mut s.record_key, &mut s.pause_key, &mut s.replay_key, &mut s.zoom_key].into_iter().enumerate() {
                if i as i32 == which {
                    *k = new.clone();
                } else if !new.is_empty() && *k == new {
                    k.clear(); // each set of keys does one thing
                }
            }
            s.save();
        }
        self.listen(-1);
    }

    // ---- Editing ----

    fn edit(self: &Rc<Self>) {
        let Some(t) = self.take.borrow().clone() else { return };
        if self.busy() {
            return;
        }
        if let Some(e) = &*self.editor.borrow() {
            return e.come_forward();
        }
        match Editor::open(&t, window_of(self.ui.window()).unwrap_or_default(), |made| ui(move |a| a.edited(made))) {
            Ok(e) => *self.editor.borrow_mut() = Some(e),
            Err(e) => log::write(format_args!("Editor: {e}")),
        }
    }

    fn edited(&self, made: Option<Take>) {
        *self.editor.borrow_mut() = None;
        let Some(t) = made else { return };
        self.delete_master();
        self.exported.set(false);
        self.finished(t, None);
        self.come_forward();
        let s = self.settings.borrow().clone();
        let f = format(&s.format);
        self.export(f, if limited(f, s.size_limit) { s.size_limit } else { 0 }, true);
    }

    fn close_editor(&self) {
        if let Some(e) = self.editor.borrow_mut().take() {
            e.close();
        }
    }

    fn copy_saved(&self) {
        let Some(file) = self.saved.borrow().clone() else { return };
        self.ui.set_copy_text(if clipboard::copy_file(&file) { "Copied" } else { "Try again" }.into());
        let weak = self.ui.as_weak();
        Timer::single_shot(Duration::from_millis(1500), move || _ = weak.upgrade().map(|u| u.set_copy_text("Copy file".into())));
    }

    /// If the PC or app went down mid-recording, offers what was captured.
    fn recover(&self) {
        std::thread::spawn(|| {
            let Ok(all) = fs::read_dir(ffmpeg::session()) else { return };
            let mut found: Vec<_> = all
                .flatten()
                .map(|f| f.path())
                .filter(|p| p.extension().is_some_and(|e| e == "nut" || e == "mkv"))
                .filter_map(|p| {
                    let m = fs::metadata(&p).ok()?;
                    if m.len() < 100_000 {
                        let _ = fs::remove_file(&p);
                        return None;
                    }
                    Some((m.modified().ok()?, p))
                })
                .collect();
            found.sort();
            for (_, master) in found.into_iter().rev() {
                let Some(Facts { seconds, size, fps, tracks }) = ffmpeg::measure(&master).filter(|m| m.seconds > 0.0) else { continue };
                let name = recorded_at(&master).unwrap_or_else(|| "Recording recovered".into());
                ui(move |a| {
                    if a.busy() || a.ui.get_done() {
                        return;
                    }
                    a.exported.set(false);
                    a.finished(Take { master, tracks, size, fps, seconds, warning: None, name: name.clone() }, Some("Unsaved recording found"));
                    a.ui.set_done_text(format!("{name}, {}. Pick a format below to save it.", length(seconds)).into());
                });
                return;
            }
        });
    }

    /// Clears the working copy.
    fn delete_master(&self) {
        if let Some(t) = self.take.borrow_mut().take()
            && t.master.parent() == Some(&ffmpeg::session())
        {
            let _ = fs::remove_file(t.master);
        }
    }

    // ---- Window ----

    fn show_setup(&self) {
        if self.exporting.borrow().is_some() {
            return;
        }
        self.close_editor();
        self.delete_master();
        self.ui.set_done(false);
        self.load_targets();
    }

    fn come_forward(&self) {
        if self.recorder.borrow().is_some() {
            return;
        }
        let w = self.ui.window();
        if w.is_minimized() {
            w.set_minimized(false);
        }
        let _ = self.ui.show();
        self.fit_screen();
        if let Some(h) = window_of(w) {
            let _ = unsafe { SetForegroundWindow(h.window()) };
        }
    }

    /// On small or heavily scaled screens the window scrolls instead of running off the bottom.
    fn fit_screen(&self) {
        if let Some(h) = window_of(self.ui.window()) {
            let room = work_area(h).height() as f32 / self.ui.window().scale_factor();
            self.ui.set_limit((room - 40.0).max(400.0));
        }
        if !self.placed.replace(true) {
            self.centre();
        }
        self.keep_on_screen();
    }

    /// Opens in the middle, with room below for the taller pages.
    fn centre(&self) {
        let w = self.ui.window();
        let area = work_area(window_of(w).unwrap_or_default());
        let k = w.scale_factor();
        let (wide, tall) = ((500.0 * k) as i32, (800.0 * k) as i32);
        w.set_position(PhysicalPosition::new(area.left + (area.width() - wide) / 2, area.top + ((area.height() - tall) / 2).max(0)));
    }

    /// Moves the window up when a taller page would end up behind the taskbar.
    fn keep_on_screen(&self) {
        let weak = self.ui.as_weak();
        Timer::single_shot(Duration::from_millis(80), move || {
            let Some(u) = weak.upgrade().filter(|u| u.window().is_visible()) else { return };
            let Some(h) = window_of(u.window()) else { return };
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(h.window(), &mut r) };
            let area = work_area(h);
            let over = r.bottom - area.bottom;
            if over > 0 && r.top > area.top {
                u.window().set_position(PhysicalPosition::new(r.left, (r.top - over).max(area.top)));
            }
        });
    }

    /// The X tucks the app away by the clock.
    fn tuck_away(&self) {
        let mut s = self.settings.borrow_mut();
        if !s.tray_hint_shown {
            s.tray_hint_shown = true;
            s.save();
            self.shell.say("Taketwo is still here", "Right-click this icon to record or quit.");
        }
    }

    fn tell_menu(&self) {
        let s = self.settings.borrow();
        let r = self.recorder.borrow();
        *self.menu.lock().unwrap() = State {
            recording: r.is_some(),
            paused: r.as_ref().is_some_and(Recorder::paused),
            ready: !self.busy(),
            cursor: s.cursor,
            sound: s.system_sound,
            microphone: s.microphone,
            copy: s.copy_when_done,
            replay: s.replay,
            replaying: self.ui.get_replaying(),
        };
    }

    fn command(self: &Rc<Self>, c: Command) {
        let recording = self.recorder.borrow().is_some();
        match c {
            Command::Open => self.come_forward(),
            Command::Record(t) => self.start(Some(t)),
            Command::RecordOrStop if recording => self.stop(),
            Command::RecordOrStop => self.start(None),
            Command::Stop => self.stop(),
            Command::Pause => self.pause(),
            Command::SaveReplay => self.save_replay(),
            Command::Zoom => {
                if let Some(r) = &*self.recorder.borrow() {
                    r.toggle_zoom();
                }
            }
            Command::Toggle(s) => self.toggle(s),
            Command::OpenFolder => {
                let folder = self.settings.borrow().folder.clone();
                let _ = fs::create_dir_all(&folder);
                shell_open(&folder);
            }
            Command::Quit => self.quit(),
        }
    }

    /// Finishes and saves anything in progress first.
    fn quit(&self) {
        if self.busy() {
            self.close_when_done.set(true);
            self.stop_replay();
            return self.stop();
        }
        if self.exported.get() {
            self.delete_master();
        }
        let _ = slint::quit_event_loop();
    }
}

/// The part of the screen that isn't covered by the taskbar.
pub fn work_area(near: Handle) -> Rect {
    unsafe {
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(near.window(), MONITOR_DEFAULTTOPRIMARY), &mut i);
        i.rcWork.into()
    }
}

/// Working copies are named after the moment they were started.
fn recorded_at(master: &Path) -> Option<String> {
    let stem = master.file_stem()?.to_str()?;
    let digits = |from: usize, to: usize| stem.get(from..to).filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
    Some(format!("Recording {}-{}-{} {}-{}-{}", digits(0, 4)?, digits(4, 6)?, digits(6, 8)?, digits(9, 11)?, digits(11, 13)?, digits(13, 15)?))
}

/// The shortcuts that work everywhere, and what they do.
fn keys(s: &Settings) -> Vec<(Shortcut, Command)> {
    let all = [(&s.record_key, Command::RecordOrStop), (&s.pause_key, Command::Pause), (&s.replay_key, Command::SaveReplay), (&s.zoom_key, Command::Zoom)];
    all.into_iter().filter_map(|(k, c)| Some((Shortcut::parse(k)?, c))).collect()
}

/// A size limit is for videos. Sound and small animations are left alone.
fn limited(f: &Format, limit: u32) -> bool {
    limit > 0 && !f.audio_only && !matches!(f.id, "gif" | "webp")
}

/// Makes a video file in the folder, under a name that isn't taken yet.
fn save(t: &Take, folder: &Path, f: &Format, limit: u32, progress: &dyn Fn(f64), cancel: &AtomicBool) -> Result<PathBuf, Ended> {
    fs::create_dir_all(folder)?;
    let (name, ext) = if limit > 0 { (format!("{} under {limit} MB", t.name), ".mp4") } else { (t.name.clone(), f.ext) };
    let mut file = folder.join(format!("{name}{ext}"));
    let mut n = 2;
    while file.exists() {
        file = folder.join(format!("{name} ({n}){ext}"));
        n += 1;
    }
    if limit > 0 {
        // Sites count a megabyte as either 1,000,000 or 1,048,576 bytes. The smaller one is safe for both.
        let facts = Facts { seconds: t.seconds, size: t.size, fps: t.fps, tracks: t.tracks };
        ffmpeg::fit(&t.master, &file, u64::from(limit) * 1_000_000, facts, progress, cancel)?;
    } else {
        ffmpeg::export(&t.master, &file, f, t.tracks, t.seconds, progress, cancel)?;
    }
    Ok(file)
}
