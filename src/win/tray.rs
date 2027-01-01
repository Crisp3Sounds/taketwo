use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFY_ICON_MESSAGE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, GetSystemMetrics, HICON,
    HMENU, MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW,
    RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
};
use windows::core::PCWSTR;

use super::native::{load_ico_hicon, to_wide};

pub const TRAY_CALLBACK_MSG: u32 = WM_APP + 77;

/// One line of the tray menu. `text == None` means a divider; `items` makes it a submenu.
pub struct TrayItem {
    pub text: Option<String>,
    pub run: Option<Box<dyn FnOnce()>>,
    pub checked: bool,
    pub enabled: bool,
    pub items: Option<Vec<TrayItem>>,
}

impl TrayItem {
    pub fn divider() -> Self {
        Self {
            text: None,
            run: None,
            checked: false,
            enabled: true,
            items: None,
        }
    }

    pub fn action(text: impl Into<String>, enabled: bool, run: impl FnOnce() + 'static) -> Self {
        Self {
            text: Some(text.into()),
            run: Some(Box::new(run)),
            checked: false,
            enabled,
            items: None,
        }
    }

    pub fn check(text: impl Into<String>, checked: bool, run: impl FnOnce() + 'static) -> Self {
        Self {
            text: Some(text.into()),
            run: Some(Box::new(run)),
            checked,
            enabled: true,
            items: None,
        }
    }

    pub fn submenu(text: impl Into<String>, enabled: bool, items: Vec<TrayItem>) -> Self {
        Self {
            text: Some(text.into()),
            run: None,
            checked: false,
            enabled,
            items: Some(items),
        }
    }
}

/// The icon by the clock, with a right-click menu built fresh each time it opens.
pub struct Tray {
    window: HWND,
    idle: HICON,
    recording: HICON,
    taskbar_created_msg: u32,
    red: bool,
    menu_open: bool,
    tip: String,
    disposed: bool,
}

impl Tray {
    pub fn new(window: HWND, idle_ico: &[u8], recording_ico: &[u8]) -> Result<Self, String> {
        let want = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let idle = load_ico_hicon(idle_ico, want).ok_or("Could not load tray icon")?;
        let recording =
            load_ico_hicon(recording_ico, want).ok_or("Could not load recording tray icon")?;
        let tc_w = to_wide("TaskbarCreated");
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(tc_w.as_ptr())) };

        let tray = Self {
            window,
            idle,
            recording,
            taskbar_created_msg,
            red: false,
            menu_open: false,
            tip: "Taketwo".to_string(),
            disposed: false,
        };
        tray.send(NIM_ADD, None, None);
        Ok(tray)
    }

    pub fn taskbar_created_msg(&self) -> u32 {
        self.taskbar_created_msg
    }

    pub fn readd(&mut self) {
        if !self.disposed {
            self.send(NIM_ADD, None, None);
        }
    }

    pub fn set_recording(&mut self, on: bool) {
        self.red = on;
        self.tip = if on {
            "Taketwo is recording".to_string()
        } else {
            "Taketwo".to_string()
        };
        self.send(NIM_MODIFY, None, None);
    }

    pub fn say(&mut self, title: &str, text: &str) {
        self.send(NIM_MODIFY, Some(title), Some(text));
    }

    pub fn handle_event(&self, lparam: LPARAM) -> Option<TrayClick> {
        match (lparam.0 as u32) & 0xFFFF {
            WM_LBUTTONUP => Some(TrayClick::Left),
            WM_RBUTTONUP => Some(TrayClick::Right),
            _ => None,
        }
    }

    pub fn show_menu(&mut self, items: Vec<TrayItem>) {
        if self.menu_open {
            return;
        }
        let mut actions: Vec<Option<Box<dyn FnOnce()>>> = Vec::new();
        let Ok(menu) = fill_menu(items, &mut actions) else {
            return;
        };
        self.menu_open = true;
        let picked = unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let _ = SetForegroundWindow(self.window);
            let cmd = TrackPopupMenuEx(
                menu,
                (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN).0,
                p.x,
                p.y,
                self.window,
                None,
            );
            let _ = PostMessageW(self.window, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            cmd.0 as usize
        };
        self.menu_open = false;

        if picked > 0 && picked <= actions.len() {
            if let Some(act) = actions[picked - 1].take() {
                act();
            }
        }
    }

    pub fn dispose(&mut self) {
        if !self.disposed {
            self.send(NIM_DELETE, None, None);
            self.disposed = true;
            unsafe {
                let _ = DestroyIcon(self.idle);
                let _ = DestroyIcon(self.recording);
            }
        }
    }

    fn send(&self, msg: NOTIFY_ICON_MESSAGE, title: Option<&str>, info: Option<&str>) {
        let mut d = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_MESSAGE
                | NIF_ICON
                | NIF_TIP
                | if info.is_some() {
                    NIF_INFO
                } else {
                    Default::default()
                },
            uCallbackMessage: TRAY_CALLBACK_MSG,
            hIcon: if self.red { self.recording } else { self.idle },
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        copy_wide_fixed(&self.tip, &mut d.szTip);
        if let Some(t) = title {
            copy_wide_fixed(t, &mut d.szInfoTitle);
        }
        if let Some(i) = info {
            copy_wide_fixed(i, &mut d.szInfo);
        }
        unsafe {
            let _ = Shell_NotifyIconW(msg, &d);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.dispose();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayClick {
    Left,
    Right,
}

fn fill_menu(
    items: Vec<TrayItem>,
    actions: &mut Vec<Option<Box<dyn FnOnce()>>>,
) -> Result<HMENU, String> {
    unsafe {
        let menu = CreatePopupMenu().map_err(|e| e.to_string())?;
        for item in items {
            let Some(raw_text) = item.text else {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                continue;
            };
            let mut flags = MF_STRING;
            if item.checked {
                flags |= MF_CHECKED;
            }
            if !item.enabled {
                flags |= MF_GRAYED;
            }
            let escaped = raw_text.replace('&', "&&");
            let text_w = to_wide(&escaped);
            if let Some(sub_items) = item.items {
                if let Ok(sub_menu) = fill_menu(sub_items, actions) {
                    let _ = AppendMenuW(
                        menu,
                        MENU_ITEM_FLAGS(flags.0 | MF_POPUP.0),
                        sub_menu.0 as usize,
                        PCWSTR(text_w.as_ptr()),
                    );
                }
            } else {
                actions.push(item.run);
                let id = actions.len();
                let _ = AppendMenuW(menu, flags, id, PCWSTR(text_w.as_ptr()));
            }
        }
        Ok(menu)
    }
}

fn copy_wide_fixed<const N: usize>(s: &str, dst: &mut [u16; N]) {
    let encoded: Vec<u16> = s.encode_utf16().collect();
    let n = encoded.len().min(N.saturating_sub(1));
    dst[..n].copy_from_slice(&encoded[..n]);
    dst[n] = 0;
}
