//! The icon by the clock and the system-wide shortcuts. They live on their own thread, so an open menu never holds anything up.

use super::{
    Handle,
    input::Shortcut,
    log,
    targets::{self, Target},
    wide,
};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::UnregisterHotKey,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

#[derive(Clone, Debug)]
pub enum Command {
    Open,
    Record(Target),
    /// The shortcut: starts whatever is chosen in the window, or stops.
    RecordOrStop,
    Stop,
    Pause,
    Toggle(Switch),
    SaveReplay,
    Zoom,
    OpenFolder,
    Quit,
}

#[derive(Clone, Copy, Debug)]
pub enum Switch {
    Cursor,
    Sound,
    Microphone,
    Copy,
    Replay,
}

/// What the menu needs to know. The interface keeps it up to date.
#[derive(Default, Clone)]
pub struct State {
    pub recording: bool,
    pub paused: bool,
    pub ready: bool,
    pub cursor: bool,
    pub sound: bool,
    pub microphone: bool,
    pub copy: bool,
    pub replay: bool,
    /// Whether instant replay has something to save.
    pub replaying: bool,
}

struct Shared {
    state: Arc<Mutex<State>>,
    send: fn(Command),
    say: Mutex<(String, String)>,
    keys: Mutex<Vec<(Shortcut, Command)>>,
    icons: [Handle; 2],
    taskbar_created: u32,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

const FROM_ICON: u32 = WM_APP + 77;
const REFRESH: u32 = WM_APP + 78;
const SAY: u32 = WM_APP + 79;
const CLOSE: u32 = WM_APP + 80;
const KEYS: u32 = WM_APP + 81;
const FIRST_KEY: i32 = 0x5301;
const MOST_KEYS: i32 = 8;

pub struct Shell {
    window: Handle,
}

impl Shell {
    pub fn start(state: Arc<Mutex<State>>, send: fn(Command)) -> Self {
        let (tell, ready) = mpsc::channel();
        std::thread::spawn(move || run(state, send, &tell));
        Self { window: ready.recv().unwrap_or_default() }
    }

    /// Sets which shortcuts work everywhere. Returns those that another app already uses.
    pub fn set_keys(&self, keys: Vec<(Shortcut, Command)>) -> Vec<Shortcut> {
        let Some(s) = SHARED.get() else { return Vec::new() };
        let all: Vec<_> = keys.iter().map(|k| k.0).collect();
        *s.keys.lock().unwrap() = keys;
        let mut taken = 0;
        unsafe { SendMessageTimeoutW(self.window.window(), KEYS, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, Some(&mut taken)) };
        all.into_iter().enumerate().filter(|(i, _)| taken >> i & 1 == 1).map(|(_, k)| k).collect()
    }

    fn post(&self, message: u32) {
        let _ = unsafe { PostMessageW(Some(self.window.window()), message, WPARAM(0), LPARAM(0)) };
    }

    /// Shows whether Taketwo is recording.
    pub fn refresh(&self) {
        self.post(REFRESH);
    }

    pub fn say(&self, title: &str, text: &str) {
        if let Some(s) = SHARED.get() {
            *s.say.lock().unwrap() = (title.into(), text.into());
            self.post(SAY);
        }
    }

    /// Takes the icon away before the app closes.
    pub fn close(&self) {
        unsafe { SendMessageTimeoutW(self.window.window(), CLOSE, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, None) };
    }
}

fn run(state: Arc<Mutex<State>>, send: fn(Command), tell: &mpsc::Sender<Handle>) {
    unsafe {
        let _ = SHARED.set(Shared {
            state,
            send,
            say: Default::default(),
            keys: Default::default(),
            icons: [include_bytes!("../../Assets/icon.ico").as_slice(), include_bytes!("../../Assets/recording.ico")].map(load),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
        });
        let module = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW { lpfnWndProc: Some(answer), hInstance: module.into(), lpszClassName: w!("Taketwo.Shell"), ..Default::default() };
        RegisterClassW(&class);
        let window = match CreateWindowExW(WS_EX_TOOLWINDOW, class.lpszClassName, w!("Taketwo"), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None) {
            Ok(w) => w,
            Err(e) => {
                log::write(format_args!("Tray: {e}"));
                return;
            }
        };
        icon(window, NIM_ADD, None);
        let _ = tell.send(Handle(window.0 as _));
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

/// Picks the best size out of an .ico file.
fn load(ico: &[u8]) -> Handle {
    unsafe {
        let want = GetSystemMetrics(SM_CXSMICON);
        let entries = ico[6..].as_chunks::<16>().0;
        let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        let score = |e: &&[u8; 16]| {
            let w = if e[0] == 0 { 256 } else { i32::from(e[0]) };
            if w >= want { w - want } else { 1000 + want - w }
        };
        let Some(e) = entries[..count].iter().min_by_key(score) else { return Handle::default() };
        let [size, at] = [8, 12].map(|i| u32::from_le_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]) as usize);
        CreateIconFromResourceEx(&ico[at..at + size], true, 0x0003_0000, want, want, LR_DEFAULTCOLOR).map_or(Handle::default(), |h| Handle(h.0 as _))
    }
}

fn fill(into: &mut [u16], text: &str) {
    let room = into.len() - 1;
    for (d, c) in into.iter_mut().zip(text.encode_utf16().take(room)) {
        *d = c;
    }
}

fn icon(window: HWND, message: NOTIFY_ICON_MESSAGE, say: Option<(String, String)>) {
    let Some(s) = SHARED.get() else { return };
    let recording = s.state.lock().unwrap().recording;
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: FROM_ICON,
        hIcon: HICON(s.icons[usize::from(recording)].0 as _),
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    fill(&mut d.szTip, if recording { "Taketwo is recording" } else { "Taketwo" });
    if let Some((title, text)) = say {
        d.uFlags |= NIF_INFO;
        fill(&mut d.szInfoTitle, &title);
        fill(&mut d.szInfo, &text);
    }
    let _ = unsafe { Shell_NotifyIconW(message, &d) };
}

extern "system" fn answer(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(s) = SHARED.get() else { return unsafe { DefWindowProcW(window, message, w, l) } };
    match message {
        FROM_ICON => match l.0 as u32 & 0xFFFF {
            WM_LBUTTONUP => (s.send)(Command::Open),
            WM_RBUTTONUP => menu(window, s),
            _ => {}
        },
        WM_HOTKEY => {
            let command = s.keys.lock().unwrap().get((w.0 as i32 - FIRST_KEY).max(0) as usize).map(|k| k.1.clone());
            if let Some(c) = command {
                (s.send)(c);
            }
        }
        KEYS => {
            for id in 0..MOST_KEYS {
                let _ = unsafe { UnregisterHotKey(Some(window), FIRST_KEY + id) };
            }
            let taken = s.keys.lock().unwrap().iter().take(MOST_KEYS as usize).enumerate().filter(|(i, k)| !k.0.register(window, FIRST_KEY + *i as i32)).map(|(i, _)| 1 << i).sum();
            return LRESULT(taken);
        }
        REFRESH => icon(window, NIM_MODIFY, None),
        SAY => {
            let said = std::mem::take(&mut *s.say.lock().unwrap());
            icon(window, NIM_MODIFY, Some(said));
        }
        CLOSE => icon(window, NIM_DELETE, None),
        m if m == s.taskbar_created => icon(window, NIM_ADD, None), // Explorer restarted
        _ => return unsafe { DefWindowProcW(window, message, w, l) },
    }
    LRESULT(0)
}

struct Menu {
    handle: HMENU,
}

impl Menu {
    fn new() -> Self {
        Self { handle: unsafe { CreatePopupMenu() }.unwrap_or_default() }
    }

    fn line(&self, picks: &mut Vec<Command>, text: &str, command: Command, checked: bool, enabled: bool) {
        picks.push(command);
        self.add(flags(checked, enabled), picks.len(), text);
    }

    fn sub(&self, text: &str, items: Self, enabled: bool) {
        self.add(MF_POPUP | flags(false, enabled), items.handle.0 as usize, text);
    }

    fn divider(&self) {
        let _ = unsafe { AppendMenuW(self.handle, MF_SEPARATOR, 0, PCWSTR::null()) };
    }

    fn add(&self, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
        // A single & would underline the next letter.
        let _ = unsafe { AppendMenuW(self.handle, flags, id, &wide(text.replace('&', "&&"))) };
    }
}

fn flags(checked: bool, enabled: bool) -> MENU_ITEM_FLAGS {
    (if checked { MF_CHECKED } else { MF_STRING }) | (if enabled { MF_STRING } else { MF_GRAYED })
}

fn short(s: &str) -> String {
    if s.chars().count() > 60 { s.chars().take(57).chain(['…']).collect() } else { s.into() }
}

fn menu(window: HWND, s: &Shared) {
    let state = s.state.lock().unwrap().clone();
    let (m, mut picks) = (Menu::new(), Vec::new());
    let p = &mut picks;
    if state.recording {
        m.line(p, "Stop recording", Command::Stop, false, true);
        m.line(p, if state.paused { "Resume" } else { "Pause" }, Command::Pause, false, true);
        m.divider();
        m.line(p, "Stop, save and quit", Command::Quit, false, true);
    } else {
        let screens = targets::monitors();
        m.line(p, "Record full screen", Command::Record(Target::Monitors(screens.clone())), false, state.ready);
        if screens.len() > 1 {
            let sub = Menu::new();
            for x in &screens {
                sub.line(p, &format!("Monitor {}, {} × {}", x.number, x.bounds.width(), x.bounds.height()), Command::Record(Target::Monitors(vec![x.clone()])), false, true);
            }
            m.sub("Record one monitor", sub, state.ready);
        }
        let (sub, windows) = (Menu::new(), targets::windows());
        for x in windows.iter().take(30) {
            sub.line(p, &short(&x.title), Command::Record(Target::Window(x.handle)), false, true);
        }
        m.sub("Record a window", sub, state.ready && !windows.is_empty());
        m.divider();
        m.line(p, "Instant replay", Command::Toggle(Switch::Replay), state.replay, true);
        m.line(p, "Save instant replay", Command::SaveReplay, false, state.replaying);
        m.divider();
        m.line(p, "Cursor", Command::Toggle(Switch::Cursor), state.cursor, true);
        m.line(p, "PC sound", Command::Toggle(Switch::Sound), state.sound, true);
        m.line(p, "Microphone", Command::Toggle(Switch::Microphone), state.microphone, true);
        m.line(p, "Copy when finished", Command::Toggle(Switch::Copy), state.copy, true);
        m.divider();
        m.line(p, "Open Taketwo", Command::Open, false, true);
        m.line(p, "Open recordings folder", Command::OpenFolder, false, true);
        m.divider();
        m.line(p, "Quit", Command::Quit, false, true);
    }
    unsafe {
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(window); // otherwise the menu won't close when you click elsewhere
        let picked = TrackPopupMenuEx(m.handle, (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0, at.x, at.y, window, None).0;
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(m.handle);
        if picked > 0 {
            (s.send)(picks.swap_remove(picked as usize - 1));
        }
    }
}
