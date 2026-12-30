//! Shortcuts, and watching clicks and keys while a tutorial is being recorded.
//! Keys are only looked at while recording with that option on. Ordinary typing is never passed on, so passwords can't end up in a video.

use super::{targets::Dib, wide};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};
use taketwo_core::pixels::Shape;
use windows::{
    Win32::{
        Foundation::{COLORREF, POINT, RECT},
        Graphics::Gdi::*,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::GetCursorPos},
    },
    core::w,
};

const CTRL: u8 = 1;
const SHIFT: u8 = 2;
const ALT: u8 = 4;
const WIN: u8 = 8;
const MODS: [(u8, &str, VIRTUAL_KEY); 4] = [(CTRL, "Ctrl", VK_CONTROL), (WIN, "Win", VK_LWIN), (ALT, "Alt", VK_MENU), (SHIFT, "Shift", VK_SHIFT)];

const NAMES: [(u16, &str); 40] = [
    (0x08, "Backspace"), (0x09, "Tab"), (0x0D, "Enter"), (0x13, "Pause"), (0x1B, "Esc"), (0x20, "Space"), (0x21, "Page Up"), (0x22, "Page Down"),
    (0x23, "End"), (0x24, "Home"), (0x25, "Left"), (0x26, "Up"), (0x27, "Right"), (0x28, "Down"), (0x2C, "Print Screen"), (0x2D, "Insert"),
    (0x2E, "Delete"), (0x60, "Num 0"), (0x61, "Num 1"), (0x62, "Num 2"), (0x63, "Num 3"), (0x64, "Num 4"), (0x65, "Num 5"), (0x66, "Num 6"),
    (0x67, "Num 7"), (0x68, "Num 8"), (0x69, "Num 9"), (0x6A, "Num *"), (0x6B, "Num +"), (0x6D, "Num -"), (0x6E, "Num ."), (0x6F, "Num /"),
    (0xAD, "Mute"), (0xAE, "Volume Down"), (0xAF, "Volume Up"), (0xB0, "Next Track"), (0xB1, "Previous Track"), (0xB3, "Play"), (0x91, "Scroll Lock"), (0x5D, "Menu"),
];

/// One key with Ctrl, Shift, Alt or Win.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Shortcut {
    mods: u8,
    key: u16,
}

fn key_name(key: u16) -> Option<String> {
    match key {
        0x30..=0x39 | 0x41..=0x5A => Some(char::from(key as u8).into()),
        0x70..=0x87 => Some(format!("F{}", key - 0x6F)),
        _ => NAMES.iter().find(|n| n.0 == key).map(|n| n.1.to_owned()).or_else(|| {
            // Punctuation differs between keyboards, so ask Windows.
            let c = matches!(key, 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2).then(|| unsafe { MapVirtualKeyW(key.into(), MAPVK_VK_TO_CHAR) } & 0x7FFF).and_then(char::from_u32)?;
            (!c.is_control()).then(|| c.to_uppercase().collect())
        }),
    }
}

impl std::fmt::Display for Shortcut {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (m, name, _) in MODS {
            if self.mods & m != 0 {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&key_name(self.key).unwrap_or_default())
    }
}

impl Shortcut {
    pub fn parse(text: &str) -> Option<Self> {
        let mut s = Self::default();
        let mut rest = text.trim();
        while let Some((m, r)) = MODS.iter().find_map(|(m, name, _)| Some((m, rest.strip_prefix(name)?.strip_prefix('+')?))) {
            s.mods |= m;
            rest = r;
        }
        s.key = (1..=254).find(|&k| key_name(k).is_some_and(|n| n == rest))?;
        Some(s)
    }

    /// The keys being held down now, once there is a complete shortcut among them.
    pub fn held() -> Option<Self> {
        let key = (8..=254).find(|&k| !is_modifier(k) && down(k) && key_name(k).is_some())?;
        Some(Self { mods: modifiers(), key })
    }

    /// Shortcuts work everywhere in Windows, so a plain letter would make that key useless.
    pub fn sensible(self) -> bool {
        self.mods & (CTRL | ALT | WIN) != 0 || matches!(self.key, 0x70..=0x87 | 0x13 | 0x91 | 0x2C)
    }

    pub fn register(self, window: windows::Win32::Foundation::HWND, id: i32) -> bool {
        let flag = |m: u8, f: HOT_KEY_MODIFIERS| if self.mods & m != 0 { f } else { HOT_KEY_MODIFIERS(0) };
        let mods = flag(CTRL, MOD_CONTROL) | flag(SHIFT, MOD_SHIFT) | flag(ALT, MOD_ALT) | flag(WIN, MOD_WIN) | MOD_NOREPEAT;
        unsafe { RegisterHotKey(Some(window), id, mods, self.key.into()) }.is_ok()
    }
}

fn down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key.into()) < 0 }
}

fn is_modifier(k: u16) -> bool {
    matches!(k, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0x90 | 0xA0..=0xA5)
}

fn modifiers() -> u8 {
    MODS.iter().filter(|m| down(m.2.0) || (m.0 == WIN && down(VK_RWIN.0))).map(|m| m.0).sum()
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

pub enum Seen {
    /// Where on the desk, and whether it was the main button.
    Click(i32, i32, bool),
    Keys(String),
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    seen: Mutex<Vec<Seen>>,
    /// 0 for none, 1 for the main button, 2 for another.
    held: AtomicU8,
}

pub struct Watch {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// `ours` are Taketwo's own shortcuts, which nobody needs to see.
    pub fn start(clicks: bool, keys: bool, ours: Vec<Shortcut>) -> Self {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let thread = std::thread::spawn(move || {
            let mut was = [false; 256];
            let mut first = true;
            // Swapped for people who use the mouse with their left hand.
            let swapped = unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_SWAPBUTTON) } != 0;
            while !s.stop.load(Ordering::Relaxed) {
                if clicks {
                    let mut held = 0;
                    for button in [1u16, 2, 4] {
                        let now = down(button);
                        let main = (button == 1) != (swapped && button != 4);
                        if now && !was[usize::from(button)] && !first {
                            let (x, y) = cursor();
                            s.seen.lock().unwrap().push(Seen::Click(x, y, main));
                        }
                        if now && held == 0 {
                            held = if main { 1 } else { 2 };
                        }
                        was[usize::from(button)] = now;
                    }
                    s.held.store(held, Ordering::Relaxed);
                }
                if keys {
                    for k in 8..=254u16 {
                        let now = down(k);
                        if now && !was[usize::from(k)] && !first && !is_modifier(k) {
                            let it = Shortcut { mods: modifiers(), key: k };
                            if worth_showing(it) && !ours.contains(&it) {
                                s.seen.lock().unwrap().push(Seen::Keys(it.to_string().replace('+', " + ")));
                            }
                        }
                        was[usize::from(k)] = now;
                    }
                }
                first = false;
                std::thread::sleep(Duration::from_millis(8));
            }
        });
        Self { shared, thread: Some(thread) }
    }

    pub fn seen(&self) -> Vec<Seen> {
        std::mem::take(&mut *self.shared.seen.lock().unwrap())
    }

    pub fn held(&self) -> Option<bool> {
        match self.shared.held.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n == 1),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Shortcuts and keys that do something, but nothing that types a character.
fn worth_showing(s: Shortcut) -> bool {
    if key_name(s.key).is_none() {
        return false;
    }
    // Many keyboards type characters with AltGr, which Windows reports as Ctrl and Alt together.
    if s.mods & (CTRL | ALT) == CTRL | ALT && down(VK_RMENU.0) {
        return false;
    }
    s.mods & (CTRL | ALT | WIN) != 0 || matches!(s.key, 0x09 | 0x0D | 0x1B | 0x21..=0x28 | 0x2C..=0x2E | 0x70..=0x87)
}

/// Text as a shape that can be stamped onto a video.
pub fn write(text: &str, height: i32) -> Option<Shape> {
    static FONT: &[u8] = include_bytes!("../../Assets/HankenGrotesk-600.ttf");
    static LOADED: std::sync::Once = std::sync::Once::new();
    LOADED.call_once(|| {
        let count = 0u32;
        unsafe { AddFontMemResourceEx(FONT.as_ptr().cast(), FONT.len() as u32, None, &count) };
    });
    unsafe {
        let font = CreateFontW(-height, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Hanken Grotesk"));
        let text: Vec<u16> = wide(text).to_vec();
        let measure = Dib::new(1, 1).ok()?;
        let old = SelectObject(measure.dc, font.into());
        let mut r = RECT::default();
        DrawTextW(measure.dc, &mut text.clone(), &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(measure.dc, old);
        let (w, h) = (r.right.clamp(1, 4000), r.bottom.clamp(1, 1000));
        let d = Dib::new(w, h).ok()?;
        let old = SelectObject(d.dc, font.into());
        SetTextColor(d.dc, COLORREF(0x00FF_FFFF));
        SetBkMode(d.dc, TRANSPARENT);
        r = RECT { left: 0, top: 0, right: w, bottom: h };
        DrawTextW(d.dc, &mut text.clone(), &mut r, DT_SINGLELINE | DT_NOPREFIX);
        let cover = d.pixels().as_chunks::<4>().0.iter().map(|p| p[1]).collect();
        SelectObject(d.dc, old);
        let _ = DeleteObject(font.into());
        Some(Shape { width: w as usize, height: h as usize, cover })
    }
}
