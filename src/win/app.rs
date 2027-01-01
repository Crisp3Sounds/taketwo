use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use tiny_skia::{Pixmap, PixmapPaint, Transform};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GWLP_USERDATA,
    GetClientRect, GetMessageW, GetWindowLongPtrW, HTCAPTION, HWND_TOP, IsIconic, IsWindowVisible,
    MSG, PostQuitMessage, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER,
    SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, WM_CLOSE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONDOWN,
    WM_NCLBUTTONDOWN, WM_PAINT, WM_SIZE, WM_TIMER, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU,
};
use windows::core::PCWSTR;

use crate::core::formats::Format;
use crate::core::presets::{self, BangArgs, BangCommand, Preset};
use crate::core::scenes::{Scene, SceneSource, SceneStore, SourceKind};

use super::audio_input::AudioInput;
use super::ffmpeg::{ExportError, Ffmpeg};
use super::grabbers::CaptureTarget;
use super::hotkeys::{
    HOTKEY_AREA, HOTKEY_PALETTE, HOTKEY_PAUSE, HOTKEY_RECORD, HOTKEY_SHOT, Hotkeys,
};
use super::log::{Log, home_dir, session_dir};
use super::music::{Player as MusicPlayer, Track};
use super::native::{
    Rect, format_recording_stem, format_still_stem, open_shell, pick_folder, put_file_on_clipboard,
    put_media_on_clipboard, put_text_on_clipboard, to_wide,
};
use super::palette::{self, PaletteAction, PaletteItem};
use super::picker;
use super::presence::{self, Presence};
use super::recorder::{RecordOptions, Recorder, StreamConfig, Take};
use super::screenshot::{self, Still};
use super::secret;
use super::settings::Settings;
use super::targets::{MonitorTarget, Targets};
use super::tray::{TRAY_CALLBACK_MSG, Tray, TrayClick, TrayItem};
use super::ui::{
    self, Align, FloatWindow, PopupEntry, Ui, WM_FLOAT_INPUT, Weight, present_window, window_scale,
};
use super::updater::{Update, Updater};

const MAIN_W: f32 = 500.0;
const MAIN_H: f32 = 706.0;
const PREVIEW_W: f32 = 444.0;
const PREVIEW_H: f32 = 178.0;
const TIMER_ID: usize = 1;
const BAR_W: f32 = 340.0;
const BAR_H: f32 = 68.0;
const COUNT_W: f32 = 200.0;
const COUNT_H: f32 = 200.0;

type Rgba = (u8, u8, u8, u8);

const BG: Rgba = (18, 19, 36, 255);
const CARD: Rgba = (27, 29, 56, 255);
const BORDER: Rgba = (255, 255, 255, 22);
const TEXT: Rgba = (241, 243, 248, 255);
const MUTED: Rgba = (158, 164, 190, 255);
const DIM: Rgba = (112, 118, 145, 255);
const ACCENT: Rgba = (235, 52, 62, 255);
const YELLOW: Rgba = (245, 190, 80, 255);
const GREEN: Rgba = (72, 205, 138, 255);
const BLUE: Rgba = (96, 155, 255, 255);
const SELECT: Rgba = (96, 120, 255, 255);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaMode {
    Record,
    Screenshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolSetting {
    Cursor,
    SystemSound,
    Microphone,
    CopyWhenDone,
    LivePreview,
    MicDsp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportResult {
    Ok,
    Cancelled,
    Failed,
}

/// Events sent to the UI thread from worker threads, the tray and the picker.
pub enum AppEvent {
    ShowMain,
    ToggleRecord,
    TogglePause,
    GoLive,
    Quit,
    PaletteAction(PaletteAction),
    PaletteDismissed,
    SetSource(Source),
    RecordArea,
    ScreenshotCurrent,
    ScreenshotArea,
    SetFormat(String),
    SetQuality(usize),
    SetFps(i32),
    SetCountdown(u32),
    ToggleBool(BoolSetting),
    OpenFolder,
    OpenMicPicker,
    CheckUpdates,
    InstallUpdate,
    AreaPicked {
        area: Rect,
        mode: AreaMode,
    },
    AreaCancelled,
    RecorderStarted(Result<(), String>),
    RecorderDone,
    ExportDone {
        output: PathBuf,
        master: PathBuf,
        result: ExportResult,
        message: String,
        warning: Option<String>,
    },
    ScreenshotDone(Result<Still, String>),
    UpdateChecked(Option<Update>, Option<String>),
    UpdateInstalled(Result<(), (bool, String)>),
    UpdateCleanDone,
    ReplayDone(Result<PathBuf, String>),
    Control {
        line: String,
        reply: Sender<String>,
    },
}

#[derive(Debug, Clone)]
pub enum Source {
    Area(Rect),
    AllScreens,
    Monitor {
        handle: isize,
        number: usize,
    },
    Window {
        handle: isize,
        title: String,
        app: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecPhase {
    Idle,
    Starting,
    Recording,
    Stopping,
}

struct RecentItem {
    path: PathBuf,
}

struct Notice {
    text: String,
    error: bool,
    at: Instant,
}

struct ExportJob {
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
}

struct CountdownState {
    duration: u32,
    started: Instant,
    last_sec: u32,
}

/// Everything needed to start one recording, built from settings or a bang command.
#[derive(Clone)]
struct StartSpec {
    target: CaptureTarget,
    format: Format,
    quality: usize,
    fps: i32,
    countdown: u32,
    duration: Option<u32>,
    out_size: Option<(u32, u32)>,
    stream: Option<StreamConfig>,
    scene: Option<Scene>,
}

#[derive(Clone)]
struct Hit {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    act: Act,
}

impl Hit {
    fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

#[path = "settings_page.rs"]
mod settings_page;
use settings_page::SettingsTab;

#[derive(Clone)]
enum Act {
    Settings(Option<SettingsTab>),
    Preference(PaletteAction),
    Prompt(&'static str),
    MicrophoneDevice,
    CountdownMenu,
    PickArea,
    SetSource(Source),
    PopupMonitors,
    PopupWindows,
    PickScene,
    ToggleRecord,
    GoLive,
    ScreenshotCurrent,
    ToggleBool(BoolSetting),
    PopupFormat,
    PopupQuality,
    PopupFps,
    ChangeFolder,
    UpdateClick,
}

pub struct App {
    settings_tab: Option<SettingsTab>,
    hwnd: HWND,
    tray: Tray,
    settings: Settings,
    source: Source,
    monitors: Vec<MonitorTarget>,
    mic_cache: Vec<(String, String)>,
    scale: f32,
    cache: Option<(i32, i32, super::native::Dib)>,
    hits: Vec<Hit>,

    tx: Sender<AppEvent>,
    rx: Receiver<AppEvent>,

    rec: Option<Arc<Recorder>>,
    phase: RecPhase,
    paused: bool,
    last_sec: u64,
    peak: f32,
    last_export_progress: u32,
    last_update_progress: u32,

    rec_format: Format,
    rec_limit: Option<u32>,
    rec_live: bool,

    presets: Vec<Preset>,
    scenes: SceneStore,
    /// When true the main window previews and records the active scene instead of `source`.
    use_scene: bool,
    palette_hwnd: Option<HWND>,
    pending_start: Option<StartSpec>,
    preview: Option<Pixmap>,
    preview_raw: Option<Vec<u8>>,
    preview_old: Option<Vec<u8>>,
    preview_fade: Option<Instant>,
    preview_fade_ms: u32,
    preview_at: Instant,
    preview_dirty: bool,

    countdown: Option<CountdownState>,
    countdown_win: Option<FloatWindow>,
    countdown_pos: (i32, i32),

    bar: Option<FloatWindow>,
    bar_visible: bool,
    bar_pos: (i32, i32),

    export: Option<ExportJob>,
    pending: VecDeque<(Take, Format)>,
    recent: Vec<RecentItem>,
    last_screenshot: Option<PathBuf>,
    music: Option<MusicPlayer>,
    music_tick: u64,
    replay_mode: bool,
    presence: Option<Arc<std::sync::Mutex<Presence>>>,
    notice: Option<Notice>,
    picker_open: bool,

    update: Option<Update>,
    checking_update: bool,
    installing: Option<Arc<AtomicU32>>,

    quit_requested: bool,
    quitting: bool,
}

pub fn run(startup_notice: Option<&str>, start_hidden: bool) -> Result<(), String> {
    Settings::move_from_old_name();
    let settings = Settings::load();
    let monitors = Targets::monitors();
    let source = source_from_settings(&settings);
    let (tx, rx) = mpsc::channel();

    let class = to_wide("TaketwoMain");
    ui::register_class(
        PCWSTR(class.as_ptr()),
        Some(main_proc),
        true,
        Some(ui::app_icon()),
    )?;
    let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let title = to_wide("Taketwo");
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: MAIN_W as i32,
        bottom: MAIN_H as i32,
    };
    unsafe {
        let _ = AdjustWindowRectEx(
            &mut rc,
            style,
            false,
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
        );
    }
    let hwnd = unsafe {
        CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            80,
            80,
            rc.right - rc.left,
            rc.bottom - rc.top,
            HWND::default(),
            windows::Win32::UI::WindowsAndMessaging::HMENU::default(),
            hinstance,
            None,
        )
        .map_err(|e| e.to_string())?
    };

    let scale = window_scale(hwnd);

    // Size and center for the current DPI once the window exists.
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: (MAIN_W * scale).round() as i32,
        bottom: (MAIN_H * scale).round() as i32,
    };
    unsafe {
        let _ = AdjustWindowRectEx(
            &mut rc,
            style,
            false,
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
        );
        let (ow, oh) = (rc.right - rc.left, rc.bottom - rc.top);
        let work = monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| monitors.first())
            .map(|m| m.work)
            .unwrap_or(Rect::new(0, 0, 1280, 720));
        let x = work.left + ((work.width() - ow) / 2).max(0);
        let y = work.top + ((work.height() - oh) / 2).max(0);
        let _ = SetWindowPos(hwnd, HWND_TOP, x, y, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE);
        // Dark title bar to match the app's theme.
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20),
            &dark as *const _ as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let caption: u32 = 0x0018_1312;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(35),
            &caption as *const _ as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let text_color: u32 = 0x00F8_F3F1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(36),
            &text_color as *const _ as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }

    let tray = Tray::new(hwnd, ui::ICON_ICO, ui::RECORDING_ICO)?;
    let initial_format = Format::get(&settings.format);

    let mut app = Box::new(App {
        hwnd,
        tray,
        settings,
        source,
        monitors,
        mic_cache: Vec::new(),
        scale,
        cache: None,
        hits: Vec::new(),
        settings_tab: None,
        tx,
        rx,
        rec: None,
        phase: RecPhase::Idle,
        paused: false,
        last_sec: 0,
        peak: 0.0,
        last_export_progress: 0,
        last_update_progress: 0,
        rec_format: initial_format,
        rec_limit: None,
        rec_live: false,
        presets: presets::load_presets(&presets_file()),
        scenes: SceneStore::load(&scenes_file()),
        use_scene: false,
        palette_hwnd: None,
        pending_start: None,
        preview: None,
        preview_raw: None,
        preview_old: None,
        preview_fade: None,
        preview_fade_ms: 220,
        preview_at: Instant::now() - Duration::from_secs(60),
        preview_dirty: true,
        countdown: None,
        countdown_win: None,
        countdown_pos: (0, 0),
        bar: None,
        bar_visible: false,
        bar_pos: (0, 0),
        export: None,
        pending: VecDeque::new(),
        recent: Vec::new(),
        last_screenshot: None,
        music: None,
        music_tick: 0,
        replay_mode: false,
        presence: None,
        notice: None,
        picker_open: false,
        update: None,
        checking_update: false,
        installing: None,
        quit_requested: false,
        quitting: false,
    });

    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *app as *mut App as isize);
    }

    app.init(startup_notice, start_hidden);

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let main_hwnd = app.hwnd;
    drop(app);
    Hotkeys::unregister(main_hwnd);
    Ok(())
}

fn cycle_gain(cur: f32) -> f32 {
    const STEPS: [f32; 8] = [0.0, 0.25, 0.5, 0.75, 0.8, 1.0, 1.25, 1.5];
    STEPS
        .iter()
        .copied()
        .find(|&g| g > cur + 0.001)
        .unwrap_or(STEPS[0])
}

fn cycle_offset(cur: i32) -> i32 {
    const STEPS: [i32; 9] = [-500, -250, -100, -50, 0, 50, 100, 250, 500];
    STEPS.iter().copied().find(|&v| v > cur).unwrap_or(STEPS[0])
}

fn presets_file() -> PathBuf {
    home_dir().join("presets.json")
}

fn scenes_file() -> PathBuf {
    home_dir().join("scenes.json")
}

fn source_from_settings(s: &Settings) -> Source {
    if s.mode == "area" {
        if let Some(a) = &s.area {
            if a.len() == 4 {
                return Source::Area(Rect::new(a[0], a[1], a[0] + a[2], a[1] + a[3]));
            }
        }
    }
    Source::AllScreens
}

fn fmt_time(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn clean_label(s: &str, max_chars: usize) -> String {
    let one_line: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = one_line.trim();
    if trimmed.chars().count() > max_chars {
        let cut: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    } else {
        trimmed.to_string()
    }
}

fn file_size_label(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(m) => {
            let b = m.len() as f64;
            if b >= 1_073_741_824.0 {
                format!("{:.2} GB", b / 1_073_741_824.0)
            } else if b >= 1_048_576.0 {
                format!("{:.1} MB", b / 1_048_576.0)
            } else if b >= 1024.0 {
                format!("{:.0} KB", b / 1024.0)
            } else {
                format!("{b:.0} B")
            }
        }
        Err(_) => String::new(),
    }
}

fn scan_recents(folder: &Path) -> Vec<RecentItem> {
    let mut found: Vec<(std::time::SystemTime, RecentItem)> = Vec::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let is_recording = name.starts_with("Recording ");
        let is_shot = name.starts_with("Screenshot ");
        if !is_recording && !is_shot {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(
            ext.as_str(),
            "png"
                | "mp4"
                | "mkv"
                | "mov"
                | "webm"
                | "avi"
                | "wmv"
                | "gif"
                | "webp"
                | "mp3"
                | "m4a"
                | "wav"
        ) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        found.push((modified, RecentItem { path }));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, r)| r).take(6).collect()
}

impl App {
    fn init(&mut self, startup_notice: Option<&str>, start_hidden: bool) {
        self.refresh_monitors();
        self.recent = scan_recents(Path::new(&self.settings.folder));
        self.mic_cache = AudioInput::microphones();
        let tx_ctl = self.tx.clone();
        super::ipc::spawn_server(move |line| {
            let (rtx, rrx) = mpsc::channel::<String>();
            if tx_ctl.send(AppEvent::Control { line, reply: rtx }).is_err() {
                return "Error: Taketwo is shutting down.".to_string();
            }
            rrx.recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| "Error: timed out waiting for Taketwo.".to_string())
        });
        if !Hotkeys::register(self.hwnd) {
            Log::write("Some global hotkeys were already in use.");
        }
        if !self.settings.tray_hint_shown {
            self.settings.tray_hint_shown = true;
            self.settings.save();
            self.tray.say(
                "Taketwo is running",
                "Use the tray icon or Ctrl+Shift+F9 to record. Ctrl+Shift+F8 picks an area, Ctrl+Shift+F7 takes an area screenshot.",
            );
        }
        if let Some(n) = startup_notice {
            self.set_notice(n.to_string(), false);
        }
        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_ID, 33, None);
            if !start_hidden {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = UpdateWindow(self.hwnd);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
        self.spawn_update_check();
        if !self.settings.presence_client_id.is_empty() {
            self.start_presence();
        }
        let tx = self.tx.clone();
        let _ = thread::Builder::new()
            .name("taketwo-cleanup".to_string())
            .spawn(move || {
                Updater::clean_up();
                let _ = tx.send(AppEvent::UpdateCleanDone);
            });
        self.invalidate();
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn set_notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
            at: Instant::now(),
        });
        self.invalidate();
    }

    fn refresh_monitors(&mut self) {
        self.monitors = Targets::monitors();
        if let Source::Monitor { handle, .. } = &self.source {
            if !self.monitors.iter().any(|m| m.handle == *handle) {
                self.source = Source::AllScreens;
            }
        }
    }

    fn resolve(&self, source: &Source) -> Result<(CaptureTarget, String, String), String> {
        match source {
            Source::Area(area) => {
                let target = CaptureTarget::part(*area, &self.monitors);
                if target.monitors.is_empty() || area.width() < 2 || area.height() < 2 {
                    return Err(
                        "That area is no longer on any screen. Choose it again.".to_string()
                    );
                }
                let (w, h) = (area.width() & !1, area.height() & !1);
                Ok((
                    target,
                    "Selected area".to_string(),
                    format!("{} × {} at {}, {}", w, h, area.left, area.top),
                ))
            }
            Source::AllScreens => {
                if self.monitors.is_empty() {
                    return Err("No screens were found.".to_string());
                }
                let r = Targets::union(&self.monitors);
                let n = self.monitors.len();
                Ok((
                    CaptureTarget::of_monitors(self.monitors.clone()),
                    "All screens".to_string(),
                    format!(
                        "{} monitor{}  ·  {} × {}",
                        n,
                        if n == 1 { "" } else { "s" },
                        r.width(),
                        r.height()
                    ),
                ))
            }
            Source::Monitor { handle, .. } => {
                let m = self
                    .monitors
                    .iter()
                    .find(|m| m.handle == *handle)
                    .ok_or_else(|| "That monitor is no longer connected.".to_string())?;
                let target = CaptureTarget::of_monitors(vec![m.clone()]);
                Ok((
                    target,
                    m.label(),
                    format!(
                        "{} × {}  ·  {} Hz",
                        m.bounds.width(),
                        m.bounds.height(),
                        m.hertz
                    ),
                ))
            }
            Source::Window { handle, title, app } => {
                unsafe {
                    if !windows::Win32::UI::WindowsAndMessaging::IsWindow(HWND(*handle as *mut _))
                        .as_bool()
                    {
                        return Err("That window is no longer open.".to_string());
                    }
                }
                let frame = Targets::frame(*handle);
                if frame.width() < 2 || frame.height() < 2 {
                    return Err("That window is too small to capture.".to_string());
                }
                let target = CaptureTarget {
                    window: *handle,
                    monitors: Vec::new(),
                    area: None,
                };
                let name = if title.trim().is_empty() {
                    "Window".to_string()
                } else {
                    clean_label(title, 48)
                };
                let detail = if app.trim().is_empty() {
                    format!("{} × {}", frame.width(), frame.height())
                } else {
                    format!("{}  ·  {} × {}", app, frame.width(), frame.height())
                };
                Ok((target, name, detail))
            }
        }
    }

    fn source_summary(&self) -> (String, String) {
        match self.resolve(&self.source) {
            Ok((_, label, detail)) => (label, detail),
            Err(e) => ("Unavailable".to_string(), e),
        }
    }

    fn remember_source(&mut self) {
        match &self.source {
            Source::Area(a) => {
                self.settings.mode = "area".to_string();
                self.settings.area = Some(vec![a.left, a.top, a.width(), a.height()]);
            }
            Source::AllScreens => self.settings.mode = "full".to_string(),
            Source::Monitor { .. } => self.settings.mode = "monitor".to_string(),
            Source::Window { .. } => self.settings.mode = "window".to_string(),
        }
        self.settings.save();
    }

    fn set_source(&mut self, source: Source) {
        if self.is_busy() {
            self.set_notice("Stop the current recording first.", true);
            return;
        }
        self.source = source;
        self.use_scene = false;
        self.preview_dirty = true;
        self.remember_source();
        self.invalidate();
    }

    fn is_busy(&self) -> bool {
        self.phase != RecPhase::Idle || self.countdown.is_some() || self.picker_open
    }

    // ----------------------------------------------------------------- recording

    fn toggle_record(&mut self) {
        if self.countdown.is_some() {
            self.cancel_countdown();
            self.set_notice("Countdown cancelled.", false);
            return;
        }
        match self.phase {
            RecPhase::Idle => self.begin_record(),
            RecPhase::Starting | RecPhase::Recording => self.stop_recording(),
            RecPhase::Stopping => {}
        }
    }

    fn begin_record(&mut self) {
        if self.use_scene && self.scenes.active_scene().is_some() {
            self.start_scene_record();
            return;
        }
        let spec = match self.base_spec() {
            Ok(s) => s,
            Err(e) => {
                self.set_notice(e, true);
                return;
            }
        };
        self.launch_spec(spec);
    }

    fn base_spec(&self) -> Result<StartSpec, String> {
        if self.phase != RecPhase::Idle || self.picker_open || self.countdown.is_some() {
            return Err("Finish the current recording first.".to_string());
        }
        let (target, _, _) = self.resolve(&self.source)?;
        Ok(StartSpec {
            target,
            format: Format::get(&self.settings.format),
            quality: self.settings.quality,
            fps: self.settings.fps,
            countdown: self.settings.countdown,
            duration: None,
            out_size: None,
            stream: None,
            scene: None,
        })
    }

    fn launch_spec(&mut self, spec: StartSpec) {
        if spec.stream.is_none()
            && spec.format.audio_only
            && !(self.settings.system_sound || self.settings.microphone)
        {
            self.set_notice(
                "Sound-only formats need PC sound or microphone turned on.",
                true,
            );
            return;
        }
        if spec.countdown > 0 {
            self.pending_start = Some(spec.clone());
            self.start_countdown(spec.countdown);
        } else {
            self.start_with_spec(spec);
        }
    }

    fn start_with_spec(&mut self, spec: StartSpec) {
        let live = spec.stream.is_some();
        let scene = spec.scene.clone();
        let options = RecordOptions {
            target: spec.target,
            cursor: self.settings.cursor,
            system_sound: self.settings.system_sound,
            microphone: self.settings.microphone,
            microphone_id: self.settings.microphone_id.clone(),
            fps: spec.fps,
            quality: spec.quality,
            out_size: spec.out_size,
            stream: spec.stream,
            scene,
            system_gain: self.settings.system_gain,
            mic_gain: self.settings.mic_gain,
            system_offset_ms: self.settings.system_offset_ms,
            mic_offset_ms: self.settings.mic_offset_ms,
            mic_dsp: self.settings.mic_dsp,
        };
        let tx = self.tx.clone();
        let rec = Arc::new(Recorder::new(
            options,
            Box::new(move || {
                let _ = tx.send(AppEvent::RecorderDone);
            }),
        ));
        self.rec = Some(Arc::clone(&rec));
        self.settings_tab = None;
        self.phase = RecPhase::Starting;
        self.paused = false;
        self.peak = 0.0;
        self.last_sec = 0;
        self.last_export_progress = 0;
        self.notice = None;
        self.rec_format = spec.format;
        self.rec_limit = spec.duration;
        self.rec_live = live;
        let tx2 = self.tx.clone();
        let _ = thread::Builder::new()
            .name("taketwo-wait-start".to_string())
            .spawn(move || {
                let res = rec
                    .wait_started()
                    .unwrap_or_else(|| Err("The recorder did not start.".to_string()));
                let _ = tx2.send(AppEvent::RecorderStarted(res));
            });
        self.invalidate();
    }

    fn start_bang_record(&mut self, args: BangArgs) {
        if self.phase != RecPhase::Idle || self.picker_open || self.countdown.is_some() {
            self.set_notice("Finish the current recording first.", true);
            return;
        }
        let (target, _, _) = match self.resolve(&self.source) {
            Ok(v) => v,
            Err(e) => {
                self.set_notice(e, true);
                return;
            }
        };
        let out_size = match (args.width, args.height) {
            (Some(w), Some(h)) => Some(((w & !1).max(2), (h & !1).max(2))),
            _ => None,
        };
        let fmt_id = args.format.as_deref().unwrap_or(&self.settings.format);
        let spec = StartSpec {
            target,
            format: Format::get(fmt_id),
            quality: args.quality.unwrap_or(self.settings.quality).min(2),
            fps: args.fps.unwrap_or(self.settings.fps),
            countdown: args.countdown.unwrap_or(self.settings.countdown),
            duration: args.duration_secs,
            out_size,
            stream: None,
            scene: None,
        };
        self.launch_spec(spec);
    }

    fn stream_server(&self, service: &str) -> Option<String> {
        match service {
            "twitch" => Some("rtmps://live.twitch.tv/app".to_string()),
            "kick" => Some("rtmps://fa723fc1b171.global-contribute.live-video.net/app".to_string()),
            _ => {
                let url = self
                    .settings
                    .stream_url
                    .trim()
                    .trim_end_matches('/')
                    .to_string();
                if url.is_empty() { None } else { Some(url) }
            }
        }
    }

    fn build_stream(
        &self,
        args: &BangArgs,
    ) -> Result<(StreamConfig, Option<(u32, u32)>, i32), String> {
        let service = args
            .service
            .clone()
            .unwrap_or_else(|| self.settings.stream_service.clone());
        let base = self.stream_server(&service).ok_or_else(|| {
            "No stream server URL set. Use !url rtmp://... or choose Twitch or Kick.".to_string()
        })?;
        let key = secret::unprotect(&self.settings.stream_key_enc)
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| {
                "No stream key saved. Type !key <your stream key> in the command palette."
                    .to_string()
            })?;
        let url = format!("{}/{}", base, key.trim());
        let bitrate_kbps = args
            .bitrate_kbps
            .unwrap_or(self.settings.stream_bitrate)
            .clamp(300, 60_000);
        let (w, h) = match (args.width, args.height) {
            (Some(w), Some(h)) => (w & !1, h & !1),
            _ => {
                if self.settings.stream_width > 0 && self.settings.stream_height > 0 {
                    (
                        self.settings.stream_width & !1,
                        self.settings.stream_height & !1,
                    )
                } else {
                    (0, 0)
                }
            }
        };
        let out_size = if w >= 16 && h >= 16 {
            Some((w, h))
        } else {
            None
        };
        let local = if self.settings.stream_copy_local {
            let folder = PathBuf::from(&self.settings.folder);
            fs::create_dir_all(&folder)
                .map_err(|e| format!("Could not make the output folder: {e}"))?;
            let stem = format_still_stem("Stream");
            Some(screenshot::unique_output(&folder, &stem, ".mkv"))
        } else {
            None
        };
        let fps = args.fps.unwrap_or(self.settings.fps).clamp(5, 60);
        Ok((
            StreamConfig {
                url,
                bitrate_kbps,
                save_local_to: local,
            },
            out_size,
            fps,
        ))
    }

    fn start_stream(&mut self, args: BangArgs) {
        if self.phase != RecPhase::Idle || self.picker_open || self.countdown.is_some() {
            self.set_notice("Finish the current recording first.", true);
            return;
        }
        let (stream, out_size, fps) = match self.build_stream(&args) {
            Ok(v) => v,
            Err(e) => {
                self.set_notice(e, true);
                return;
            }
        };
        let (target, _, _) = match self.resolve(&self.source) {
            Ok(v) => v,
            Err(e) => {
                self.set_notice(e, true);
                return;
            }
        };
        let spec = StartSpec {
            target,
            format: Format::get("mkv"),
            quality: 1,
            fps,
            countdown: args.countdown.unwrap_or(0),
            duration: args.duration_secs,
            out_size,
            stream: Some(stream),
            scene: None,
        };
        self.launch_spec(spec);
    }

    /// Starts a 220 ms cross-fade of the preview from the old scene to the new one.
    fn begin_scene_fade(&mut self) {
        if self.settings.scene_transition == "fade" && self.settings.scene_fade_ms > 0 {
            if let Some(cur) = &self.preview_raw {
                self.preview_old = Some(cur.clone());
                self.preview_fade = Some(Instant::now());
                self.preview_fade_ms = self.settings.scene_fade_ms;
            }
        }
        self.preview_dirty = true;
    }

    /// Takes a PNG of the current source, runs Windows OCR, copies the text and saves a .txt beside it.
    fn ocr_current_screen(&mut self) -> String {
        let (target, _, _) = match self.resolve(&self.source) {
            Ok(t) => t,
            Err(e) => return format!("Error: {e}"),
        };
        let folder = PathBuf::from(&self.settings.folder);
        let still = match screenshot::take_screenshot(&target, self.settings.cursor, &folder) {
            Ok(s) => s,
            Err(e) => return format!("Error: {e}"),
        };
        self.last_screenshot = Some(still.path.clone());
        self.add_recent(still.path.clone());
        match super::ocr::recognize_file(&still.path) {
            Ok(text) if text.trim().is_empty() => "OCR found no text on screen.".to_string(),
            Ok(text) => {
                let copied = put_text_on_clipboard(self.hwnd, &text);
                let txt = still.path.with_extension("txt");
                let _ = fs::write(&txt, &text);
                let chars = text.chars().count();
                if copied {
                    format!("OCR: copied {chars} characters from the screen to the clipboard")
                } else {
                    format!("OCR: {chars} characters saved to {}", txt.display())
                }
            }
            Err(e) => format!("Error: OCR failed: {e}"),
        }
    }

    /// Runs Windows OCR on the most recent screenshot, copies the text and saves a .txt beside it.
    fn ocr_last_screenshot(&mut self) {
        let path = self.last_screenshot.clone().or_else(|| {
            self.recent
                .iter()
                .map(|r| r.path.clone())
                .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
        });
        let Some(path) = path else {
            self.set_notice("Take a screenshot first, then run OCR on it.", true);
            return;
        };
        match super::ocr::recognize_file(&path) {
            Ok(text) if text.trim().is_empty() => {
                self.set_notice("OCR found no text in the last screenshot.", false);
            }
            Ok(text) => {
                let copied = put_text_on_clipboard(self.hwnd, &text);
                let txt_path = path.with_extension("txt");
                let _ = fs::write(&txt_path, &text);
                let chars = text.chars().count();
                let msg = if copied {
                    format!(
                        "OCR: copied {chars} characters to the clipboard (saved {})",
                        txt_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    )
                } else {
                    format!("OCR: {chars} characters saved to {}", txt_path.display())
                };
                self.set_notice(msg, false);
            }
            Err(e) => self.set_notice(format!("OCR failed: {e}"), true),
        }
    }

    fn start_scene_record(&mut self) {
        if self.phase != RecPhase::Idle || self.picker_open || self.countdown.is_some() {
            self.set_notice("Finish the current recording first.", true);
            return;
        }
        let Some(scene) = self.scenes.active_scene().cloned() else {
            self.set_notice("No scenes found. Check scenes.json.", true);
            return;
        };
        let r = Targets::union(&self.monitors);
        let width = (if scene.width > 0 {
            scene.width
        } else {
            r.width().max(2) as u32
        }) & !1;
        let height = (if scene.height > 0 {
            scene.height
        } else {
            r.height().max(2) as u32
        }) & !1;
        if self.rec_live {
            self.set_notice("Stop streaming first.", true);
            return;
        }
        let spec = StartSpec {
            target: CaptureTarget::of_monitors(self.monitors.clone()),
            format: Format::get(&self.settings.format),
            quality: self.settings.quality,
            fps: self.settings.fps,
            countdown: self.settings.countdown,
            duration: None,
            out_size: Some((width.max(2), height.max(2))),
            stream: None,
            scene: Some(scene),
        };
        self.launch_spec(spec);
    }

    fn toggle_live(&mut self) {
        if self.rec_live && matches!(self.phase, RecPhase::Starting | RecPhase::Recording) {
            self.stop_recording();
        } else if self.phase == RecPhase::Idle && self.countdown.is_none() {
            self.start_stream(BangArgs::default());
        }
    }

    fn stop_recording(&mut self) {
        if matches!(self.phase, RecPhase::Starting | RecPhase::Recording) {
            if let Some(rec) = &self.rec {
                rec.stop();
            }
            self.phase = RecPhase::Stopping;
            self.update_bar();
            self.invalidate();
        }
    }

    fn toggle_pause(&mut self) {
        if self.phase == RecPhase::Recording {
            if let Some(rec) = &self.rec {
                let now = !self.paused;
                rec.set_paused(now);
                self.paused = now;
                self.update_bar();
                self.invalidate();
            }
        }
    }

    fn on_recorder_started(&mut self, res: Result<(), String>) {
        match res {
            Ok(()) if self.phase == RecPhase::Starting => {
                self.phase = RecPhase::Recording;
                self.tray.set_recording(true);
                self.show_bar();
                self.invalidate();
            }
            _ => {}
        }
    }

    fn on_recorder_done(&mut self) {
        let Some(rec) = self.rec.take() else {
            return;
        };
        let result = rec.try_take_finished();
        let was_live = self.rec_live;
        let was_replay = self.replay_mode;
        self.replay_mode = false;
        self.phase = RecPhase::Idle;
        self.paused = false;
        self.rec_live = false;
        self.rec_limit = None;
        self.tray.set_recording(false);
        self.hide_bar();
        self.invalidate();
        match result {
            Some(Ok(take)) => {
                if was_replay {
                    if !take.master.as_os_str().is_empty() {
                        let _ = fs::remove_file(&take.master);
                    }
                    if !self.quit_requested {
                        self.set_notice("Replay buffer stopped.", false);
                    }
                } else if take.streamed {
                    self.finish_stream(take);
                } else {
                    let fmt = self.rec_format;
                    if self.export.is_some() {
                        self.pending.push_back((take, fmt));
                        self.set_notice("Recording finished. It will be exported next.", false);
                    } else {
                        self.start_export(take, fmt);
                    }
                }
            }
            Some(Err(e)) => {
                if !self.quit_requested {
                    if was_live {
                        self.tray.say("Stream failed", &e);
                        self.set_notice(e, true);
                    } else {
                        self.tray.say("Recording failed", &e);
                        self.set_notice(format!("Recording failed: {e}"), true);
                    }
                }
            }
            None => {
                self.set_notice("The recorder ended unexpectedly.", true);
            }
        }
    }

    fn finish_stream(&mut self, take: Take) {
        let mut saved: Option<PathBuf> = None;
        if let Some(target) = &take.local_target {
            if !take.master.as_os_str().is_empty() && take.master.exists() {
                if let Some(parent) = target.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let moved = fs::rename(&take.master, target).is_ok() || {
                    let ok = fs::copy(&take.master, target).is_ok();
                    if ok {
                        let _ = fs::remove_file(&take.master);
                    }
                    ok
                };
                if moved {
                    if self.settings.copy_when_done {
                        put_file_on_clipboard(self.hwnd, target);
                    }
                    self.add_recent(target.clone());
                    saved = Some(target.clone());
                } else {
                    Log::write(format!(
                        "Could not move the stream copy to {}",
                        target.display()
                    ));
                }
            }
        }
        let text = match &saved {
            Some(p) => {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if self.settings.copy_when_done {
                    format!("Stream ended. Saved {name} and copied it to the clipboard.")
                } else {
                    format!("Stream ended. Saved {name}.")
                }
            }
            None => "Stream ended.".to_string(),
        };
        self.tray.say("Live stream ended", &text);
        self.set_notice(text, false);
        if !self.quit_requested {
            if let Some((take, fmt)) = self.pending.pop_front() {
                self.start_export(take, fmt);
            }
        }
    }

    fn start_export(&mut self, take: Take, format: Format) {
        let folder = PathBuf::from(&self.settings.folder);
        if let Err(e) = fs::create_dir_all(&folder) {
            let msg = format!("Could not make the output folder: {e}");
            self.tray.say("Recording not saved", &msg);
            self.set_notice(msg, true);
            let _ = fs::remove_file(&take.master);
            return;
        }
        let stem = format_recording_stem(&take.master);
        let output = screenshot::unique_output(&folder, &stem, format.ext);
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        self.export = Some(ExportJob {
            progress: Arc::clone(&progress),
            cancel: Arc::clone(&cancel),
        });
        self.last_export_progress = 0;
        let master = take.master.clone();
        let out_for_thread = output.clone();
        let tx = self.tx.clone();
        let has_audio = take.has_audio;
        let seconds = take.seconds;
        let warning = take.warning.clone();
        let _ = thread::Builder::new()
            .name("taketwo-export".to_string())
            .spawn(move || {
                let p = Arc::clone(&progress);
                let res = Ffmpeg::export(
                    &master,
                    &out_for_thread,
                    format,
                    has_audio,
                    seconds,
                    move |v| {
                        p.store((v.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
                    },
                    &cancel,
                );
                let (result, message) = match res {
                    Ok(()) => {
                        progress.store(1000, Ordering::Relaxed);
                        (ExportResult::Ok, String::new())
                    }
                    Err(ExportError::Cancelled) => (ExportResult::Cancelled, String::new()),
                    Err(ExportError::Failed(m)) => (ExportResult::Failed, m),
                };
                let _ = tx.send(AppEvent::ExportDone {
                    output: out_for_thread,
                    master,
                    result,
                    message,
                    warning,
                });
            });
        self.invalidate();
    }

    fn on_export_done(
        &mut self,
        output: PathBuf,
        master: PathBuf,
        result: ExportResult,
        message: String,
        warning: Option<String>,
    ) {
        self.export = None;
        let name = output
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "recording".to_string());
        match result {
            ExportResult::Ok => {
                let _ = fs::remove_file(&master);
                if self.settings.copy_when_done {
                    put_file_on_clipboard(self.hwnd, &output);
                }
                self.add_recent(output.clone());
                let text = match warning {
                    Some(w) => format!("Saved {name}. {w}"),
                    None => {
                        if self.settings.copy_when_done {
                            format!("Saved {name} and copied it to the clipboard.")
                        } else {
                            format!("Saved {name}.")
                        }
                    }
                };
                self.tray.say("Recording saved", &text);
                self.set_notice(text, false);
            }
            ExportResult::Cancelled => {
                let _ = fs::remove_file(&output);
                let _ = fs::remove_file(&master);
                if !self.quit_requested {
                    self.set_notice("Export cancelled.", false);
                }
            }
            ExportResult::Failed => {
                Log::write(format!("Export failed for {}: {message}", output.display()));
                self.tray.say("Export failed", &message);
                self.set_notice(format!("Export failed: {message}"), true);
            }
        }
        if !self.quit_requested {
            if let Some((take, fmt)) = self.pending.pop_front() {
                self.start_export(take, fmt);
            }
        }
        self.invalidate();
    }

    // ----------------------------------------------------------------- screenshots

    fn spawn_screenshot(&mut self, target: CaptureTarget) {
        let cursor = self.settings.cursor;
        let folder = PathBuf::from(&self.settings.folder);
        let tx = self.tx.clone();
        self.notice = Some(Notice {
            text: "Taking screenshot…".to_string(),
            error: false,
            at: Instant::now(),
        });
        self.invalidate();
        let _ = thread::Builder::new()
            .name("taketwo-shot".to_string())
            .spawn(move || {
                let res = screenshot::take_screenshot(&target, cursor, &folder);
                let _ = tx.send(AppEvent::ScreenshotDone(res));
            });
    }

    fn screenshot_current(&mut self) {
        match self.resolve(&self.source) {
            Ok((target, _, _)) => self.spawn_screenshot(target),
            Err(e) => self.set_notice(e, true),
        }
    }

    fn on_screenshot_done(&mut self, result: Result<Still, String>) {
        match result {
            Ok(still) => {
                self.last_screenshot = Some(still.path.clone());
                let copied = put_media_on_clipboard(
                    self.hwnd,
                    &still.path,
                    Some((&still.bgra, still.width, still.height)),
                );
                self.add_recent(still.path.clone());
                let name = still
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "screenshot.png".to_string());
                let text = if copied {
                    format!("Screenshot saved: {name} (copied to clipboard)")
                } else {
                    format!("Screenshot saved: {name}")
                };
                self.tray.say(
                    "Screenshot saved",
                    &format!("{name} ({})", file_size_label(&still.path)),
                );
                self.set_notice(text, false);
            }
            Err(e) => {
                self.tray.say("Screenshot failed", &e);
                self.set_notice(format!("Screenshot failed: {e}"), true);
            }
        }
    }

    fn add_recent(&mut self, path: PathBuf) {
        self.recent.retain(|r| r.path != path);
        self.recent.insert(0, RecentItem { path });
        self.recent.truncate(6);
    }

    // ----------------------------------------------------------------- area picker

    fn open_picker(&mut self, mode: AreaMode) {
        if self.picker_open {
            return;
        }
        if self.phase != RecPhase::Idle || self.countdown.is_some() {
            self.set_notice("Finish the current recording first.", true);
            return;
        }
        self.refresh_monitors();
        match picker::open_area_picker(self.hwnd, self.monitors.clone(), mode, self.tx.clone()) {
            Ok(()) => {
                self.picker_open = true;
            }
            Err(e) => {
                if mode == AreaMode::Record {
                    self.set_notice(format!("Could not open the area picker: {e}"), true);
                } else {
                    self.set_notice(format!("Could not open the area picker: {e}"), true);
                }
            }
        }
    }

    fn on_area_picked(&mut self, area: Rect, mode: AreaMode) {
        self.picker_open = false;
        self.source = Source::Area(area);
        self.remember_source();
        match mode {
            AreaMode::Record => {
                self.invalidate();
                self.begin_record();
            }
            AreaMode::Screenshot => {
                self.invalidate();
                let target = CaptureTarget::part(area, &self.monitors);
                if target.monitors.is_empty() {
                    self.set_notice("That area is no longer on any screen.", true);
                } else {
                    self.spawn_screenshot(target);
                }
            }
        }
    }

    // ----------------------------------------------------------------- countdown

    fn start_countdown(&mut self, duration: u32) {
        if self.countdown_win.is_none() {
            match FloatWindow::new(self.hwnd, false) {
                Ok(w) => self.countdown_win = Some(w),
                Err(_) => {
                    if let Some(spec) = self.pending_start.take() {
                        self.start_with_spec(spec);
                    }
                    return;
                }
            }
        }
        self.settings_tab = None;
        self.countdown = Some(CountdownState {
            duration,
            started: Instant::now(),
            last_sec: 0,
        });
        let w_px = (COUNT_W * self.scale).round() as i32;
        let h_px = (COUNT_H * self.scale).round() as i32;
        let work = self
            .monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| self.monitors.first())
            .map(|m| m.work)
            .unwrap_or(Rect::new(0, 0, 1280, 720));
        self.countdown_pos = (
            work.left + (work.width() - w_px) / 2,
            work.top + (work.height() - h_px) / 2,
        );
        self.draw_countdown(duration);
        self.invalidate();
    }

    fn cancel_countdown(&mut self) {
        self.countdown = None;
        self.pending_start = None;
        if let Some(w) = &self.countdown_win {
            w.hide();
        }
        self.invalidate();
    }

    fn draw_countdown(&mut self, sec: u32) {
        let scale = self.scale;
        let pw = (COUNT_W * scale).round() as u32;
        let ph = (COUNT_H * scale).round() as u32;
        let Some(mut pix) = Pixmap::new(pw, ph) else {
            return;
        };
        {
            let mut ui = Ui::new(&mut pix, scale);
            ui.circle(100.0, 100.0, 88.0, (18, 19, 24, 225));
            ui.ring(100.0, 100.0, 88.0, ACCENT, 5.0);
            ui.ring(100.0, 100.0, 78.0, (255, 255, 255, 22), 1.0);
            ui.text(
                "GET READY",
                100.0,
                52.0,
                11.0,
                Weight::SemiBold,
                MUTED,
                Align::Center,
            );
            ui.text(
                &sec.to_string(),
                100.0,
                106.0,
                86.0,
                Weight::Bold,
                TEXT,
                Align::Center,
            );
            ui.text(
                "recording starts",
                100.0,
                164.0,
                11.0,
                Weight::SemiBold,
                MUTED,
                Align::Center,
            );
        }
        if let Some(win) = &self.countdown_win {
            win.show(self.countdown_pos.0, self.countdown_pos.1, &pix);
        }
    }

    fn tick_countdown(&mut self) {
        let mut fire = false;
        let mut new_sec = None;
        if let Some(cd) = &mut self.countdown {
            let elapsed = cd.started.elapsed();
            if elapsed >= Duration::from_secs(cd.duration as u64) {
                fire = true;
            } else {
                let sec = cd.duration - elapsed.as_secs() as u32;
                if sec != cd.last_sec {
                    cd.last_sec = sec;
                    new_sec = Some(sec);
                }
            }
        }
        if let Some(sec) = new_sec {
            self.draw_countdown(sec);
        }
        if fire {
            self.countdown = None;
            if let Some(w) = &self.countdown_win {
                w.hide();
            }
            if let Some(spec) = self.pending_start.take() {
                self.start_with_spec(spec);
            }
        }
    }

    // ----------------------------------------------------------------- recording bar

    fn show_bar(&mut self) {
        if self.bar.is_none() {
            match FloatWindow::new(self.hwnd, true) {
                Ok(w) => self.bar = Some(w),
                Err(e) => {
                    Log::write(format!("Recording bar: {e}"));
                    return;
                }
            }
        }
        let w_px = (BAR_W * self.scale).round() as i32;
        let h_px = (BAR_H * self.scale).round() as i32;
        let work = self
            .monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| self.monitors.first())
            .map(|m| m.work)
            .unwrap_or(Rect::new(0, 0, 1280, 720));
        let x = work.left + (work.width() - w_px) / 2;
        let y = work.bottom - h_px - (44.0 * self.scale).round() as i32;
        self.bar_pos = (x, y);
        if let Some(pix) = self.render_bar() {
            if let Some(bar) = &self.bar {
                bar.show(x, y, &pix);
            }
        }
        self.bar_visible = true;
    }

    fn hide_bar(&mut self) {
        if let Some(bar) = &self.bar {
            bar.hide();
        }
        self.bar_visible = false;
    }

    fn update_bar(&mut self) {
        if !self.bar_visible {
            return;
        }
        if let Some(pix) = self.render_bar() {
            if let Some(bar) = &self.bar {
                bar.draw(self.bar_pos.0, self.bar_pos.1, &pix);
            }
        }
    }

    fn render_bar(&self) -> Option<Pixmap> {
        let scale = self.scale;
        let pw = (BAR_W * scale).round() as u32;
        let ph = (BAR_H * scale).round() as u32;
        let mut pix = Pixmap::new(pw, ph)?;
        {
            let mut ui = Ui::new(&mut pix, scale);
            ui.rect(0.0, 0.0, BAR_W, BAR_H, 20.0, (24, 26, 34, 244));
            ui.frame(0.0, 0.0, BAR_W, BAR_H, 20.0, (255, 255, 255, 30), 1.0);

            let secs = self
                .rec
                .as_ref()
                .map(|r| r.elapsed().as_secs())
                .unwrap_or(0);
            let (dot, caption) = match self.phase {
                RecPhase::Starting if self.rec_live => (YELLOW, "Going live"),
                RecPhase::Starting => (YELLOW, "Starting"),
                RecPhase::Recording if self.rec_live && self.paused => (YELLOW, "LIVE - paused"),
                RecPhase::Recording if self.rec_live => (ACCENT, "LIVE"),
                RecPhase::Recording if self.paused => (YELLOW, "Paused"),
                RecPhase::Recording => (ACCENT, "Recording"),
                RecPhase::Stopping => (MUTED, "Finishing"),
                RecPhase::Idle => (MUTED, "Ready"),
            };
            if self.phase == RecPhase::Recording && !self.paused {
                ui.ring(28.0, 34.0, 12.0, (255, 90, 95, 70), 2.0);
            }
            ui.circle(28.0, 34.0, 6.0, dot);
            ui.text(
                &fmt_time(secs),
                46.0,
                27.0,
                20.0,
                Weight::Bold,
                TEXT,
                Align::Left,
            );
            ui.text(
                caption,
                46.0,
                49.0,
                10.0,
                Weight::SemiBold,
                MUTED,
                Align::Left,
            );

            // Audio level bars
            let level = self.peak.clamp(0.0, 1.0).sqrt();
            let heights = [0.45, 0.75, 1.0, 0.68, 0.92, 0.6, 0.4];
            for (i, hf) in heights.iter().enumerate() {
                let bx = 150.0 + i as f32 * 7.0;
                let bh = 22.0 * hf;
                let by = 34.0 - bh / 2.0;
                ui.rect(bx, by, 4.0, bh, 2.0, (255, 255, 255, 30));
                let active = ((i as f32 + 1.0) / heights.len() as f32) <= level + 0.02;
                if active {
                    let c = if self.paused { MUTED } else { GREEN };
                    ui.rect(bx, by, 4.0, bh, 2.0, c);
                }
            }

            // Pause / resume button
            ui.circle(252.0, 34.0, 22.0, (255, 255, 255, 18));
            ui.frame(
                252.0 - 22.0,
                34.0 - 22.0,
                44.0,
                44.0,
                22.0,
                (255, 255, 255, 26),
                1.0,
            );
            if self.paused {
                ui.triangle(254.0, 34.0, 7.0, 8.0, TEXT);
            } else {
                ui.rect(245.0, 27.0, 4.5, 14.0, 1.5, TEXT);
                ui.rect(254.5, 27.0, 4.5, 14.0, 1.5, TEXT);
            }

            // Stop button
            ui.circle(304.0, 34.0, 22.0, ACCENT);
            ui.rect(298.0, 28.0, 12.0, 12.0, 3.0, (255, 255, 255, 255));
        }
        Some(pix)
    }

    fn on_float_input(&mut self, code: u32, lparam: LPARAM) {
        if code != WM_LBUTTONDOWN {
            return;
        }
        let x_px = (lparam.0 & 0xFFFF) as i16 as i32;
        let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        let x = x_px as f32 / self.scale;
        let y = y_px as f32 / self.scale;
        if (230.0..=274.0).contains(&x) && (12.0..=56.0).contains(&y) {
            self.toggle_pause();
            return;
        }
        if (282.0..=326.0).contains(&x) && (12.0..=56.0).contains(&y) {
            self.stop_recording();
            return;
        }
        if let Some(bar) = &self.bar {
            unsafe {
                let _ = ReleaseCapture();
                SendMessageW(
                    bar.hwnd,
                    WM_NCLBUTTONDOWN,
                    WPARAM(HTCAPTION as usize),
                    LPARAM(0),
                );
            }
        }
    }

    // ----------------------------------------------------------------- updates

    fn spawn_update_check(&mut self) {
        if self.checking_update || self.installing.is_some() {
            return;
        }
        self.checking_update = true;
        let tx = self.tx.clone();
        let _ = thread::Builder::new()
            .name("taketwo-update-check".to_string())
            .spawn(move || {
                let (update, problem) = Updater::check();
                let _ = tx.send(AppEvent::UpdateChecked(update, problem));
            });
        self.invalidate();
    }

    fn install_update(&mut self) {
        if self.installing.is_some() || self.checking_update {
            return;
        }
        let Some(u) = self.update.clone() else {
            return;
        };
        if self.phase != RecPhase::Idle
            || self.export.is_some()
            || !self.pending.is_empty()
            || self.countdown.is_some()
        {
            self.set_notice(
                "Stop recording and wait for exports to finish before updating.",
                true,
            );
            return;
        }
        let progress = Arc::new(AtomicU32::new(0));
        self.installing = Some(Arc::clone(&progress));
        self.last_update_progress = 0;
        let tx = self.tx.clone();
        let _ = thread::Builder::new()
            .name("taketwo-update-install".to_string())
            .spawn(move || {
                let res = Updater::install(&u, |p| {
                    progress.store((p.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
                });
                let _ = tx.send(AppEvent::UpdateInstalled(res));
            });
        self.invalidate();
    }

    // ----------------------------------------------------------------- tray and menus

    fn show_tray_menu(&mut self) {
        self.refresh_monitors();
        let tx = self.tx.clone();
        let mut items: Vec<TrayItem> = Vec::new();

        let tx_open = tx.clone();
        items.push(TrayItem::action("Open Taketwo", true, move || {
            let _ = tx_open.send(AppEvent::ShowMain);
        }));
        items.push(TrayItem::divider());

        let rec_label = if self.countdown.is_some() {
            "Cancel countdown"
        } else if self.rec_live && matches!(self.phase, RecPhase::Starting | RecPhase::Recording) {
            "Stop streaming"
        } else if matches!(self.phase, RecPhase::Starting | RecPhase::Recording) {
            "Stop recording"
        } else {
            "Start recording"
        };
        let tx_rec = tx.clone();
        items.push(TrayItem::action(
            rec_label,
            self.phase != RecPhase::Stopping,
            move || {
                let _ = tx_rec.send(AppEvent::ToggleRecord);
            },
        ));
        let (live_label, live_enabled) =
            if self.rec_live && matches!(self.phase, RecPhase::Starting | RecPhase::Recording) {
                ("End live stream".to_string(), true)
            } else if self.phase == RecPhase::Idle && self.countdown.is_none() {
                (
                    format!(
                        "Go live ({})",
                        presets::service_label(&self.settings.stream_service)
                    ),
                    true,
                )
            } else {
                ("Go live".to_string(), false)
            };
        let tx_live = tx.clone();
        items.push(TrayItem::action(live_label, live_enabled, move || {
            let _ = tx_live.send(AppEvent::GoLive);
        }));
        let tx_pause = tx.clone();
        items.push(TrayItem::check(
            "Pause recording",
            self.paused && self.phase == RecPhase::Recording,
            move || {
                let _ = tx_pause.send(AppEvent::TogglePause);
            },
        ));
        let tx_area = tx.clone();
        items.push(TrayItem::action(
            "Record area…",
            self.phase == RecPhase::Idle,
            move || {
                let _ = tx_area.send(AppEvent::RecordArea);
            },
        ));
        let tx_shot = tx.clone();
        items.push(TrayItem::action("Take screenshot", true, move || {
            let _ = tx_shot.send(AppEvent::ScreenshotCurrent);
        }));
        let tx_shot_area = tx.clone();
        items.push(TrayItem::action("Screenshot area…", true, move || {
            let _ = tx_shot_area.send(AppEvent::ScreenshotArea);
        }));
        items.push(TrayItem::divider());

        // Sources
        let mut source_items = Vec::new();
        let tx_all = tx.clone();
        source_items.push(TrayItem::check(
            "All screens",
            matches!(self.source, Source::AllScreens),
            move || {
                let _ = tx_all.send(AppEvent::SetSource(Source::AllScreens));
            },
        ));
        for m in &self.monitors {
            let tx_m = tx.clone();
            let handle = m.handle;
            let number = m.number;
            let label = format!(
                "Monitor {} ({}×{})",
                m.number,
                m.bounds.width(),
                m.bounds.height()
            );
            let checked = matches!(self.source, Source::Monitor { handle: h, .. } if h == m.handle);
            source_items.push(TrayItem::check(label, checked, move || {
                let _ = tx_m.send(AppEvent::SetSource(Source::Monitor { handle, number }));
            }));
        }
        let windows = Targets::windows();
        if !windows.is_empty() {
            source_items.push(TrayItem::divider());
            for w in windows.iter().take(20) {
                let tx_w = tx.clone();
                let handle = w.handle;
                let title = w.title.clone();
                let app = w.app.clone();
                let label = format!("{} - {}", clean_label(&w.title, 42), w.app);
                let checked =
                    matches!(&self.source, Source::Window { handle: h, .. } if *h == w.handle);
                source_items.push(TrayItem::check(label, checked, move || {
                    let _ = tx_w.send(AppEvent::SetSource(Source::Window {
                        handle,
                        title: title.clone(),
                        app: app.clone(),
                    }));
                }));
            }
        }
        items.push(TrayItem::submenu(
            "Capture source",
            self.phase == RecPhase::Idle,
            source_items,
        ));

        // Output settings
        let mut format_items = Vec::new();
        for f in Format::ALL {
            let tx_f = tx.clone();
            let id = f.id.to_string();
            let checked = self.settings.format == f.id;
            format_items.push(TrayItem::check(
                format!("{} - {}", f.name, f.hint),
                checked,
                move || {
                    let _ = tx_f.send(AppEvent::SetFormat(id.clone()));
                },
            ));
        }
        items.push(TrayItem::submenu("Output format", true, format_items));

        let mut quality_items = Vec::new();
        for (i, name) in ["Small", "Balanced", "High"].iter().enumerate() {
            let tx_q = tx.clone();
            quality_items.push(TrayItem::check(
                *name,
                self.settings.quality == i,
                move || {
                    let _ = tx_q.send(AppEvent::SetQuality(i));
                },
            ));
        }
        items.push(TrayItem::submenu("Quality", true, quality_items));

        let mut fps_items = Vec::new();
        for &rate in Settings::RATES {
            let tx_f = tx.clone();
            fps_items.push(TrayItem::check(
                format!("{rate} fps"),
                self.settings.fps == rate,
                move || {
                    let _ = tx_f.send(AppEvent::SetFps(rate));
                },
            ));
        }
        items.push(TrayItem::submenu("Frame rate", true, fps_items));

        let mut cd_items = Vec::new();
        for &secs in Settings::COUNTDOWNS {
            let tx_c = tx.clone();
            let label = if secs == 0 {
                "Off".to_string()
            } else {
                format!("{secs} seconds")
            };
            cd_items.push(TrayItem::check(
                label,
                self.settings.countdown == secs,
                move || {
                    let _ = tx_c.send(AppEvent::SetCountdown(secs));
                },
            ));
        }
        items.push(TrayItem::submenu("Countdown", true, cd_items));

        let tx_cursor = tx.clone();
        items.push(TrayItem::check(
            "Show cursor",
            self.settings.cursor,
            move || {
                let _ = tx_cursor.send(AppEvent::ToggleBool(BoolSetting::Cursor));
            },
        ));
        let tx_sound = tx.clone();
        items.push(TrayItem::check(
            "Record PC sound",
            self.settings.system_sound,
            move || {
                let _ = tx_sound.send(AppEvent::ToggleBool(BoolSetting::SystemSound));
            },
        ));
        let tx_mic = tx.clone();
        items.push(TrayItem::check(
            "Record microphone",
            self.settings.microphone,
            move || {
                let _ = tx_mic.send(AppEvent::ToggleBool(BoolSetting::Microphone));
            },
        ));
        let tx_mic_pick = tx.clone();
        items.push(TrayItem::action("Choose microphone…", true, move || {
            let _ = tx_mic_pick.send(AppEvent::OpenMicPicker);
        }));
        let tx_copy = tx.clone();
        items.push(TrayItem::check(
            "Copy finished files to clipboard",
            self.settings.copy_when_done,
            move || {
                let _ = tx_copy.send(AppEvent::ToggleBool(BoolSetting::CopyWhenDone));
            },
        ));
        items.push(TrayItem::divider());

        let tx_folder = tx.clone();
        items.push(TrayItem::action(
            "Open recordings folder",
            true,
            move || {
                let _ = tx_folder.send(AppEvent::OpenFolder);
            },
        ));
        if let Some(u) = &self.update {
            let tx_up = tx.clone();
            let ver = u.version;
            items.push(TrayItem::action(
                format!("Install update {ver}"),
                self.installing.is_none(),
                move || {
                    let _ = tx_up.send(AppEvent::InstallUpdate);
                },
            ));
        } else {
            let tx_chk = tx.clone();
            items.push(TrayItem::action(
                "Check for updates",
                !self.checking_update,
                move || {
                    let _ = tx_chk.send(AppEvent::CheckUpdates);
                },
            ));
        }
        items.push(TrayItem::divider());
        let tx_quit = tx.clone();
        items.push(TrayItem::action("Quit Taketwo", true, move || {
            let _ = tx_quit.send(AppEvent::Quit);
        }));

        self.tray.show_menu(items);
    }

    // ----------------------------------------------------------------- command palette and bangs

    fn open_palette(&mut self) {
        self.open_prompt("");
    }

    fn open_prompt(&mut self, initial: &str) {
        if let Some(h) = self.palette_hwnd.take() {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    h,
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            return;
        }
        if self.picker_open {
            return;
        }
        match palette::open_palette(
            self.hwnd,
            initial,
            &self.monitors,
            self.scale,
            self.palette_items(),
            self.presets.clone(),
            self.tx.clone(),
        ) {
            Ok(h) => self.palette_hwnd = Some(h),
            Err(e) => self.set_notice(format!("Could not open the command palette: {e}"), true),
        }
    }

    fn palette_items(&self) -> Vec<PaletteItem> {
        let mut v = Vec::new();
        let (title, detail) = self.source_summary();
        let busy = self.phase != RecPhase::Idle;
        let rec_title = if self.rec_live && busy {
            "Stop streaming"
        } else if busy {
            "Stop recording"
        } else {
            "Start recording"
        };
        v.push(PaletteItem::new(
            rec_title,
            format!("{title}  ·  {detail}"),
            "Record",
            "rec record start stop capture",
            PaletteAction::ToggleRecord,
        ));
        v.push(PaletteItem::new(
            if self.rec_live && busy {
                "End live stream"
            } else {
                "Go live"
            },
            format!(
                "{} · {} kbps",
                presets::service_label(&self.settings.stream_service),
                self.settings.stream_bitrate
            ),
            "Live",
            "live stream broadcast twitch kick rumble",
            PaletteAction::GoLive,
        ));
        if let Some(music) = &self.music {
            let now = music.now_playing();
            for (title, kw, action) in [
                (
                    "Music: Pause",
                    "music pause song audio",
                    PaletteAction::MusicPause,
                ),
                (
                    "Music: Resume",
                    "music resume play song audio",
                    PaletteAction::MusicResume,
                ),
                (
                    "Music: Next track",
                    "music next song skip audio",
                    PaletteAction::MusicNext,
                ),
                (
                    "Music: Previous track",
                    "music previous prev song audio",
                    PaletteAction::MusicPrev,
                ),
            ] {
                v.push(PaletteItem::new(title, now.clone(), "Music", kw, action));
            }
        }
        if let Ok(raw) = fs::read_to_string(home_dir().join("profiles.json")) {
            if let Ok(serde_json::Value::Object(map)) =
                serde_json::from_str::<serde_json::Value>(&raw)
            {
                let mut names: Vec<String> = map.keys().cloned().collect();
                names.sort();
                for name in names {
                    v.push(PaletteItem::new(
                        format!("Profile: {name}"),
                        "Load saved recording / streaming settings",
                        "Profiles",
                        "profile preset settings load",
                        PaletteAction::LoadProfile(name),
                    ));
                }
            }
        }
        if let Some(active) = self.scenes.active.clone() {
            v.push(PaletteItem::new(
                "Record active scene",
                format!("Scene: {active} — renders the scene layers (software compositor)"),
                "Scenes",
                "scene record composite layers",
                PaletteAction::RecordScene,
            ));
        }
        for (i, name) in self
            .scenes
            .scenes
            .iter()
            .map(|s| s.name.clone())
            .enumerate()
        {
            let active = self.scenes.active.as_deref() == Some(name.as_str());
            v.push(PaletteItem::new(
                format!("Scene: {name}"),
                if active {
                    format!(
                        "Active scene · {} source(s)",
                        self.scenes.scenes[i].sources.len()
                    )
                } else {
                    "Switch the active scene".to_string()
                },
                "Scenes",
                "scene switch composite layers",
                PaletteAction::SetScene(name),
            ));
        }
        if busy {
            v.push(PaletteItem::new(
                if self.paused { "Resume" } else { "Pause" },
                "Pause or resume the current capture",
                "Record",
                "pause resume",
                PaletteAction::TogglePause,
            ));
        }
        v.push(PaletteItem::new(
            "Screenshot current source",
            format!("Save a PNG of {title} and copy it to the clipboard"),
            "Capture",
            "screenshot capture image png snap",
            PaletteAction::ScreenshotCurrent,
        ));
        v.push(PaletteItem::new(
            "Screenshot an area",
            "Drag an area, save a PNG and copy it to the clipboard",
            "Capture",
            "screenshot area region png snap",
            PaletteAction::ScreenshotArea,
        ));
        v.push(PaletteItem::new(
            "OCR: screenshot current source and read text",
            "Takes a PNG of the current source, recognises text, copies it and saves a .txt",
            "Capture",
            "ocr read text recognize current screen source clipboard",
            PaletteAction::OcrCurrentScreen,
        ));
        v.push(PaletteItem::new(
            "OCR: read text from last screenshot",
            "Recognise text with Windows OCR, copy it to the clipboard and save a .txt",
            "Capture",
            "ocr read text recognize last screenshot clipboard",
            PaletteAction::OcrLastScreenshot,
        ));
        v.push(PaletteItem::new(
            "Record an area",
            "Pick an area of the screen to record",
            "Source",
            "area region pick select",
            PaletteAction::PickArea,
        ));
        v.push(PaletteItem::new(
            "Use all screens",
            "Capture every monitor together",
            "Source",
            "source fullscreen all screens full",
            PaletteAction::SetSource(Source::AllScreens),
        ));
        for m in &self.monitors {
            v.push(PaletteItem::new(
                format!("Use Monitor {}", m.number),
                format!("{} × {}", m.bounds.width(), m.bounds.height()),
                "Source",
                "monitor display screen",
                PaletteAction::SetSource(Source::Monitor {
                    handle: m.handle,
                    number: m.number,
                }),
            ));
        }
        let onoff = |b: bool| if b { "On" } else { "Off" };
        v.push(PaletteItem::new(
            format!("Cursor: {}", onoff(self.settings.cursor)),
            "Toggle the mouse cursor in recordings",
            "Settings",
            "cursor mouse pointer",
            PaletteAction::ToggleBool(BoolSetting::Cursor),
        ));
        v.push(PaletteItem::new(
            format!("PC sound: {}", onoff(self.settings.system_sound)),
            "Toggle recording what your PC plays",
            "Settings",
            "pc sound audio system speakers",
            PaletteAction::ToggleBool(BoolSetting::SystemSound),
        ));
        v.push(PaletteItem::new(
            format!(
                "PC sound volume: {:.0}% (cycle)",
                self.settings.system_gain * 100.0
            ),
            "Mixer gain for PC sound (0-200%)",
            "Settings",
            "volume gain pc sound audio mixer level",
            PaletteAction::CycleSystemGain,
        ));
        v.push(PaletteItem::new(
            format!(
                "Microphone volume: {:.0}% (cycle)",
                self.settings.mic_gain * 100.0
            ),
            "Mixer gain for the microphone (0-200%)",
            "Settings",
            "volume gain microphone mic audio mixer level",
            PaletteAction::CycleMicGain,
        ));
        v.push(PaletteItem::new(
            format!("Microphone cleanup: {}", onoff(self.settings.mic_dsp)),
            "High-pass filter (80 Hz) and soft noise gate on the microphone",
            "Settings",
            "microphone noise gate highpass cleanup dsp filter hiss",
            PaletteAction::ToggleBool(BoolSetting::MicDsp),
        ));
        v.push(PaletteItem::new(
            format!(
                "PC sound offset: {} ms (cycle)",
                self.settings.system_offset_ms
            ),
            "Sync offset for PC sound (negative = earlier)",
            "Settings",
            "offset sync delay pc sound audio mixer",
            PaletteAction::CycleSystemOffset,
        ));
        v.push(PaletteItem::new(
            format!(
                "Microphone offset: {} ms (cycle)",
                self.settings.mic_offset_ms
            ),
            "Sync offset for the microphone (negative = earlier)",
            "Settings",
            "offset sync delay microphone mic audio mixer",
            PaletteAction::CycleMicOffset,
        ));
        v.push(PaletteItem::new(
            format!("Microphone: {}", onoff(self.settings.microphone)),
            "Toggle recording your microphone",
            "Settings",
            "microphone mic voice",
            PaletteAction::ToggleBool(BoolSetting::Microphone),
        ));
        v.push(PaletteItem::new(
            format!("Copy when done: {}", onoff(self.settings.copy_when_done)),
            "Put finished files on the clipboard",
            "Settings",
            "copy clipboard paste",
            PaletteAction::ToggleBool(BoolSetting::CopyWhenDone),
        ));
        let trans_label = if self.settings.scene_transition == "cut" {
            "Cut".to_string()
        } else {
            format!("Fade {} ms", self.settings.scene_fade_ms)
        };
        v.push(PaletteItem::new(
            format!("Scene transition: {trans_label} (cycle)"),
            "Used when switching the active scene",
            "Scenes",
            "scene transition fade cut crossfade",
            PaletteAction::CycleSceneTransition,
        ));
        v.push(PaletteItem::new(
            format!("Live preview: {}", onoff(self.settings.live_preview)),
            "Throttled thumbnail preview in the main window (idle only)",
            "Settings",
            "live preview view thumbnail monitor performance",
            PaletteAction::ToggleBool(BoolSetting::LivePreview),
        ));
        for f in Format::ALL {
            v.push(PaletteItem::new(
                format!("Format: {}", f.name),
                f.hint,
                "Output",
                format!("format save as {}", f.id),
                PaletteAction::SetFormat(f.id.to_string()),
            ));
        }
        for &rate in Settings::RATES {
            v.push(PaletteItem::new(
                format!("Frame rate: {rate} fps"),
                "Set recording frame rate",
                "Output",
                "fps frame rate speed",
                PaletteAction::SetFps(rate),
            ));
        }
        for (i, q) in ["Small", "Balanced", "High"].iter().enumerate() {
            v.push(PaletteItem::new(
                format!("Quality: {q}"),
                "Set recording quality",
                "Output",
                "quality bitrate size",
                PaletteAction::SetQuality(i),
            ));
        }
        for &c in Settings::COUNTDOWNS {
            let label = if c == 0 {
                "Off".to_string()
            } else {
                format!("{c} s")
            };
            v.push(PaletteItem::new(
                format!("Countdown: {label}"),
                "Wait before recording starts",
                "Output",
                "countdown timer delay",
                PaletteAction::SetCountdown(c),
            ));
        }
        v.push(PaletteItem::new(
            format!(
                "Stream service: {} (cycle)",
                presets::service_label(&self.settings.stream_service)
            ),
            "Twitch, Kick, Rumble or custom server URL",
            "Live",
            "stream service twitch kick rumble url",
            PaletteAction::CycleStreamService,
        ));
        v.push(PaletteItem::new(
            format!(
                "Stream bitrate: {} kbps (cycle)",
                self.settings.stream_bitrate
            ),
            "Video bitrate for live streams",
            "Live",
            "stream bitrate quality live",
            PaletteAction::CycleStreamBitrate,
        ));
        let res = if self.settings.stream_width > 0 {
            format!(
                "{} × {}",
                self.settings.stream_width, self.settings.stream_height
            )
        } else {
            "Source".to_string()
        };
        v.push(PaletteItem::new(
            format!("Stream resolution: {res} (cycle)"),
            "Optional downscale for live streams",
            "Live",
            "stream resolution size scale",
            PaletteAction::CycleStreamResolution,
        ));
        v.push(PaletteItem::new(
            format!(
                "Save local copy while streaming: {}",
                onoff(self.settings.stream_copy_local)
            ),
            "Also write an MKV file while live",
            "Live",
            "stream local copy record file",
            PaletteAction::ToggleStreamLocal,
        ));
        let key_state = if self.settings.stream_key_enc.is_empty() {
            "not set"
        } else {
            "saved"
        };
        v.push(PaletteItem::new(
            format!("Stream key: {key_state}"),
            "Select, paste with Ctrl+V, then press Enter to save",
            "Live",
            "stream key secret token",
            PaletteAction::EditStreamKey,
        ));
        v.push(PaletteItem::new(
            "Open recordings folder",
            self.settings.folder.clone(),
            "Files",
            "folder open explorer videos",
            PaletteAction::OpenFolder,
        ));
        v.push(PaletteItem::new(
            "Open Taketwo window",
            "Show the main window",
            "App",
            "show window main",
            PaletteAction::ShowMain,
        ));
        v.push(PaletteItem::new(
            "Check for updates",
            "Look for a newer release on GitHub",
            "App",
            "update upgrade version",
            PaletteAction::CheckUpdates,
        ));
        v.push(PaletteItem::new(
            "Quit Taketwo",
            "Close the app completely",
            "App",
            "quit exit close",
            PaletteAction::Quit,
        ));
        v
    }

    fn on_palette_action(&mut self, action: PaletteAction) {
        match action {
            PaletteAction::ToggleRecord => self.toggle_record(),
            PaletteAction::TogglePause => self.toggle_pause(),
            PaletteAction::GoLive => self.toggle_live(),
            PaletteAction::ScreenshotCurrent => self.screenshot_current(),
            PaletteAction::ScreenshotArea => self.open_picker(AreaMode::Screenshot),
            PaletteAction::PickArea => self.open_picker(AreaMode::Record),
            PaletteAction::SetSource(s) => self.set_source(s),
            PaletteAction::SetFormat(id) => self.handle_event(AppEvent::SetFormat(id)),
            PaletteAction::SetFps(r) => self.handle_event(AppEvent::SetFps(r)),
            PaletteAction::SetQuality(q) => self.handle_event(AppEvent::SetQuality(q)),
            PaletteAction::SetCountdown(c) => self.handle_event(AppEvent::SetCountdown(c)),
            PaletteAction::ToggleBool(b) => self.toggle_bool(b),
            PaletteAction::CycleStreamService => self.cycle_stream_service(),
            PaletteAction::CycleStreamBitrate => self.cycle_stream_bitrate(),
            PaletteAction::CycleStreamResolution => self.cycle_stream_resolution(),
            PaletteAction::ToggleStreamLocal => {
                self.settings.stream_copy_local = !self.settings.stream_copy_local;
                self.settings.save();
                self.set_notice(
                    format!(
                        "Save local copy while streaming: {}",
                        if self.settings.stream_copy_local {
                            "On"
                        } else {
                            "Off"
                        }
                    ),
                    false,
                );
            }
            PaletteAction::CycleSceneTransition => {
                const OPTS: [(&str, u32); 4] =
                    [("fade", 150), ("fade", 220), ("fade", 400), ("cut", 0)];
                let cur = (
                    self.settings.scene_transition.as_str(),
                    self.settings.scene_fade_ms,
                );
                let idx = OPTS.iter().position(|o| *o == cur).unwrap_or(0);
                let (t, ms) = OPTS[(idx + 1) % OPTS.len()];
                self.settings.scene_transition = t.to_string();
                self.settings.scene_fade_ms = ms.max(50);
                self.settings.save();
                self.set_notice(
                    if t == "cut" {
                        "Scene transition: Cut".to_string()
                    } else {
                        format!("Scene transition: Fade {ms} ms")
                    },
                    false,
                );
            }
            PaletteAction::CycleSystemGain => {
                self.settings.system_gain = cycle_gain(self.settings.system_gain);
                self.settings.save();
                self.set_notice(
                    format!("PC sound volume: {:.0}%", self.settings.system_gain * 100.0),
                    false,
                );
            }
            PaletteAction::CycleMicGain => {
                self.settings.mic_gain = cycle_gain(self.settings.mic_gain);
                self.settings.save();
                self.set_notice(
                    format!("Microphone volume: {:.0}%", self.settings.mic_gain * 100.0),
                    false,
                );
            }
            PaletteAction::CycleSystemOffset => {
                self.settings.system_offset_ms = cycle_offset(self.settings.system_offset_ms);
                self.settings.save();
                self.set_notice(
                    format!("PC sound offset: {} ms", self.settings.system_offset_ms),
                    false,
                );
            }
            PaletteAction::CycleMicOffset => {
                self.settings.mic_offset_ms = cycle_offset(self.settings.mic_offset_ms);
                self.settings.save();
                self.set_notice(
                    format!("Microphone offset: {} ms", self.settings.mic_offset_ms),
                    false,
                );
            }
            PaletteAction::OpenFolder => self.open_folder(),
            PaletteAction::CheckUpdates => self.spawn_check_updates_now(),
            PaletteAction::ShowMain => self.show_main(),
            PaletteAction::Quit => self.request_quit(),
            PaletteAction::RunBang(s) => self.run_bang(&s),
            PaletteAction::SetScene(name) => {
                if self.scenes.set_active(&name) {
                    self.use_scene = true;
                    self.begin_scene_fade();
                    let _ = self.scenes.save(&scenes_file());
                    self.set_notice(format!("Active scene: {name}"), false);
                } else {
                    self.set_notice(format!("Scene not found: {name}"), true);
                }
            }
            PaletteAction::RecordScene => self.start_scene_record(),
            PaletteAction::OcrLastScreenshot => self.ocr_last_screenshot(),
            PaletteAction::OcrCurrentScreen => {
                let msg = self.ocr_current_screen();
                let err = msg.starts_with("Error:");
                self.set_notice(msg, err);
            }
            PaletteAction::MusicPause => {
                if let Some(p) = self.music.as_ref() {
                    match p.pause() {
                        Ok(()) => self.set_notice("Music paused.", false),
                        Err(e) => self.set_notice(format!("Music: {e}"), true),
                    }
                } else {
                    self.set_notice("Nothing is playing.", false);
                }
            }
            PaletteAction::MusicResume => {
                if let Some(p) = self.music.as_ref() {
                    match p.resume() {
                        Ok(()) => self.set_notice("Music resumed.", false),
                        Err(e) => self.set_notice(format!("Music: {e}"), true),
                    }
                } else {
                    self.set_notice("Nothing is playing.", false);
                }
            }
            PaletteAction::MusicNext | PaletteAction::MusicPrev => {
                let next = matches!(action, PaletteAction::MusicNext);
                let outcome: Result<String, String> = match self.music.as_mut() {
                    Some(p) => {
                        let r = if next { p.next() } else { p.prev() };
                        r.map(|_| p.now_playing())
                    }
                    None => Ok("Nothing is playing.".to_string()),
                };
                match outcome {
                    Ok(msg) => self.set_notice(msg, false),
                    Err(e) => self.set_notice(format!("Music: {e}"), true),
                }
            }
            PaletteAction::LoadProfile(name) => {
                let msg = self.profile_command(&format!("load {name}"));
                let err = msg.starts_with("Error:");
                self.set_notice(msg, err);
            }
            PaletteAction::Noop | PaletteAction::EditStreamKey => {}
        }
    }

    fn cycle_stream_service(&mut self) {
        let cur = presets::SERVICES
            .iter()
            .position(|s| *s == self.settings.stream_service)
            .unwrap_or(0);
        let next = presets::SERVICES[(cur + 1) % presets::SERVICES.len()];
        self.settings.stream_service = next.to_string();
        self.settings.save();
        let extra = if next == "rumble" || next == "custom" {
            " Set the ingest URL with !url rtmp://..."
        } else {
            ""
        };
        self.set_notice(
            format!("Stream service: {}.{extra}", presets::service_label(next)),
            false,
        );
    }

    fn cycle_stream_bitrate(&mut self) {
        const RATES: &[u32] = &[2500, 4000, 6000, 8000, 12000, 16000, 20000, 30000];
        let cur = self.settings.stream_bitrate;
        let next = RATES.iter().copied().find(|&r| r > cur).unwrap_or(RATES[0]);
        self.settings.stream_bitrate = next;
        self.settings.save();
        self.set_notice(format!("Stream bitrate: {next} kbps"), false);
    }

    fn cycle_stream_resolution(&mut self) {
        const SIZES: &[(u32, u32)] = &[
            (0, 0),
            (1920, 1080),
            (2560, 1440),
            (1280, 720),
            (3840, 2160),
        ];
        let cur = (self.settings.stream_width, self.settings.stream_height);
        let idx = SIZES.iter().position(|&s| s == cur).unwrap_or(0);
        let (w, h) = SIZES[(idx + 1) % SIZES.len()];
        self.settings.stream_width = w;
        self.settings.stream_height = h;
        self.settings.save();
        if w == 0 {
            self.set_notice("Stream resolution: Source", false);
        } else {
            self.set_notice(format!("Stream resolution: {w} × {h}"), false);
        }
    }

    /// Handles `!scene …` commands: select, add, remove, or add a source layer.
    /// Rolling instant replay: `!replay start`, `!replay [seconds]` saves the last N seconds, `!replay stop`.
    fn replay_command(&mut self, rest: &str) -> String {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let cmd = tokens
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        match cmd.as_str() {
            "stop" | "off" => {
                if self.replay_mode
                    && matches!(self.phase, RecPhase::Starting | RecPhase::Recording)
                {
                    self.stop_recording();
                    "Replay buffer stopped.".to_string()
                } else {
                    "Replay buffer is not running.".to_string()
                }
            }
            "status" => {
                if self.replay_mode && self.phase == RecPhase::Recording {
                    let secs = self
                        .rec
                        .as_ref()
                        .map(|r| r.elapsed().as_secs())
                        .unwrap_or(0);
                    format!(
                        "Replay buffer running ({}, {}s buffered). Use !replay <seconds> to save or !replay stop.",
                        self.settings.format, secs
                    )
                } else {
                    "Replay buffer is not running. Start it with !replay start.".to_string()
                }
            }
            _ => {
                if !self.replay_mode || self.phase != RecPhase::Recording {
                    // Start a continuous background recording (Matroska master) that never exports on stop.
                    if self.phase != RecPhase::Idle || self.picker_open || self.countdown.is_some()
                    {
                        return "Error: finish the current recording or stream before starting the replay buffer.".to_string();
                    }
                    if self.rec_live {
                        return "Error: stop streaming first.".to_string();
                    }
                    if let Err(e) = self.base_spec() {
                        return format!("Error: {e}");
                    }
                    let mut spec = self.base_spec().unwrap();
                    spec.format = Format::get("mkv");
                    spec.countdown = 0;
                    spec.duration = None;
                    spec.out_size = None;
                    spec.stream = None;
                    spec.scene = None;
                    self.replay_mode = true;
                    self.start_with_spec(spec);
                    return "Replay buffer started in the background. Use !replay <seconds> to save the last moments (e.g. !replay 30) or !replay stop to discard.".to_string();
                }
                let secs = if cmd.is_empty() {
                    30.0
                } else {
                    match cmd.trim_end_matches('s').parse::<f64>() {
                        Ok(v) if (1.0..=3600.0).contains(&v) => v,
                        _ => {
                            return "Error: usage: !replay [seconds] | start | stop | status"
                                .to_string();
                        }
                    }
                };
                let Some(rec) = self.rec.as_ref() else {
                    return "Replay buffer is not ready yet.".to_string();
                };
                let Some(master) = rec.master_path() else {
                    return "Replay buffer is still starting. Try again in a moment.".to_string();
                };
                let _ = fs::create_dir_all(session_dir());
                let snapshot = session_dir().join(format!(
                    "replay-{}.nut",
                    super::native::format_session_stamp()
                ));
                let folder = PathBuf::from(&self.settings.folder);
                let _ = fs::create_dir_all(&folder);
                let stem = format_still_stem("Replay");
                let output = screenshot::unique_output(&folder, &stem, ".mkv");
                let tx = self.tx.clone();
                let out_for_thread = output.clone();
                let snap_for_thread = snapshot.clone();
                let master_for_thread = master.clone();
                let _ = thread::Builder::new()
                    .name("taketwo-replay".to_string())
                    .spawn(move || {
                        let result = (|| -> Result<PathBuf, String> {
                            fs::copy(&master_for_thread, &snap_for_thread).map_err(|e| {
                                format!("could not snapshot the replay buffer: {e}")
                            })?;
                            let args = crate::core::formats::FfmpegArgs::clip(
                                &snap_for_thread.to_string_lossy(),
                                &out_for_thread.to_string_lossy(),
                                secs,
                            );
                            let mut child = Ffmpeg::start(&args, false)?;
                            let err_thread = child.stderr.take().map(|mut stderr| {
                                thread::spawn(move || {
                                    use std::io::Read;
                                    let mut s = String::new();
                                    let _ = stderr.read_to_string(&mut s);
                                    s
                                })
                            });
                            let start = Instant::now();
                            let mut status = None;
                            while start.elapsed() < Duration::from_secs(25) {
                                match child.try_wait() {
                                    Ok(Some(st)) => {
                                        status = Some(st);
                                        break;
                                    }
                                    Ok(None) => thread::sleep(Duration::from_millis(30)),
                                    Err(e) => return Err(e.to_string()),
                                }
                            }
                            if status.is_none() {
                                let _ = child.kill();
                                let _ = child.wait();
                            }
                            let err = err_thread
                                .map(|t| t.join().unwrap_or_default())
                                .unwrap_or_default();
                            match status {
                                Some(st) if st.success() => Ok(out_for_thread.clone()),
                                Some(_) => Err(Ffmpeg::last_line(&err)
                                    .unwrap_or_else(|| "ffmpeg error".to_string())),
                                None => {
                                    Err("timed out while extracting the last seconds".to_string())
                                }
                            }
                        })();
                        let _ = fs::remove_file(&snap_for_thread);
                        if result.is_err() {
                            let _ = fs::remove_file(&out_for_thread);
                        }
                        let _ = tx.send(AppEvent::ReplayDone(result));
                    });
                return format!(
                    "Saving the last {}s replay in the background…",
                    secs.round() as u32
                );
            }
        }
    }

    /// Saves the last few seconds of the latest recording (or a given file) as a new clip.
    fn clip_command(&mut self, rest: &str) -> String {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let secs = tokens
            .first()
            .and_then(|t| t.trim_end_matches('s').parse::<f64>().ok())
            .filter(|v| *v >= 0.5 && *v <= 86_400.0)
            .unwrap_or(15.0);
        let given_path = if let Some(first) = tokens.first() {
            if first.trim_end_matches('s').parse::<f64>().is_ok() {
                if tokens.len() > 1 {
                    Some(PathBuf::from(tokens[1..].join(" ").trim_matches('"')))
                } else {
                    None
                }
            } else {
                Some(PathBuf::from(rest.trim().trim_matches('"')))
            }
        } else {
            None
        };
        let input = match given_path {
            Some(p) => p,
            None => match self.recent.iter().map(|r| r.path.clone()).find(|p| {
                matches!(
                    p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
                    Some("mp4" | "mkv" | "mov" | "webm" | "avi" | "wmv")
                )
            }) {
                Some(p) => p,
                None => return "No recording found to clip. Record something first or pass a file path.".to_string(),
            },
        };
        if !input.exists() {
            return format!("Error: file not found: {}", input.display());
        }
        let folder = input
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from(&self.settings.folder));
        let _ = fs::create_dir_all(&folder);
        let stem = input
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Recording".to_string());
        let ext_raw = input
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_else(|| "mp4".to_string());
        let ext = format!(
            ".{}",
            if matches!(ext_raw.as_str(), "mp4" | "mkv" | "mov") {
                ext_raw.as_str()
            } else {
                "mkv"
            }
        );
        let out_stem = format!("{stem} clip {}s", secs.round() as u32);
        let output = screenshot::unique_output(&folder, &out_stem, &ext);
        let args = crate::core::formats::FfmpegArgs::clip(
            &input.to_string_lossy(),
            &output.to_string_lossy(),
            secs,
        );
        let mut child = match Ffmpeg::start(&args, false) {
            Ok(c) => c,
            Err(e) => return format!("Error: {e}"),
        };
        let mut err = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            use std::io::Read;
            let _ = stderr.read_to_string(&mut err);
        }
        match child.wait() {
            Ok(st) if st.success() => {
                let name = output
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.add_recent(output);
                format!("Saved clip: {name}")
            }
            Ok(_) => format!(
                "Error: clip failed: {}",
                Ffmpeg::last_line(&err).unwrap_or_else(|| "ffmpeg error".to_string())
            ),
            Err(e) => format!("Error: {e}"),
        }
    }

    /// Saved settings profiles: `!profile save <name>`, `!profile load <name>`, `!profile delete <name>`, `!profiles`.
    fn profile_command(&mut self, rest: &str) -> String {
        let file = home_dir().join("profiles.json");
        let mut store: serde_json::Map<String, serde_json::Value> = fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let cmd = tokens
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let save_file = |store: &serde_json::Map<String, serde_json::Value>| -> Result<(), String> {
            let json = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
            fs::write(&file, json).map_err(|e| e.to_string())
        };
        match cmd.as_str() {
            "" | "list" => {
                if store.is_empty() {
                    "No profiles saved. Use !profile save <name>".to_string()
                } else {
                    let mut names: Vec<&String> = store.keys().collect();
                    names.sort();
                    names
                        .iter()
                        .map(|n| {
                            format!("{}{}", n, if *n == &self.settings.format { "" } else { "" })
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            "save" => {
                let Some(name) = tokens.get(1) else {
                    return "Error: usage: !profile save <name>".to_string();
                };
                if tokens.len() > 2 {
                    return "Error: profile names cannot contain spaces".to_string();
                }
                let mut snapshot = self.settings.clone();
                // Do not duplicate secrets inside profiles.
                snapshot.stream_key_enc = String::new();
                snapshot.subsonic_pass_enc = String::new();
                let value = match serde_json::to_value(&snapshot) {
                    Ok(v) => v,
                    Err(e) => return format!("Error: {e}"),
                };
                store.insert((*name).to_string(), value);
                match save_file(&store) {
                    Ok(()) => format!("Saved profile {name}."),
                    Err(e) => format!("Error: could not save profiles: {e}"),
                }
            }
            "load" => {
                let Some(name) = tokens.get(1) else {
                    return "Error: usage: !profile load <name>".to_string();
                };
                let Some(value) = store.get(*name).cloned() else {
                    return format!("Error: profile not found: {name}");
                };
                let mut loaded: Settings = match serde_json::from_value(value) {
                    Ok(s) => s,
                    Err(e) => return format!("Error: bad profile: {e}"),
                };
                if self.phase != RecPhase::Idle {
                    return "Error: stop recording or streaming before loading a profile."
                        .to_string();
                }
                loaded.stream_key_enc = self.settings.stream_key_enc.clone();
                loaded.subsonic_pass_enc = self.settings.subsonic_pass_enc.clone();
                loaded.folder = self.settings.folder.clone();
                loaded.stream_service = if ["twitch", "kick", "rumble", "custom"]
                    .contains(&loaded.stream_service.as_str())
                {
                    loaded.stream_service
                } else {
                    "twitch".to_string()
                };
                loaded.quality = loaded.quality.min(2);
                if !Settings::RATES.contains(&loaded.fps) {
                    loaded.fps = 60;
                }
                if !Settings::COUNTDOWNS.contains(&loaded.countdown) {
                    loaded.countdown = 0;
                }
                self.settings = loaded;
                self.scenes.active = self.scenes.active.clone();
                self.use_scene = false;
                self.preview_dirty = true;
                self.settings.save();
                self.invalidate();
                format!("Loaded profile {name}.")
            }
            "delete" | "del" | "remove" | "rm" => {
                let Some(name) = tokens.get(1) else {
                    return "Error: usage: !profile delete <name>".to_string();
                };
                if store.remove(*name).is_none() {
                    return format!("Error: profile not found: {name}");
                }
                match save_file(&store) {
                    Ok(()) => format!("Deleted profile {name}."),
                    Err(e) => format!("Error: {e}"),
                }
            }
            _ => {
                "Usage: !profile save <name> | load <name> | delete <name> | !profiles".to_string()
            }
        }
    }

    fn start_presence(&mut self) {
        let id = self.settings.presence_client_id.trim().to_string();
        if id.is_empty() {
            self.presence = None;
            return;
        }
        let shared = Arc::new(std::sync::Mutex::new(Presence::default()));
        self.presence = Some(Arc::clone(&shared));
        presence::spawn(id, self.settings.presence_pipe.clone(), shared);
    }

    fn update_presence(&self) {
        let Some(shared) = &self.presence else {
            return;
        };
        let details = match self.phase {
            RecPhase::Idle => {
                if self.countdown.is_some() {
                    "Starting soon"
                } else if self.export.is_some() {
                    "Exporting a recording"
                } else if self.replay_mode {
                    "Replay buffer on"
                } else {
                    "Idle"
                }
            }
            RecPhase::Starting => "Starting capture",
            RecPhase::Recording => {
                if self.rec_live {
                    "Live streaming"
                } else if self.replay_mode {
                    "Replay buffer on"
                } else {
                    "Recording"
                }
            }
            RecPhase::Stopping => "Finishing capture",
        };
        let state = if self.use_scene {
            self.scenes
                .active
                .clone()
                .map(|n| format!("Scene: {n}"))
                .unwrap_or_else(|| "Taketwo".to_string())
        } else {
            self.source_summary().0
        };
        if let Ok(mut g) = shared.lock() {
            g.details = details.to_string();
            g.state = state;
        }
    }

    /// Handles display presence: `!presence <client_id> [pipe]` enables, `!presence off` disables, `!presence` shows status.
    fn presence_command(&mut self, rest: &str) -> String {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        match tokens.first().map(|s| s.to_ascii_lowercase()).as_deref() {
            None | Some("status") => {
                if self.settings.presence_client_id.is_empty() {
                    "Rich Presence: off. Use !presence <client_id> [pipe-path]".to_string()
                } else {
                    format!(
                        "Rich Presence: client {} (pipe: {})",
                        self.settings.presence_client_id,
                        if self.settings.presence_pipe.is_empty() {
                            "discord-ipc-0..9"
                        } else {
                            self.settings.presence_pipe.as_str()
                        }
                    )
                }
            }
            Some("off") | Some("disable") => {
                self.settings.presence_client_id.clear();
                self.settings.presence_pipe.clear();
                self.settings.save();
                self.presence = None;
                "Rich Presence disabled.".to_string()
            }
            Some(_) => {
                let id = tokens[0].to_string();
                if id.len() < 5 || !id.chars().all(|c| c.is_ascii_digit()) {
                    return "Error: the Discord/Fluxer application id must be numeric".to_string();
                }
                self.settings.presence_client_id = id.clone();
                self.settings.presence_pipe =
                    tokens.get(1).map(|s| s.to_string()).unwrap_or_default();
                self.settings.save();
                self.start_presence();
                format!("Rich Presence enabled for application {id}.")
            }
        }
    }

    /// Handles OpenSubsonic music playback: `!music play <query>`, pause/resume/next/prev/volume/status.
    fn music_command(&mut self, rest: &str) -> String {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let cmd = tokens
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let usage =
            "Usage: !music play <query> | pause | resume | next | prev | volume <0-100> | status";
        match cmd.as_str() {
            "play" => {
                let query = tokens[1..].join(" ");
                if query.trim().is_empty() {
                    return "Error: usage: !music play <song or artist>".to_string();
                }
                if self.settings.subsonic_url.is_empty()
                    || self.settings.subsonic_pass_enc.is_empty()
                {
                    return "Error: configure OpenSubsonic first with !subsonic <url> <user> <password>".to_string();
                }
                let Some(pass) = secret::unprotect(&self.settings.subsonic_pass_enc) else {
                    return "Error: could not decrypt the OpenSubsonic password.".to_string();
                };
                let client = crate::core::subsonic::SubsonicClient::new(
                    &self.settings.subsonic_url,
                    &self.settings.subsonic_user,
                    &pass,
                );
                let songs = match client.search_songs(&query) {
                    Ok(s) => s,
                    Err(e) => return format!("Error: OpenSubsonic search failed: {e}"),
                };
                if songs.is_empty() {
                    return format!("No songs found for \"{query}\".");
                }
                let tracks: Vec<Track> = songs
                    .iter()
                    .map(|(id, title, artist)| Track {
                        id: id.clone(),
                        title: title.clone(),
                        artist: artist.clone(),
                        url: client.stream_url(id),
                    })
                    .collect();
                if self.music.is_none() {
                    match MusicPlayer::new() {
                        Ok(p) => self.music = Some(p),
                        Err(e) => return format!("Error: {e}"),
                    }
                }
                let first = tracks[0].clone();
                let Some(player) = self.music.as_mut() else {
                    return "Error: music player unavailable.".to_string();
                };
                player.queue = tracks;
                match player.play_index(0) {
                    Ok(()) => format!(
                        "Playing: {} — {} ({} result(s) queued)",
                        first.title,
                        first.artist,
                        player.queue.len()
                    ),
                    Err(e) => format!("Error: {e}"),
                }
            }
            "next" => match self.music.as_mut() {
                Some(p) => match p.next() {
                    Ok(()) => format!("Playing: {}", p.now_playing()),
                    Err(e) => format!("Error: {e}"),
                },
                None => "Nothing is playing.".to_string(),
            },
            "prev" => match self.music.as_mut() {
                Some(p) => match p.prev() {
                    Ok(()) => format!("Playing: {}", p.now_playing()),
                    Err(e) => format!("Error: {e}"),
                },
                None => "Nothing is playing.".to_string(),
            },
            "pause" => match self.music.as_ref() {
                Some(p) => match p.pause() {
                    Ok(()) => "Music paused.".to_string(),
                    Err(e) => format!("Error: {e}"),
                },
                None => "Nothing is playing.".to_string(),
            },
            "resume" => match self.music.as_ref() {
                Some(p) => match p.resume() {
                    Ok(()) => "Music resumed.".to_string(),
                    Err(e) => format!("Error: {e}"),
                },
                None => "Nothing is playing.".to_string(),
            },
            "volume" => {
                let Some(v) = tokens.get(1).and_then(|t| t.parse::<f64>().ok()) else {
                    return "Error: usage: !music volume <0-100>".to_string();
                };
                if self.music.is_none() {
                    if let Ok(p) = MusicPlayer::new() {
                        self.music = Some(p);
                    }
                }
                match self.music.as_mut() {
                    Some(p) => {
                        p.set_volume(v);
                        format!("Music volume: {:.0}%", v.clamp(0.0, 100.0))
                    }
                    None => "Error: music player unavailable.".to_string(),
                }
            }
            "status" | "" => match self.music.as_ref() {
                Some(p) => p.now_playing(),
                None => "Nothing playing. Use !music play <query>.".to_string(),
            },
            _ => usage.to_string(),
        }
    }

    /// Handles `!subsonic` connection settings.
    fn subsonic_command(&mut self, rest: &str) -> String {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.is_empty() {
            if self.settings.subsonic_url.is_empty() {
                return "OpenSubsonic: not configured. Use !subsonic <url> <user> <password>"
                    .to_string();
            }
            return format!(
                "OpenSubsonic: {} as {} (password saved: {})",
                self.settings.subsonic_url,
                self.settings.subsonic_user,
                if self.settings.subsonic_pass_enc.is_empty() {
                    "no"
                } else {
                    "yes"
                }
            );
        }
        if tokens.len() < 3 {
            return "Error: usage: !subsonic <url> <user> <password>".to_string();
        }
        let url = tokens[0].trim().trim_end_matches('/').to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return "Error: the OpenSubsonic URL must start with http:// or https://".to_string();
        }
        let user = tokens[1].to_string();
        let pass = tokens[2..].join(" ");
        let Some(enc) = secret::protect(pass.trim()) else {
            return "Error: could not store the OpenSubsonic password.".to_string();
        };
        self.settings.subsonic_url = url.clone();
        self.settings.subsonic_user = user.clone();
        self.settings.subsonic_pass_enc = enc;
        self.settings.save();
        let _ = crate::core::subsonic::SubsonicClient::new(&url, &user, "");
        format!("OpenSubsonic saved: {url} as {user}. Password encrypted for this Windows user.")
    }

    fn scene_command(&mut self, rest: &str) -> String {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let Some(&cmd) = tokens.first() else {
            return "Error: usage: !scene <name> | add <name> | remove <name> | source …"
                .to_string();
        };
        match cmd.to_ascii_lowercase().as_str() {
            "add" => {
                let Some(name) = tokens.get(1) else {
                    return "Error: usage: !scene add <name> [width height]".to_string();
                };
                if self.scenes.get(name).is_some() {
                    return format!("Error: scene already exists: {name}");
                }
                let mut scene = Scene::new(name);
                if let (Some(w), Some(h)) = (tokens.get(2), tokens.get(3)) {
                    if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                        scene.width = w & !1;
                        scene.height = h & !1;
                    } else {
                        return "Error: width and height must be numbers".to_string();
                    }
                }
                let name = scene.name.clone();
                self.scenes.upsert(scene);
                let _ = self.scenes.save(&scenes_file());
                format!("Added scene {name}.")
            }
            "remove" | "rm" => {
                let Some(name) = tokens.get(1) else {
                    return "Error: usage: !scene remove <name>".to_string();
                };
                if self.scenes.remove(name) {
                    let _ = self.scenes.save(&scenes_file());
                    format!("Removed scene {name}.")
                } else {
                    format!("Error: scene not found: {name}")
                }
            }
            "layer" => {
                let usage = "Error: !scene layer <scene> <index> <opacity V|move X Y|resize W H|hide|show|z N|remove>";
                if tokens.len() < 4 {
                    return usage.to_string();
                }
                let target = tokens[1].to_string();
                let Ok(idx) = tokens[2].parse::<usize>() else {
                    return "Error: layer index must be a number (1-based)".to_string();
                };
                let op = tokens[3].to_ascii_lowercase();
                let Some(scene) = self.scenes.get_mut(&target) else {
                    return format!("Error: scene not found: {target}");
                };
                if idx == 0 || idx > scene.sources.len() {
                    return format!("Error: index must be between 1 and {}", scene.sources.len());
                }
                let i = idx - 1;
                let num_f = |k: usize| tokens.get(k).and_then(|v| v.parse::<f32>().ok());
                let result: Option<String> = match op.as_str() {
                    "opacity" => num_f(4).map(|v| {
                        scene.sources[i].opacity = v;
                        format!("Layer {idx} opacity set to {}.", v.clamp(0.0, 1.0))
                    }),
                    "move" => match (num_f(4), num_f(5)) {
                        (Some(x), Some(y)) => {
                            scene.sources[i].x = x;
                            scene.sources[i].y = y;
                            Some(format!("Layer {idx} moved to {x}, {y}."))
                        }
                        _ => None,
                    },
                    "resize" | "size" => match (num_f(4), num_f(5)) {
                        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => {
                            scene.sources[i].width = w;
                            scene.sources[i].height = h;
                            Some(format!("Layer {idx} resized to {w} × {h}."))
                        }
                        _ => None,
                    },
                    "hide" | "off" => {
                        scene.sources[i].visible = false;
                        Some(format!("Layer {idx} hidden."))
                    }
                    "show" | "on" => {
                        scene.sources[i].visible = true;
                        Some(format!("Layer {idx} shown."))
                    }
                    "z" => tokens.get(4).and_then(|v| v.parse::<i32>().ok()).map(|z| {
                        scene.sources[i].z = z;
                        format!("Layer {idx} z-order set to {z}.")
                    }),
                    "remove" | "rm" | "delete" => {
                        scene.sources.remove(i);
                        Some(format!("Layer {idx} removed."))
                    }
                    _ => None,
                };
                match result {
                    Some(msg) => {
                        let _ = self.scenes.save(&scenes_file());
                        self.preview_dirty = true;
                        msg
                    }
                    None => usage.to_string(),
                }
            }
            "source" => {
                if tokens.len() < 8 {
                    return "Error: usage: !scene source <scene> <color|text|image|monitor|area> <x> <y> <w> <h> …".to_string();
                }
                let target = tokens[1].to_string();
                let kind_name = tokens[2].to_ascii_lowercase();
                let num = |i: usize| -> Result<f32, String> {
                    tokens
                        .get(i)
                        .ok_or_else(|| "missing argument".to_string())?
                        .parse::<f32>()
                        .map_err(|_| format!("invalid number: {}", tokens[i]))
                };
                let (x, y, w, h) = match (num(3), num(4), num(5), num(6)) {
                    (Ok(a), Ok(b), Ok(c), Ok(d)) => (a, b, c, d),
                    (Err(e), _, _, _)
                    | (_, Err(e), _, _)
                    | (_, _, Err(e), _)
                    | (_, _, _, Err(e)) => {
                        return format!("Error: {e}");
                    }
                };
                let extra = tokens[7..].join(" ");
                let kind = match kind_name.as_str() {
                    "color" | "colour" => {
                        let hex = tokens[7].trim_start_matches('#');
                        let parsed = u32::from_str_radix(hex, 16)
                            .ok()
                            .filter(|_| hex.len() == 6 || hex.len() == 8);
                        let Some(v) = parsed else {
                            return "Error: color must be RRGGBB or RRGGBBAA".to_string();
                        };
                        let c = if hex.len() == 6 {
                            [(v >> 16) as u8, (v >> 8) as u8, v as u8, 255]
                        } else {
                            [(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8]
                        };
                        SourceKind::Color { color: c }
                    }
                    "text" => {
                        let (size, text) = if tokens.len() >= 9 {
                            match tokens[7].parse::<f32>() {
                                Ok(s) => (s, tokens[8..].join(" ")),
                                Err(_) => (48.0, extra.clone()),
                            }
                        } else {
                            return "Error: usage: !scene source <scene> text <x> <y> <w> <h> <size> <text…>".to_string();
                        };
                        if text.trim().is_empty() {
                            return "Error: text cannot be empty".to_string();
                        }
                        SourceKind::Text {
                            text,
                            size,
                            weight: 600,
                            color: [255, 255, 255, 255],
                            center: true,
                        }
                    }
                    "image" => {
                        let path = extra.trim().trim_matches('"').to_string();
                        if path.is_empty() {
                            return "Error: image needs a file path".to_string();
                        }
                        SourceKind::Image { path }
                    }
                    "monitor" => {
                        let number = tokens[7].parse::<usize>().unwrap_or(1);
                        SourceKind::Monitor { number }
                    }
                    "area" => {
                        if tokens.len() < 11 {
                            return "Error: usage: !scene source <scene> area <x> <y> <w> <h> <left> <top> <width> <height>".to_string();
                        }
                        let p = |i: usize| {
                            tokens[i]
                                .parse::<i64>()
                                .map_err(|_| format!("invalid number: {}", tokens[i]))
                        };
                        match (p(7), p(8), p(9), p(10)) {
                            (Ok(left), Ok(top), Ok(aw), Ok(ah)) if aw > 0 && ah > 0 => {
                                SourceKind::Area {
                                    left: left as i32,
                                    top: top as i32,
                                    width: aw as u32,
                                    height: ah as u32,
                                }
                            }
                            (Err(e), _, _, _)
                            | (_, Err(e), _, _)
                            | (_, _, Err(e), _)
                            | (_, _, _, Err(e)) => {
                                return format!("Error: {e}");
                            }
                            _ => {
                                return "Error: area width and height must be positive".to_string();
                            }
                        }
                    }
                    other => return format!("Error: unknown source type {other}"),
                };
                let Some(scene) = self.scenes.get_mut(&target) else {
                    return format!("Error: scene not found: {target}");
                };
                scene.add_source(SceneSource {
                    name: format!("{} {}", kind_name, scene.sources.len() + 1),
                    visible: true,
                    x,
                    y,
                    width: w,
                    height: h,
                    opacity: 1.0,
                    z: 0,
                    kind,
                });
                let _ = self.scenes.save(&scenes_file());
                format!("Added {kind_name} source to {target}.")
            }
            _ => {
                let name = rest.trim().to_string();
                if self.scenes.set_active(&name) {
                    self.use_scene = true;
                    self.begin_scene_fade();
                    let _ = self.scenes.save(&scenes_file());
                    format!(
                        "Active scene: {}",
                        self.scenes.active.clone().unwrap_or(name)
                    )
                } else {
                    format!("Error: scene not found: {name}")
                }
            }
        }
    }

    fn run_bang(&mut self, input: &str) {
        match presets::parse_bang(input, &self.presets) {
            Err(e) => self.set_notice(e, true),
            Ok(BangCommand::Record(args)) => self.start_bang_record(args),
            Ok(BangCommand::Live(args)) => self.start_stream(args),
            Ok(BangCommand::Save { name, preset, kind }) => {
                let p = preset.unwrap_or_else(|| {
                    let mut a = BangArgs::default();
                    a.fps = Some(self.settings.fps);
                    if kind == "live" {
                        a.bitrate_kbps = Some(self.settings.stream_bitrate);
                        a.service = Some(self.settings.stream_service.clone());
                        if self.settings.stream_width > 0 {
                            a.width = Some(self.settings.stream_width);
                            a.height = Some(self.settings.stream_height);
                        }
                    } else {
                        a.format = Some(self.settings.format.clone());
                        a.quality = Some(self.settings.quality);
                        a.countdown = Some(self.settings.countdown);
                    }
                    a.to_preset(&name, kind == "live")
                });
                presets::upsert_preset(&mut self.presets, p);
                match presets::save_presets(&presets_file(), &self.presets) {
                    Ok(()) => self.set_notice(format!("Saved preset {name}."), false),
                    Err(e) => self.set_notice(format!("Could not save presets: {e}"), true),
                }
            }
            Ok(BangCommand::SetKey(k)) => match secret::protect(k.trim()) {
                Some(enc) => {
                    self.settings.stream_key_enc = enc;
                    self.settings.save();
                    self.set_notice("Stream key saved securely for this Windows user.", false);
                }
                None => self.set_notice("Could not save the stream key.", true),
            },
            Ok(BangCommand::SetUrl(u)) => {
                let service = if u.to_ascii_lowercase().contains("rumble") {
                    "rumble"
                } else {
                    "custom"
                };
                self.settings.stream_url = u.clone();
                self.settings.stream_service = service.to_string();
                self.settings.save();
                self.set_notice("Stream server URL saved.", false);
            }
            Ok(BangCommand::SetService(s)) => {
                self.settings.stream_service = s.clone();
                self.settings.save();
                self.set_notice(
                    format!("Stream service: {}", presets::service_label(&s)),
                    false,
                );
            }
            Ok(BangCommand::SetBitrate(b)) => {
                self.settings.stream_bitrate = b;
                self.settings.save();
                self.set_notice(format!("Stream bitrate set to {b} kbps."), false);
            }
        }
    }

    // ----------------------------------------------------------------- events

    fn handle_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::ShowMain => self.show_main(),
            AppEvent::ToggleRecord => self.toggle_record(),
            AppEvent::TogglePause => self.toggle_pause(),
            AppEvent::GoLive => self.toggle_live(),
            AppEvent::PaletteAction(action) => {
                self.palette_hwnd = None;
                self.on_palette_action(action);
            }
            AppEvent::PaletteDismissed => {
                self.palette_hwnd = None;
            }
            AppEvent::Quit => self.request_quit(),
            AppEvent::SetSource(s) => self.set_source(s),
            AppEvent::RecordArea => self.open_picker(AreaMode::Record),
            AppEvent::ScreenshotCurrent => self.screenshot_current(),
            AppEvent::ScreenshotArea => self.open_picker(AreaMode::Screenshot),
            AppEvent::SetFormat(id) => {
                if self.settings.format != id {
                    self.settings.format = id;
                    self.settings.save();
                    self.invalidate();
                }
            }
            AppEvent::SetQuality(q) => {
                let q = q.min(2);
                if self.settings.quality != q {
                    self.settings.quality = q;
                    self.settings.save();
                    self.invalidate();
                }
            }
            AppEvent::SetFps(rate) => {
                if self.settings.fps != rate && Settings::RATES.contains(&rate) {
                    self.settings.fps = rate;
                    self.settings.save();
                    self.invalidate();
                }
            }
            AppEvent::SetCountdown(secs) => {
                if self.settings.countdown != secs && Settings::COUNTDOWNS.contains(&secs) {
                    self.settings.countdown = secs;
                    self.settings.save();
                    self.invalidate();
                }
            }
            AppEvent::ToggleBool(which) => self.toggle_bool(which),
            AppEvent::OpenFolder => self.open_folder(),
            AppEvent::OpenMicPicker => self.open_mic_picker(),
            AppEvent::CheckUpdates => self.spawn_update_check(),
            AppEvent::InstallUpdate => self.install_update(),
            AppEvent::AreaPicked { area, mode } => self.on_area_picked(area, mode),
            AppEvent::AreaCancelled => {
                self.picker_open = false;
            }
            AppEvent::RecorderStarted(res) => self.on_recorder_started(res),
            AppEvent::RecorderDone => self.on_recorder_done(),
            AppEvent::ExportDone {
                output,
                master,
                result,
                message,
                warning,
            } => self.on_export_done(output, master, result, message, warning),
            AppEvent::ScreenshotDone(res) => self.on_screenshot_done(res),
            AppEvent::UpdateChecked(update, problem) => {
                self.checking_update = false;
                self.last_update_progress = 0;
                if let Some(u) = update {
                    let ver = u.version;
                    self.update = Some(u);
                    if !self.quit_requested {
                        self.set_notice(format!("Version {ver} is ready to install."), false);
                    }
                } else if let Some(p) = problem {
                    if !self.quit_requested {
                        self.set_notice(p, false);
                    }
                } else if self.notice.is_none() {
                    self.set_notice("Taketwo is up to date.", false);
                }
                self.invalidate();
            }
            AppEvent::UpdateInstalled(res) => {
                self.installing = None;
                match res {
                    Ok(()) => {
                        self.quitting = true;
                        unsafe { PostQuitMessage(0) };
                    }
                    Err((_, msg)) => {
                        self.tray.say("Update failed", &msg);
                        self.set_notice(format!("Update failed: {msg}"), true);
                    }
                }
            }
            AppEvent::UpdateCleanDone => {}
            AppEvent::ReplayDone(res) => match res {
                Ok(path) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.add_recent(path);
                    self.set_notice(format!("Saved replay clip: {name}"), false);
                }
                Err(e) => self.set_notice(format!("Replay failed: {e}"), true),
            },
            AppEvent::Control { line, reply } => {
                let out = self.handle_control(&line);
                let _ = reply.send(out);
                self.invalidate();
            }
        }
    }

    fn state_name(&self) -> &'static str {
        if self.countdown.is_some() {
            return "countdown";
        }
        match self.phase {
            RecPhase::Idle => {
                if self.export.is_some() {
                    "exporting"
                } else {
                    "idle"
                }
            }
            RecPhase::Starting => "starting",
            RecPhase::Recording => {
                if self.rec_live {
                    "live"
                } else {
                    "recording"
                }
            }
            RecPhase::Stopping => "stopping",
        }
    }

    fn status_json(&self) -> String {
        let (source, detail) = self.source_summary();
        let elapsed = self
            .rec
            .as_ref()
            .map(|r| (r.elapsed().as_secs_f64() * 1000.0).round() / 1000.0)
            .unwrap_or(0.0);
        let preset_names: Vec<&str> = self.presets.iter().map(|p| p.name.as_str()).collect();
        serde_json::json!({
            "version": Updater::CURRENT.to_string(),
            "state": self.state_name(),
            "paused": self.paused,
            "elapsed": elapsed,
            "limit_secs": self.rec_limit,
            "live": self.rec_live,
            "source": source,
            "detail": detail,
            "format": self.settings.format,
            "fps": self.settings.fps,
            "quality": self.settings.quality,
            "countdown": self.settings.countdown,
            "stream_service": self.settings.stream_service,
            "stream_bitrate": self.settings.stream_bitrate,
            "stream_key_set": !self.settings.stream_key_enc.is_empty(),
            "export_progress": self.export.as_ref().map(|j| j.progress.load(Ordering::Relaxed)),
            "presets": preset_names,
            "notice": self.notice.as_ref().map(|n| n.text.clone()),
        })
        .to_string()
    }

    fn control_outcome(&self, ok: String) -> String {
        if let Some(n) = &self.notice {
            if n.error {
                return format!("Error: {}", n.text);
            }
        }
        ok
    }

    /// Handles a line from the command-line control pipe and returns the reply text.
    fn handle_control(&mut self, line: &str) -> String {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return "Error: empty command".to_string();
        }
        if trimmed.starts_with('!') {
            let low = trimmed.to_ascii_lowercase();
            if low == "!devices" || low == "!webcams" {
                let devices = super::capture_devices::list();
                return if devices.is_empty() {
                    "No video capture devices found.".to_string()
                } else {
                    devices
                        .iter()
                        .enumerate()
                        .map(|(i, (_, name))| format!("{}: {}", i + 1, name))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
            }
            if low == "!presence" || low.starts_with("!presence ") {
                return self.presence_command(trimmed[9..].trim());
            }
            if low == "!replay" || low.starts_with("!replay ") {
                return self.replay_command(trimmed[7..].trim());
            }
            if low == "!clip" || low.starts_with("!clip ") {
                return self.clip_command(trimmed[5..].trim());
            }
            if low == "!profiles" || low == "!profile" {
                return self.profile_command("");
            }
            if low.starts_with("!profile ") {
                return self.profile_command(trimmed[9..].trim());
            }
            if low == "!music" || low.starts_with("!music ") {
                return self.music_command(trimmed[6..].trim());
            }
            if low == "!subsonic" || low.starts_with("!subsonic ") {
                return self.subsonic_command(trimmed[9..].trim());
            }
            if low == "!scenes" || low == "!scene" {
                return if self.scenes.scenes.is_empty() {
                    "No scenes.".to_string()
                } else {
                    self.scenes
                        .scenes
                        .iter()
                        .map(|s| {
                            format!(
                                "{}: {}{}",
                                s.name,
                                s.sources.len(),
                                if self.scenes.active.as_deref() == Some(s.name.as_str()) {
                                    " (active)"
                                } else {
                                    ""
                                }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
            }
            if low.starts_with("!scene ") {
                return self.scene_command(trimmed[7..].trim());
            }
            let preview = match presets::describe_bang(trimmed, &self.presets) {
                Ok(p) => p,
                Err(e) => return format!("Error: {e}"),
            };
            self.notice = None;
            self.run_bang(trimmed);
            if let Some(n) = &self.notice {
                if n.error {
                    return format!("Error: {}", n.text);
                }
                return n.text.clone();
            }
            return preview;
        }
        let mut parts = trimmed.split_whitespace();
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.collect::<Vec<_>>().join(" ");
        match cmd.as_str() {
            "ocr" => {
                let path = rest.trim().trim_matches('"');
                let path = if path.is_empty() {
                    match self.last_screenshot.clone().or_else(|| {
                        self.recent
                            .iter()
                            .map(|r| r.path.clone())
                            .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
                    }) {
                        Some(p) => p.to_string_lossy().into_owned(),
                        None => return "Error: usage: ocr <image path> (no screenshot taken yet)".to_string(),
                    }
                } else {
                    path.to_string()
                };
                if path.eq_ignore_ascii_case("screen") || path.eq_ignore_ascii_case("current") {
                    return self.ocr_current_screen();
                }
                match super::ocr::recognize_file(std::path::Path::new(&path)) {
                    Ok(text) if text.trim().is_empty() => "(no text found)".to_string(),
                    Ok(text) => text,
                    Err(e) => format!("Error: {e}"),
                }
            }
            "status" => self.status_json(),
            "help" => "Commands: status, start, stop, pause, resume, toggle, record ..., live ..., screenshot [area], area, bang \"...\", presets, open, quit".to_string(),
            "start" => {
                if self.phase != RecPhase::Idle || self.countdown.is_some() || self.picker_open
                {
                    return format!("Error: busy ({})", self.state_name());
                }
                self.notice = None;
                self.begin_record();
                self.control_outcome("Recording started.".to_string())
            }
            "stop" => match self.phase {
                RecPhase::Starting | RecPhase::Recording => {
                    let live = self.rec_live;
                    self.stop_recording();
                    if live {
                        "Stopping stream.".to_string()
                    } else {
                        "Stopping recording.".to_string()
                    }
                }
                RecPhase::Stopping => "Error: already stopping.".to_string(),
                RecPhase::Idle => "Error: not recording.".to_string(),
            },
            "toggle" => {
                self.toggle_record();
                format!("State: {}", self.state_name())
            }
            "pause" => {
                if self.phase == RecPhase::Recording && !self.paused {
                    self.toggle_pause();
                    "Paused.".to_string()
                } else if self.paused {
                    "Already paused.".to_string()
                } else {
                    "Error: not recording.".to_string()
                }
            }
            "resume" => {
                if self.phase == RecPhase::Recording && self.paused {
                    self.toggle_pause();
                    "Resumed.".to_string()
                } else if self.phase == RecPhase::Recording {
                    "Not paused.".to_string()
                } else {
                    "Error: not recording.".to_string()
                }
            }
            "screenshot" => {
                if rest.starts_with("area") {
                    self.open_picker(AreaMode::Screenshot);
                    "Opening the area screenshot picker.".to_string()
                } else {
                    self.notice = None;
                    self.screenshot_current();
                    self.control_outcome("Screenshot requested.".to_string())
                }
            }
            "area" | "record-area" => {
                self.open_picker(AreaMode::Record);
                "Opening the area picker.".to_string()
            }
            "open" | "show" => {
                self.show_main();
                "Opened.".to_string()
            }
            "quit" | "exit" => {
                self.request_quit();
                "Quitting.".to_string()
            }
            "presets" => {
                if self.presets.is_empty() {
                    "No presets.".to_string()
                } else {
                    self.presets
                        .iter()
                        .map(|p| {
                            let d = presets::describe_bang(&p.name, &self.presets)
                                .unwrap_or_else(|_| p.name.clone());
                            format!("{} - {}", p.name, d)
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            _ => format!("Error: unknown command '{cmd}'. Try 'help'."),
        }
    }

    fn toggle_bool(&mut self, which: BoolSetting) {
        match which {
            BoolSetting::Cursor => self.settings.cursor = !self.settings.cursor,
            BoolSetting::SystemSound => self.settings.system_sound = !self.settings.system_sound,
            BoolSetting::Microphone => self.settings.microphone = !self.settings.microphone,
            BoolSetting::CopyWhenDone => {
                self.settings.copy_when_done = !self.settings.copy_when_done
            }
            BoolSetting::LivePreview => {
                self.settings.live_preview = !self.settings.live_preview;
                if self.settings.live_preview {
                    self.preview_dirty = true;
                }
            }
            BoolSetting::MicDsp => self.settings.mic_dsp = !self.settings.mic_dsp,
        }
        if which == BoolSetting::Microphone {
            self.mic_cache = AudioInput::microphones();
        }
        self.settings.save();
        self.invalidate();
    }

    fn open_folder(&mut self) {
        let folder = PathBuf::from(&self.settings.folder);
        let _ = fs::create_dir_all(&folder);
        open_shell(&folder);
    }

    fn open_mic_picker(&mut self) {
        self.mic_cache = AudioInput::microphones();
        let mut entries = vec![
            PopupEntry::new("Default microphone").checked(self.settings.microphone_id.is_none()),
        ];
        for (id, name) in &self.mic_cache {
            entries.push(
                PopupEntry::new(name.clone())
                    .checked(self.settings.microphone_id.as_deref() == Some(id.as_str())),
            );
        }
        if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
            self.settings.microphone_id = if i == 0 {
                None
            } else {
                Some(self.mic_cache[i - 1].0.clone())
            };
            if !self.settings.microphone {
                self.settings.microphone = true;
            }
            self.settings.save();
            self.invalidate();
        }
    }

    fn show_main(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.preview_dirty = true;
        self.invalidate();
    }

    fn on_close(&mut self) {
        if !self.quitting {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn request_quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quit_requested = true;
        if self.countdown.is_some() {
            self.cancel_countdown();
        }
        if matches!(self.phase, RecPhase::Starting | RecPhase::Recording) {
            self.stop_recording();
        }
        if let Some(job) = &self.export {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.maybe_finish_quit();
    }

    fn maybe_finish_quit(&mut self) {
        if self.quit_requested
            && self.quitting == false
            && self.rec.is_none()
            && self.export.is_none()
            && self.pending.is_empty()
            && self.installing.is_none()
            && self.countdown.is_none()
        {
            self.quitting = true;
            unsafe { PostQuitMessage(0) };
        }
    }

    fn on_hotkey(&mut self, id: i32) {
        match id {
            HOTKEY_RECORD => self.toggle_record(),
            HOTKEY_PAUSE => self.toggle_pause(),
            HOTKEY_AREA => self.open_picker(AreaMode::Record),
            HOTKEY_SHOT => self.open_picker(AreaMode::Screenshot),
            HOTKEY_PALETTE => self.open_palette(),
            _ => {}
        }
    }

    fn on_tray(&mut self, lparam: LPARAM) {
        match self.tray.handle_event(lparam) {
            Some(TrayClick::Left) => self.show_main(),
            Some(TrayClick::Right) => self.show_tray_menu(),
            None => {}
        }
    }

    fn on_click(&mut self, x_px: i32, y_px: i32) {
        let x = x_px as f32 / self.scale;
        let y = y_px as f32 / self.scale;
        let act = self
            .hits
            .iter()
            .rev()
            .find(|h| h.has(x, y))
            .map(|h| h.act.clone());
        if let Some(act) = act {
            self.handle_action(act);
        }
    }

    fn handle_action(&mut self, act: Act) {
        match act {
            Act::Settings(tab) => {
                if tab.is_none() || !self.is_busy() {
                    self.settings_tab = tab;
                    self.hits.clear();
                    self.invalidate();
                }
            }
            Act::Preference(action) => self.on_palette_action(action),
            Act::Prompt(prefix) => self.open_prompt(prefix),
            Act::MicrophoneDevice => self.open_mic_picker(),
            Act::CountdownMenu => {
                let entries: Vec<_> = Settings::COUNTDOWNS
                    .iter()
                    .map(|&secs| {
                        PopupEntry::new(settings_page::countdown_label(secs))
                            .checked(self.settings.countdown == secs)
                    })
                    .collect();
                if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
                    self.handle_event(AppEvent::SetCountdown(Settings::COUNTDOWNS[i]));
                }
            }
            Act::PickArea => self.open_picker(AreaMode::Record),
            Act::PickScene => {
                if self.scenes.scenes.len() == 1 {
                    if let Some(s) = self.scenes.scenes.first() {
                        let name = s.name.clone();
                        self.scenes.set_active(&name);
                        self.use_scene = true;
                        self.preview_dirty = true;
                        let _ = self.scenes.save(&scenes_file());
                        self.invalidate();
                    }
                } else if self.scenes.scenes.len() > 1 {
                    let entries: Vec<PopupEntry> = self
                        .scenes
                        .scenes
                        .iter()
                        .map(|s| {
                            PopupEntry::new(s.name.clone())
                                .checked(self.scenes.active.as_deref() == Some(s.name.as_str()))
                        })
                        .collect();
                    if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
                        if let Some(scene) = self.scenes.scenes.get(i) {
                            let name = scene.name.clone();
                            self.scenes.set_active(&name);
                            self.use_scene = true;
                            self.preview_dirty = true;
                            let _ = self.scenes.save(&scenes_file());
                            self.set_notice(format!("Active scene: {name}"), false);
                        }
                    }
                } else {
                    self.set_notice("No scenes found. Add one with !scene add <name>", true);
                }
            }
            Act::SetSource(s) => self.set_source(s),
            Act::PopupMonitors => {
                self.refresh_monitors();
                let entries: Vec<PopupEntry> = self
                    .monitors
                    .iter()
                    .map(|m| {
                        let checked = matches!(&self.source, Source::Monitor { handle, .. } if *handle == m.handle);
                        PopupEntry::new(format!(
                            "Monitor {} ({} × {})",
                            m.number,
                            m.bounds.width(),
                            m.bounds.height()
                        ))
                        .checked(checked)
                    })
                    .collect();
                if entries.is_empty() {
                    self.set_notice("No monitors were found.", true);
                    return;
                }
                if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
                    if let Some(m) = self.monitors.get(i) {
                        let (handle, number) = (m.handle, m.number);
                        self.set_source(Source::Monitor { handle, number });
                    }
                }
            }
            Act::PopupWindows => {
                let wins = Targets::windows();
                if wins.is_empty() {
                    self.set_notice("No open windows were found.", true);
                    return;
                }
                let shown: Vec<_> = wins.into_iter().take(40).collect();
                let entries: Vec<PopupEntry> = shown
                    .iter()
                    .map(|w| {
                        let title = clean_label(&w.title, 52);
                        let label = if w.app.is_empty() {
                            title
                        } else {
                            format!("{} - {}", title, w.app)
                        };
                        let checked = matches!(&self.source, Source::Window { handle, .. } if *handle == w.handle);
                        PopupEntry::new(label).checked(checked)
                    })
                    .collect();
                if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
                    if let Some(w) = shown.get(i) {
                        self.set_source(Source::Window {
                            handle: w.handle,
                            title: w.title.clone(),
                            app: w.app.clone(),
                        });
                    }
                }
            }
            Act::ToggleRecord => self.toggle_record(),
            Act::GoLive => self.toggle_live(),
            Act::ScreenshotCurrent => self.screenshot_current(),
            Act::ToggleBool(b) => self.toggle_bool(b),
            Act::PopupFormat => {
                let entries: Vec<PopupEntry> = Format::ALL
                    .iter()
                    .map(|f| {
                        PopupEntry::new(format!("{} - {}", f.name, f.hint))
                            .checked(self.settings.format == f.id)
                    })
                    .collect();
                if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
                    if let Some(f) = Format::ALL.get(i) {
                        self.handle_event(AppEvent::SetFormat(f.id.to_string()));
                    }
                }
            }
            Act::PopupQuality => {
                let entries: Vec<PopupEntry> = ["Small", "Balanced", "High"]
                    .iter()
                    .enumerate()
                    .map(|(i, name)| PopupEntry::new(*name).checked(self.settings.quality == i))
                    .collect();
                if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
                    self.handle_event(AppEvent::SetQuality(i));
                }
            }
            Act::PopupFps => {
                let entries: Vec<PopupEntry> = Settings::RATES
                    .iter()
                    .map(|&r| PopupEntry::new(format!("{r} fps")).checked(self.settings.fps == r))
                    .collect();
                if let Some(i) = ui::popup_at_cursor(self.hwnd, &entries) {
                    if let Some(&r) = Settings::RATES.get(i) {
                        self.handle_event(AppEvent::SetFps(r));
                    }
                }
            }
            Act::ChangeFolder => {
                let initial = PathBuf::from(&self.settings.folder);
                if let Some(folder) = pick_folder(
                    self.hwnd,
                    "Choose where Taketwo saves recordings",
                    Some(initial.as_path()),
                ) {
                    self.settings.folder = folder.to_string_lossy().into_owned();
                    self.settings.save();
                    self.recent = scan_recents(Path::new(&self.settings.folder));
                    let shown = self.settings.folder.clone();
                    self.set_notice(format!("Recordings will be saved in {shown}"), false);
                }
            }
            Act::UpdateClick => {
                if self.installing.is_some() || self.checking_update {
                    return;
                }
                if self.update.is_some() {
                    self.install_update();
                } else {
                    self.spawn_check_updates_now();
                }
            }
        }
    }

    fn spawn_check_updates_now(&mut self) {
        if self.checking_update || self.installing.is_some() {
            return;
        }
        self.checking_update = true;
        self.notice = None;
        self.invalidate();
        let tx = self.tx.clone();
        let _ = thread::Builder::new()
            .name("taketwo-update-check".to_string())
            .spawn(move || {
                let (update, problem) = Updater::check();
                let _ = tx.send(AppEvent::UpdateChecked(update, problem));
            });
    }

    // ----------------------------------------------------------------- timer

    fn on_timer(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            self.handle_event(ev);
        }
        if self.countdown.is_some() {
            self.tick_countdown();
        }
        let mut need_main = false;
        if self.phase == RecPhase::Recording {
            let mut auto_stop = false;
            if let Some(rec) = &self.rec {
                let peak = rec.take_peak();
                self.peak = peak.max(self.peak * 0.86);
                let elapsed = rec.elapsed();
                let secs = elapsed.as_secs();
                if secs != self.last_sec {
                    self.last_sec = secs;
                    need_main = true;
                }
                if let Some(limit) = self.rec_limit {
                    if elapsed >= Duration::from_secs(limit as u64) {
                        auto_stop = true;
                    }
                }
            }
            if auto_stop {
                self.stop_recording();
            }
            self.update_bar();
        } else if self.phase == RecPhase::Stopping {
            self.update_bar();
        }
        if let Some(music) = self.music.as_mut() {
            if music.take_ended() {
                music.advance_after_end();
                need_main = true;
            }
        }
        if self.music.is_some() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if now != self.music_tick {
                self.music_tick = now;
                need_main = true;
            }
        }
        if let Some(job) = &self.export {
            let p = job.progress.load(Ordering::Relaxed);
            if p != self.last_export_progress {
                self.last_export_progress = p;
                need_main = true;
            }
        }
        if let Some(p) = &self.installing {
            let v = p.load(Ordering::Relaxed);
            if v != self.last_update_progress {
                self.last_update_progress = v;
                need_main = true;
            }
        }
        if let Some(n) = &self.notice {
            if n.at.elapsed() > Duration::from_secs(8) {
                self.notice = None;
                need_main = true;
            }
        }
        self.update_presence();
        let previewing = self.phase == RecPhase::Idle
            && self.countdown.is_none()
            && !self.picker_open
            && self.palette_hwnd.is_none()
            && self.settings_tab.is_none()
            && self.settings.live_preview;
        if self.preview_fade.is_some() {
            need_main = true;
        }
        if previewing
            && (self.preview_dirty
                || self.preview_fade.is_some()
                || self.preview_at.elapsed() >= Duration::from_millis(750))
            && unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() }
        {
            if self.update_preview() {
                need_main = true;
            }
        }
        if need_main && !self.quitting {
            self.invalidate();
        }
        self.maybe_finish_quit();
    }

    /// Grabs a small thumbnail of the current source for the idle live preview.
    /// Returns true when a new thumbnail was produced.
    fn update_preview(&mut self) -> bool {
        self.preview_at = Instant::now();
        self.preview_dirty = false;
        let scale = self.scale;
        let w = (PREVIEW_W * scale).round().max(16.0) as i32;
        let h = (PREVIEW_H * scale).round().max(16.0) as i32;
        let to_pix = |bgra: &[u8]| -> Option<Pixmap> {
            let mut pix = Pixmap::new(w as u32, h as u32)?;
            let data = pix.data_mut();
            let n = (w as usize * h as usize * 4)
                .min(data.len())
                .min(bgra.len());
            for (src, dst) in bgra[..n].chunks_exact(4).zip(data[..n].chunks_exact_mut(4)) {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
            Some(pix)
        };
        if self.use_scene {
            if let Some(mut scene) = self.scenes.active_scene().cloned() {
                if scene.width == 0 || scene.height == 0 {
                    let r = Targets::union(&self.monitors);
                    scene.width = (r.width().max(2) & !1) as u32;
                    scene.height = (r.height().max(2) & !1) as u32;
                }
                if let Some(mut bgra) =
                    super::scene_render::render_scene(&scene, w as usize, h as usize)
                {
                    let new_raw = bgra.clone();
                    if let Some(start) = self.preview_fade {
                        let t = start.elapsed().as_secs_f32()
                            / (self.preview_fade_ms as f32 / 1000.0).max(0.01);
                        if t >= 1.0 {
                            self.preview_fade = None;
                            self.preview_old = None;
                        } else if let Some(old) = &self.preview_old {
                            if old.len() == bgra.len() {
                                bgra = crate::core::compose::crossfade(old, &bgra, t);
                            }
                        }
                    }
                    self.preview_raw = Some(new_raw);
                    if let Some(pix) = to_pix(&bgra) {
                        self.preview = Some(pix);
                        return true;
                    }
                }
            }
            return false;
        }
        let bgra = match &self.source {
            Source::Area(area) => Targets::thumbnail_rect(*area, w, h),
            Source::AllScreens => Targets::thumbnail_rect(Targets::union(&self.monitors), w, h),
            Source::Monitor { handle, .. } => self
                .monitors
                .iter()
                .find(|m| m.handle == *handle)
                .and_then(|m| Targets::thumbnail_rect(m.bounds, w, h)),
            Source::Window { handle, .. } => Targets::thumbnail_window(*handle, w, h),
        };
        let Some(bgra) = bgra else {
            return false;
        };
        self.preview_raw = Some(bgra.clone());
        let Some(mut pix) = Pixmap::new(w as u32, h as u32) else {
            return false;
        };
        let data = pix.data_mut();
        let n = (w as usize * h as usize * 4)
            .min(data.len())
            .min(bgra.len());
        for (src, dst) in bgra[..n].chunks_exact(4).zip(data[..n].chunks_exact_mut(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        self.preview = Some(pix);
        true
    }

    fn on_paint(&mut self) {
        let mut rc = RECT::default();
        unsafe {
            if GetClientRect(self.hwnd, &mut rc).is_err() || rc.right <= 0 || rc.bottom <= 0 {
                // A minimized window still gets WM_PAINT; validate it or Windows keeps re-posting it
                // and starves timers and other low-priority messages.
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let _ = windows::Win32::Graphics::Gdi::BeginPaint(self.hwnd, &mut ps);
                let _ = windows::Win32::Graphics::Gdi::EndPaint(self.hwnd, &ps);
                return;
            }
        }
        if let Some((pix, hits)) = self.render_main() {
            self.hits = hits;
            present_window(self.hwnd, &pix, &mut self.cache);
        } else {
            unsafe {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let _ = windows::Win32::Graphics::Gdi::BeginPaint(self.hwnd, &mut ps);
                let _ = windows::Win32::Graphics::Gdi::EndPaint(self.hwnd, &ps);
            }
        }
    }

    // ----------------------------------------------------------------- main window painting

    fn render_main(&self) -> Option<(Pixmap, Vec<Hit>)> {
        let scale = self.scale;
        let pw = (MAIN_W * scale).round() as u32;
        let ph = (MAIN_H * scale).round() as u32;
        let mut pix = Pixmap::new(pw, ph)?;
        let mut d = Draw {
            ui: Ui::new(&mut pix, scale),
            hits: Vec::new(),
        };
        d.ui.clear(BG);
        if let Some(tab) = self.settings_tab {
            tab.draw(&mut d, &self.settings, &self.mic_cache, self.notice.as_ref());
            let hits = std::mem::take(&mut d.hits);
            drop(d);
            return Some((pix, hits));
        }

        let exporting_pct = self
            .export
            .as_ref()
            .map(|j| j.progress.load(Ordering::Relaxed));
        let source_locked = self.is_busy();
        let settings_locked = self.phase != RecPhase::Idle;

        // ---------- Source tabs (Full screen / Monitor / Window / Area)
        let tab_y = 22.0;
        let mut tabs: Vec<(&str, Act, bool)> = vec![
            (
                "Full screen",
                Act::SetSource(Source::AllScreens),
                !self.use_scene && matches!(self.source, Source::AllScreens),
            ),
            (
                "Monitor",
                if self.monitors.len() == 1 {
                    Act::SetSource(Source::Monitor {
                        handle: self.monitors[0].handle,
                        number: self.monitors[0].number,
                    })
                } else {
                    Act::PopupMonitors
                },
                !self.use_scene && matches!(self.source, Source::Monitor { .. }),
            ),
            (
                "Window",
                Act::PopupWindows,
                !self.use_scene && matches!(self.source, Source::Window { .. }),
            ),
            (
                "Area",
                Act::PickArea,
                !self.use_scene && matches!(self.source, Source::Area(_)),
            ),
        ];
        if self.scenes.active_scene().is_some() {
            tabs.push(("Scene", Act::PickScene, self.use_scene));
        }
        let tab_gap = if tabs.len() > 4 { 6.0 } else { 8.0 };
        let tab_w = (452.0 - tab_gap * (tabs.len() - 1) as f32) / tabs.len() as f32;
        for (i, (label, act, active)) in tabs.iter().enumerate() {
            let x = 24.0 + i as f32 * (tab_w + tab_gap);
            let (fill, text) = if *active {
                (SELECT, (255, 255, 255, 255))
            } else if source_locked {
                ((255, 255, 255, 6), DIM)
            } else {
                ((255, 255, 255, 12), (226, 230, 245, 255))
            };
            d.ui.rect(x, tab_y, tab_w, 34.0, 10.0, fill);
            if !*active {
                d.ui.frame(x, tab_y, tab_w, 34.0, 10.0, (255, 255, 255, 18), 1.0);
            }
            d.ui.text(
                label,
                x + tab_w / 2.0,
                tab_y + 17.0,
                12.5,
                Weight::Bold,
                text,
                Align::Center,
            );
            d.add_hit(x, tab_y, tab_w, 34.0, act.clone(), !source_locked);
        }

        // ---------- Live preview
        let (px, py, pw_l, ph_l) = (24.0, 68.0, 452.0, 190.0);
        d.ui.rect(px, py, pw_l, ph_l, 10.0, (11, 12, 26, 255));
        d.ui.frame(px, py, pw_l, ph_l, 10.0, (86, 104, 230, 190), 1.5);
        let inner_x = px + 4.0;
        let inner_y = py + 4.0;
        let show_preview = self.settings.live_preview && self.preview.is_some();
        if show_preview {
            if let Some(preview) = &self.preview {
                let ix = (inner_x * scale).round() as i32;
                let iy = (inner_y * scale).round() as i32;
                d.ui.pix.draw_pixmap(
                    ix,
                    iy,
                    preview.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
        } else {
            let (line1, line2) = if !self.settings.live_preview {
                (
                    "Live preview is off",
                    "Turn it on with the pill above or Ctrl+Space > Live preview",
                )
            } else {
                (
                    "Capturing preview…",
                    "It refreshes about once a second while idle",
                )
            };
            d.ui.text(
                line1,
                250.0,
                148.0,
                13.0,
                Weight::SemiBold,
                MUTED,
                Align::Center,
            );
            d.ui.text(
                line2,
                250.0,
                170.0,
                10.5,
                Weight::Regular,
                DIM,
                Align::Center,
            );
        }

        // Source badge inside the preview (bottom-left)
        let badge = if self.use_scene {
            self.scenes
                .active
                .clone()
                .unwrap_or_else(|| "Scene".to_string())
        } else {
            match &self.source {
                Source::Area(a) => format!("{} × {}", a.width() & !1, a.height() & !1),
                Source::AllScreens => {
                    if self.monitors.len() > 1 {
                        "All screens".to_string()
                    } else {
                        "Monitor 1".to_string()
                    }
                }
                Source::Monitor { number, .. } => format!("Monitor {number}"),
                Source::Window { title, app, .. } => {
                    if app.trim().is_empty() {
                        clean_label(title, 22)
                    } else {
                        clean_label(app, 22)
                    }
                }
            }
        };
        let badge_w = d.ui.text_width(&badge, 10.5, Weight::Bold) + 18.0;
        let badge_x = inner_x + 10.0;
        let badge_y = inner_y + ph_l - 8.0 - 24.0 - 10.0;
        d.ui.rect(badge_x, badge_y, badge_w, 24.0, 6.0, SELECT);
        d.ui.text(
            &badge,
            badge_x + badge_w / 2.0,
            badge_y + 12.0,
            10.5,
            Weight::Bold,
            (255, 255, 255, 255),
            Align::Center,
        );

        // Live preview toggle pill (top-right of the preview)
        let pill_label = if self.settings.live_preview {
            "Live preview: On"
        } else {
            "Live preview: Off"
        };
        let pill_w = d.ui.text_width(pill_label, 10.0, Weight::SemiBold) + 20.0;
        let pill_x = inner_x + PREVIEW_W - 10.0 - pill_w;
        let pill_y = inner_y + 10.0;
        d.ui.rect(pill_x, pill_y, pill_w, 24.0, 12.0, (12, 14, 28, 220));
        d.ui.frame(pill_x, pill_y, pill_w, 24.0, 12.0, (255, 255, 255, 40), 1.0);
        d.ui.text(
            pill_label,
            pill_x + pill_w / 2.0,
            pill_y + 12.0,
            10.0,
            Weight::SemiBold,
            (226, 230, 245, 255),
            Align::Center,
        );
        d.add_hit(
            pill_x,
            pill_y,
            pill_w,
            24.0,
            Act::ToggleBool(BoolSetting::LivePreview),
            true,
        );

        // Caption under the preview
        let caption = if self.use_scene {
            match self.scenes.active_scene() {
                Some(scene) => {
                    let r = Targets::union(&self.monitors);
                    let (sw, sh) = if scene.width > 0 && scene.height > 0 {
                        (scene.width as i32, scene.height as i32)
                    } else {
                        (r.width(), r.height())
                    };
                    format!(
                        "Scene: {} — {} × {}, {} layer(s)",
                        scene.name,
                        sw,
                        sh,
                        scene.sources.len()
                    )
                }
                None => "Scene".to_string(),
            }
        } else {
            match &self.source {
                Source::Area(a) => {
                    format!("Selected area, {} × {}", a.width() & !1, a.height() & !1)
                }
                Source::AllScreens => {
                    let r = Targets::union(&self.monitors);
                    format!("Everything on screen, {} × {}", r.width(), r.height())
                }
                Source::Monitor { handle, .. } => {
                    match self.monitors.iter().find(|m| m.handle == *handle) {
                        Some(m) => format!(
                            "Monitor {}, {} × {}",
                            m.number,
                            m.bounds.width(),
                            m.bounds.height()
                        ),
                        None => "Monitor is not connected".to_string(),
                    }
                }
                Source::Window { handle, title, .. } => {
                    let fr = Targets::frame(*handle);
                    format!(
                        "{}, {} × {}",
                        clean_label(title, 34),
                        fr.width(),
                        fr.height()
                    )
                }
            }
        };
        let caption_fit = d.ui.fit(&caption, 11.5, Weight::Regular, 452.0);
        d.ui.text(
            &caption_fit,
            250.0,
            274.0,
            11.5,
            Weight::Regular,
            (197, 203, 226, 255),
            Align::Center,
        );

        // ---------- Cursor / PC sound / Microphone
        let t_y = 292.0;
        let toggle_w = 144.0;
        let toggles: [(&str, bool, Act, bool); 3] = [
            (
                "Cursor",
                self.settings.cursor,
                Act::ToggleBool(BoolSetting::Cursor),
                !settings_locked,
            ),
            (
                "PC sound",
                self.settings.system_sound,
                Act::ToggleBool(BoolSetting::SystemSound),
                !settings_locked,
            ),
            (
                "Microphone",
                self.settings.microphone,
                Act::ToggleBool(BoolSetting::Microphone),
                !settings_locked,
            ),
        ];
        for (i, (label, on, act, enabled)) in toggles.into_iter().enumerate() {
            let x = 24.0 + i as f32 * (toggle_w + 10.0);
            let (fill, border, text) = if !enabled {
                ((255, 255, 255, 6), (255, 255, 255, 10), DIM)
            } else if on {
                (
                    (96, 120, 255, 48),
                    (130, 150, 255, 200),
                    (255, 255, 255, 255),
                )
            } else {
                (
                    (255, 255, 255, 14),
                    (255, 255, 255, 40),
                    (226, 230, 245, 255),
                )
            };
            d.ui.rect(x, t_y, toggle_w, 40.0, 10.0, fill);
            d.ui.frame(x, t_y, toggle_w, 40.0, 10.0, border, 1.0);
            d.ui.circle(
                x + 22.0,
                t_y + 20.0,
                4.0,
                if on && enabled {
                    (130, 150, 255, 255)
                } else {
                    DIM
                },
            );
            d.ui.text(
                label,
                x + 36.0,
                t_y + 20.0,
                12.5,
                Weight::SemiBold,
                text,
                Align::Left,
            );
            d.add_hit(x, t_y, toggle_w, 40.0, act, enabled);
        }

        // ---------- Save as / Quality / Frame rate
        let label_y = 360.0;
        let field_y = 374.0;
        d.ui.text(
            "Save as",
            24.0,
            label_y,
            11.0,
            Weight::SemiBold,
            MUTED,
            Align::Left,
        );
        d.ui.text(
            "Quality",
            180.0,
            label_y,
            11.0,
            Weight::SemiBold,
            MUTED,
            Align::Left,
        );
        d.ui.text(
            "Frame rate",
            336.0,
            label_y,
            11.0,
            Weight::SemiBold,
            MUTED,
            Align::Left,
        );
        let fmt = Format::get(&self.settings.format);
        let fmt_label = d.ui.fit(&fmt.name, 12.5, Weight::SemiBold, 104.0);
        d.menu_button(
            24.0,
            field_y,
            144.0,
            36.0,
            &fmt_label,
            BtnStyle::Secondary,
            Act::PopupFormat,
            !settings_locked,
        );
        let quality_name = ["Small", "Balanced", "High"][self.settings.quality.min(2)];
        d.menu_button(
            180.0,
            field_y,
            144.0,
            36.0,
            quality_name,
            BtnStyle::Secondary,
            Act::PopupQuality,
            !settings_locked,
        );
        let fps_label = format!("{} fps", self.settings.fps);
        d.menu_button(
            336.0,
            field_y,
            140.0,
            36.0,
            &fps_label,
            BtnStyle::Secondary,
            Act::PopupFps,
            !settings_locked,
        );

        d.ui.text(
            fmt.hint,
            24.0,
            428.0,
            11.0,
            Weight::Regular,
            MUTED,
            Align::Left,
        );

        // ---------- Copy when finished checkbox
        let cb_y = 454.0;
        let cb_on = self.settings.copy_when_done;
        d.ui.rect(
            24.0,
            cb_y,
            20.0,
            20.0,
            6.0,
            if cb_on { SELECT } else { (255, 255, 255, 12) },
        );
        d.ui.frame(
            24.0,
            cb_y,
            20.0,
            20.0,
            6.0,
            if cb_on { SELECT } else { (255, 255, 255, 70) },
            1.2,
        );
        if cb_on {
            d.ui.line(
                29.0,
                cb_y + 10.5,
                33.0,
                cb_y + 14.5,
                (255, 255, 255, 255),
                2.2,
            );
            d.ui.line(
                33.0,
                cb_y + 14.5,
                39.5,
                cb_y + 6.5,
                (255, 255, 255, 255),
                2.2,
            );
        }
        d.ui.text(
            "Copy the file when finished, ready to paste",
            54.0,
            cb_y + 10.0,
            12.5,
            Weight::Regular,
            (226, 230, 245, 255),
            Align::Left,
        );
        d.add_hit(
            20.0,
            cb_y - 5.0,
            456.0,
            30.0,
            Act::ToggleBool(BoolSetting::CopyWhenDone),
            true,
        );

        // ---------- Big record button
        let (rec_label, rec_enabled) = match self.phase {
            RecPhase::Idle => {
                if self.countdown.is_some() {
                    ("Cancel countdown".to_string(), true)
                } else {
                    ("Start recording".to_string(), !self.picker_open)
                }
            }
            RecPhase::Starting => (
                if self.rec_live {
                    "Going live… (click to cancel)".to_string()
                } else {
                    "Starting… (click to cancel)".to_string()
                },
                true,
            ),
            RecPhase::Recording => (
                if self.rec_live {
                    "Stop streaming".to_string()
                } else {
                    "Stop recording".to_string()
                },
                true,
            ),
            RecPhase::Stopping => ("Saving…".to_string(), false),
        };
        d.btn(
            24.0,
            488.0,
            452.0,
            48.0,
            &rec_label,
            BtnStyle::Primary,
            Act::ToggleRecord,
            rec_enabled,
            16.0,
        );

        // ---------- Go live / Screenshot
        let live_active =
            self.rec_live && matches!(self.phase, RecPhase::Starting | RecPhase::Recording);
        let live_enabled =
            live_active || (self.phase == RecPhase::Idle && self.countdown.is_none());
        d.button(
            24.0,
            546.0,
            222.0,
            34.0,
            if live_active {
                "End live stream"
            } else {
                "Go live"
            },
            if live_active {
                BtnStyle::Active
            } else {
                BtnStyle::Secondary
            },
            Act::GoLive,
            live_enabled,
        );
        d.button(
            254.0,
            546.0,
            222.0,
            34.0,
            "Screenshot",
            BtnStyle::Secondary,
            Act::ScreenshotCurrent,
            self.phase != RecPhase::Stopping && self.countdown.is_none(),
        );

        // ---------- Hints / notice / export progress
        let installing = self.installing.as_ref().map(|p| p.load(Ordering::Relaxed));
        let mut line1: Option<(String, Rgba)> = None;
        if let Some(n) = &self.notice {
            line1 = Some((
                n.text.clone(),
                if n.error {
                    (255, 165, 170, 255)
                } else {
                    (226, 230, 245, 255)
                },
            ));
        } else if let Some(p) = exporting_pct {
            line1 = Some((format!("Exporting {}%…", p / 10), BLUE));
        } else if let Some(p) = installing {
            line1 = Some((format!("Updating… {}%", p / 10), BLUE));
        } else if self.phase == RecPhase::Recording {
            let t = self
                .rec
                .as_ref()
                .map(|r| r.elapsed().as_secs())
                .unwrap_or(0);
            let text = match self.rec_limit {
                Some(limit) => format!(
                    "{} · {} / {}",
                    if self.rec_live { "LIVE" } else { "Recording" },
                    fmt_time(t),
                    fmt_time(limit as u64)
                ),
                None => format!(
                    "{} · {} · click Stop or press Ctrl+Shift+F9 to finish",
                    if self.rec_live { "LIVE" } else { "Recording" },
                    fmt_time(t)
                ),
            };
            line1 = Some((text, if self.paused { YELLOW } else { ACCENT }));
        }
        let l1 = match line1 {
            Some((text, color)) => {
                let fit = d.ui.fit(&text, 11.5, Weight::SemiBold, 452.0);
                d.ui.text(
                    &fit,
                    250.0,
                    600.0,
                    11.5,
                    Weight::SemiBold,
                    color,
                    Align::Center,
                );
            }
            None => {
                d.ui.text(
                    "Ctrl+Shift+F9 starts and stops from anywhere.",
                    250.0,
                    600.0,
                    11.5,
                    Weight::Regular,
                    (170, 177, 205, 255),
                    Align::Center,
                );
            }
        };
        let _ = l1;
        let music_text = self
            .music
            .as_ref()
            .map(|m| format!("Music: {}", m.now_playing()));
        let line2 = music_text.as_deref().unwrap_or(
            "Ctrl+Shift+F8 picks an area · Ctrl+Shift+F7 screenshots an area · Ctrl+Space palette",
        );
        let line2_fit = d.ui.fit(line2, 10.5, Weight::Regular, 452.0);
        d.ui.text(
            &line2_fit,
            250.0,
            617.0,
            10.5,
            Weight::Regular,
            DIM,
            Align::Center,
        );

        // ---------- Folder row
        let folder_y = 646.0;
        let link_w = d.ui.text_width("Change folder", 12.0, Weight::SemiBold);
        let link_x = 476.0 - link_w;
        let folder_fit = d.ui.fit(
            &self.settings.folder,
            11.5,
            Weight::Regular,
            link_x - 24.0 - 14.0,
        );
        d.ui.text(
            &folder_fit,
            24.0,
            folder_y,
            11.5,
            Weight::Regular,
            (170, 177, 205, 255),
            Align::Left,
        );
        d.ui.text(
            "Change folder",
            link_x,
            folder_y,
            12.0,
            Weight::SemiBold,
            (125, 150, 255, 255),
            Align::Left,
        );
        d.add_hit(
            link_x - 6.0,
            folder_y - 12.0,
            link_w + 12.0,
            24.0,
            Act::ChangeFolder,
            true,
        );

        // ---------- Footer
        d.ui.line(24.0, 666.0, 476.0, 666.0, (255, 255, 255, 22), 1.0);
        let footer_y = 686.0;
        d.button(
            195.0,
            672.0,
            110.0,
            28.0,
            "Settings",
            BtnStyle::Active,
            Act::Settings(Some(SettingsTab::Recording)),
            !source_locked,
        );
        d.ui.text(
            &format!("Taketwo {}", Updater::CURRENT),
            24.0,
            footer_y,
            11.5,
            Weight::Regular,
            (170, 177, 205, 255),
            Align::Left,
        );
        let (upd_label, upd_enabled, upd_color) = if let Some(p) = installing {
            (format!("Updating… {}%", p / 10), false, DIM)
        } else if self.checking_update {
            ("Checking…".to_string(), false, DIM)
        } else if let Some(u) = &self.update {
            (
                format!("Update to {}", u.version),
                true,
                (130, 235, 180, 255),
            )
        } else {
            ("Check for updates".to_string(), true, (125, 150, 255, 255))
        };
        let upd_w = d.ui.text_width(&upd_label, 11.5, Weight::SemiBold);
        d.ui.text(
            &upd_label,
            476.0,
            footer_y,
            11.5,
            Weight::SemiBold,
            upd_color,
            Align::Right,
        );
        d.add_hit(
            476.0 - upd_w - 8.0,
            footer_y - 12.0,
            upd_w + 16.0,
            24.0,
            Act::UpdateClick,
            upd_enabled,
        );

        let hits = std::mem::take(&mut d.hits);
        drop(d);
        Some((pix, hits))
    }
}

#[derive(Clone, Copy)]
enum BtnStyle {
    Secondary,
    Primary,
    Active,
}

struct Draw<'a> {
    ui: Ui<'a>,
    hits: Vec<Hit>,
}

#[allow(dead_code)]
impl<'a> Draw<'a> {
    fn add_hit(&mut self, x: f32, y: f32, w: f32, h: f32, act: Act, enabled: bool) {
        if enabled {
            self.hits.push(Hit { x, y, w, h, act });
        }
    }

    fn card(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.ui.rect(x, y, w, h, 18.0, CARD);
        self.ui.frame(x, y, w, h, 18.0, BORDER, 1.0);
    }

    fn label(&mut self, x: f32, cy: f32, text: &str) {
        self.ui
            .text(text, x, cy, 10.0, Weight::SemiBold, MUTED, Align::Left);
    }

    fn button(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        style: BtnStyle,
        act: Act,
        enabled: bool,
    ) {
        self.btn(x, y, w, h, label, style, act, enabled, 12.5);
    }

    #[allow(clippy::too_many_arguments)]
    fn btn(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        style: BtnStyle,
        act: Act,
        enabled: bool,
        size: f32,
    ) {
        let (fill, border, text) = match (style, enabled) {
            (BtnStyle::Primary, true) => (ACCENT, (255, 150, 155, 120), (255, 255, 255, 255)),
            (BtnStyle::Primary, false) => (
                (120, 58, 64, 255),
                (255, 255, 255, 10),
                (210, 190, 194, 255),
            ),
            (BtnStyle::Active, true) => ((96, 120, 255, 62), (130, 150, 255, 200), TEXT),
            (BtnStyle::Active, false) => ((96, 120, 255, 22), (96, 120, 255, 70), DIM),
            (BtnStyle::Secondary, true) => {
                ((42, 45, 58, 255), (255, 255, 255, 28), (232, 235, 242, 255))
            }
            (BtnStyle::Secondary, false) => {
                ((32, 34, 44, 255), (255, 255, 255, 10), (108, 112, 128, 255))
            }
        };
        let radius = (h * 0.28).min(14.0);
        self.ui.rect(x, y, w, h, radius, fill);
        self.ui.frame(x, y, w, h, radius, border, 1.0);
        let fitted = self
            .ui
            .fit(label, size, Weight::SemiBold, (w - 16.0).max(10.0));
        self.ui.text(
            &fitted,
            x + w / 2.0,
            y + h / 2.0,
            size,
            Weight::SemiBold,
            text,
            Align::Center,
        );
        self.add_hit(x, y, w, h, act, enabled);
    }

    #[allow(clippy::too_many_arguments)]
    fn menu_button(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        style: BtnStyle,
        act: Act,
        enabled: bool,
    ) {
        let (fill, border, text, chevron) = match (style, enabled) {
            (BtnStyle::Active, true) => (
                (255, 90, 95, 42),
                (255, 90, 95, 170),
                TEXT,
                (255, 170, 175, 255),
            ),
            (BtnStyle::Active, false) => ((96, 120, 255, 22), (96, 120, 255, 70), DIM, DIM),
            (BtnStyle::Secondary, true) => (
                (42, 45, 58, 255),
                (255, 255, 255, 28),
                (232, 235, 242, 255),
                MUTED,
            ),
            (BtnStyle::Secondary, false) => (
                (32, 34, 44, 255),
                (255, 255, 255, 10),
                (108, 112, 128, 255),
                DIM,
            ),
            _ => (
                ACCENT,
                (255, 150, 155, 120),
                (255, 255, 255, 255),
                (255, 255, 255, 255),
            ),
        };
        let radius = (h * 0.28).min(14.0);
        self.ui.rect(x, y, w, h, radius, fill);
        self.ui.frame(x, y, w, h, radius, border, 1.0);
        let size = 12.5;
        let fitted = self
            .ui
            .fit(label, size, Weight::SemiBold, (w - 40.0).max(10.0));
        self.ui.text(
            &fitted,
            x + 14.0,
            y + h / 2.0,
            size,
            Weight::SemiBold,
            text,
            Align::Left,
        );
        let cx = x + w - 16.0;
        let cy = y + h / 2.0 - 1.0;
        self.ui.line(cx - 4.0, cy - 2.0, cx, cy + 2.0, chevron, 1.7);
        self.ui.line(cx, cy + 2.0, cx + 4.0, cy - 2.0, chevron, 1.7);
        self.add_hit(x, y, w, h, act, enabled);
    }

    #[allow(clippy::too_many_arguments)]
    fn toggle(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        on: bool,
        act: Act,
        enabled: bool,
    ) {
        let style = if on {
            BtnStyle::Active
        } else {
            BtnStyle::Secondary
        };
        self.button(x, y, w, h, label, style, act, enabled);
    }
}

extern "system" fn main_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let app = &mut *ptr;
        if msg == TRAY_CALLBACK_MSG {
            app.on_tray(lparam);
            return LRESULT(0);
        }
        if msg == app.tray.taskbar_created_msg() {
            app.tray.readd();
            return LRESULT(0);
        }
        match msg {
            windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN
                if wparam.0 == 0x1b && app.settings_tab.is_some() =>
            {
                app.handle_action(Act::Settings(None));
                LRESULT(0)
            }
            WM_PAINT => {
                app.on_paint();
                LRESULT(0)
            }
            WM_TIMER => {
                app.on_timer();
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                app.on_click(x, y);
                LRESULT(0)
            }
            WM_CLOSE => {
                app.on_close();
                LRESULT(0)
            }
            WM_HOTKEY => {
                app.on_hotkey(wparam.0 as i32);
                LRESULT(0)
            }
            WM_FLOAT_INPUT => {
                app.on_float_input(wparam.0 as u32, lparam);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.scale = window_scale(hwnd);
                app.cache = None;
                app.invalidate();
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                app.refresh_monitors();
                app.invalidate();
                LRESULT(0)
            }
            WM_SIZE => {
                app.invalidate();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
