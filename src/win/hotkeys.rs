use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
    VK_F7, VK_F8, VK_F9, VK_F10, VK_SPACE,
};

pub const HOTKEY_RECORD: i32 = 0x5301;
pub const HOTKEY_PAUSE: i32 = 0x5302;
pub const HOTKEY_AREA: i32 = 0x5303;
pub const HOTKEY_SHOT: i32 = 0x5304;
pub const HOTKEY_PALETTE: i32 = 0x5305;

/// System-wide shortcuts, so recording can be controlled from inside a game or full screen app.
pub struct Hotkeys;

impl Hotkeys {
    /// Returns `false` when another app already uses one of the shortcuts.
    pub fn register(hwnd: HWND) -> bool {
        let mods: HOT_KEY_MODIFIERS = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
        unsafe {
            let r1 = RegisterHotKey(hwnd, HOTKEY_RECORD, mods, VK_F9.0 as u32).is_ok();
            let r2 = RegisterHotKey(hwnd, HOTKEY_PAUSE, mods, VK_F10.0 as u32).is_ok();
            let r3 = RegisterHotKey(hwnd, HOTKEY_AREA, mods, VK_F8.0 as u32).is_ok();
            let r4 = RegisterHotKey(hwnd, HOTKEY_SHOT, mods, VK_F7.0 as u32).is_ok();
            let pal_mods: HOT_KEY_MODIFIERS = MOD_CONTROL | MOD_NOREPEAT;
            let r5 = RegisterHotKey(hwnd, HOTKEY_PALETTE, pal_mods, VK_SPACE.0 as u32).is_ok();
            r1 && r2 && r3 && r4 && r5
        }
    }

    pub fn unregister(hwnd: HWND) {
        unsafe {
            let _ = UnregisterHotKey(hwnd, HOTKEY_RECORD);
            let _ = UnregisterHotKey(hwnd, HOTKEY_PAUSE);
            let _ = UnregisterHotKey(hwnd, HOTKEY_AREA);
            let _ = UnregisterHotKey(hwnd, HOTKEY_SHOT);
            let _ = UnregisterHotKey(hwnd, HOTKEY_PALETTE);
        }
    }
}
