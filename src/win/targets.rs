use super::{Handle, text};
use std::path::Path;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::*,
        },
        Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, PCWSTR, PWSTR},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Self { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Monitor {
    pub handle: Handle,
    pub bounds: Rect,
    pub primary: bool,
    pub number: usize,
    pub hertz: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Window {
    pub handle: Handle,
    pub title: String,
    pub app: String,
}

/// What to record: a window, or one or more monitors laid out as on the desk.
#[derive(Clone, Debug)]
pub enum Target {
    Window(Handle),
    Monitors(Vec<Monitor>),
}

unsafe extern "system" fn add_monitor(h: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(h) };
    true.into()
}

unsafe extern "system" fn add_window(h: HWND, list: LPARAM) -> BOOL {
    unsafe { (*(list.0 as *mut Vec<HWND>)).push(h) };
    true.into()
}

pub fn monitors() -> Vec<Monitor> {
    let mut found: Vec<HMONITOR> = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add_monitor), LPARAM(&raw mut found as isize)) };
    let mut all: Vec<Monitor> = found
        .into_iter()
        .filter_map(|h| {
            let mut i = MONITORINFOEXW::default();
            i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            unsafe { GetMonitorInfoW(h, &raw mut i.monitorInfo).as_bool() }.then(|| {
                let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
                let known = unsafe { EnumDisplaySettingsW(PCWSTR(i.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool();
                Monitor {
                    handle: Handle(h.0 as _),
                    bounds: i.monitorInfo.rcMonitor.into(),
                    primary: i.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                    number: 0,
                    hertz: if known && mode.dmDisplayFrequency > 1 { mode.dmDisplayFrequency } else { 60 },
                }
            })
        })
        .collect();
    all.sort_by_key(|m| (m.bounds.left, m.bounds.top));
    for (i, m) in all.iter_mut().enumerate() {
        m.number = i + 1;
    }
    all
}

/// Windows a person could want to record, front to back.
pub fn windows() -> Vec<Window> {
    let mut found: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(add_window), LPARAM(&raw mut found as isize)) };
    found.into_iter().filter_map(describe).collect()
}

fn describe(w: HWND) -> Option<Window> {
    unsafe {
        if !IsWindowVisible(w).as_bool() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(w, Some(&mut pid));
        if pid == std::process::id() || GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return None;
        }
        let mut cloaked = 0u32; // on another desktop, or suspended
        if DwmGetWindowAttribute(w, DWMWA_CLOAKED, &raw mut cloaked as _, 4).is_ok() && cloaked != 0 {
            return None;
        }
        let mut b = [0; 512];
        GetWindowTextW(w, &mut b);
        let title = text(&b);
        let mut c = [0; 128];
        GetClassNameW(w, &mut c);
        if title.is_empty() || ["Progman", "WorkerW", "Shell_TrayWnd"].contains(&text(&c).as_str()) {
            return None;
        }
        let mut r = RECT::default();
        if !IsIconic(w).as_bool() && GetWindowRect(w, &mut r).is_ok() && (r.right - r.left < 40 || r.bottom - r.top < 40) {
            return None;
        }
        Some(Window { handle: Handle(w.0 as _), title, app: app_name(pid).unwrap_or_default() })
    }
}

fn app_name(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0; 1024];
        let mut n = b.len() as u32;
        let known = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        known.ok()?;
        Path::new(&text(&b)).file_stem().map(|s| s.to_string_lossy().into_owned())
    }
}

pub fn exists(w: Handle) -> bool {
    unsafe { IsWindow(Some(w.window())) }.as_bool()
}

pub fn minimized(w: Handle) -> bool {
    unsafe { IsIconic(w.window()) }.as_bool()
}

/// Brings a window to the front, opening it first if it is minimized.
pub fn bring_up(w: Handle) {
    unsafe {
        if minimized(w) {
            let _ = ShowWindow(w.window(), SW_RESTORE);
        }
        let _ = SetForegroundWindow(w.window());
    }
}

/// The visible frame of a window, without the invisible resize border.
pub fn frame(w: Handle) -> Rect {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(w.window(), DWMWA_EXTENDED_FRAME_BOUNDS, &raw mut r as _, size_of::<RECT>() as u32).is_err() || r.right <= r.left {
            let _ = GetWindowRect(w.window(), &mut r);
        }
    }
    r.into()
}

pub fn union(monitors: &[Monitor]) -> Rect {
    monitors.iter().map(|m| m.bounds).reduce(|a, b| Rect { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }).unwrap_or_default()
}

/// A picture in memory that Windows can draw into.
pub struct Dib {
    pub dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *mut u8,
    pub width: i32,
    pub height: i32,
}

impl Dib {
    pub fn new(width: i32, height: i32) -> windows::core::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => Ok(Self { dc, bitmap, before: SelectObject(dc, bitmap.into()), bits: bits.cast(), width, height }),
                Err(e) => {
                    let _ = DeleteDC(dc);
                    Err(e)
                }
            }
        }
    }

    pub fn pixels(&self) -> &[u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4)
        }
    }

    /// The picture as red, green, blue and solid.
    fn rgba(&self) -> Vec<u8> {
        self.pixels().as_chunks::<4>().0.iter().flat_map(|&[b, g, r, _]| [r, g, b, 255]).collect()
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub fn screen_thumbnail(area: Rect, w: i32, h: i32) -> Option<Vec<u8>> {
    let d = Dib::new(w, h).ok()?;
    unsafe {
        let screen = GetDC(None);
        SetStretchBltMode(d.dc, HALFTONE);
        let good = StretchBlt(d.dc, 0, 0, w, h, Some(screen), area.left, area.top, area.width(), area.height(), SRCCOPY).as_bool();
        ReleaseDC(None, screen);
        good.then(|| d.rgba())
    }
}

/// A small picture of a window, cut to fill `w` by `h`.
pub fn window_thumbnail(window: Handle, w: i32, h: i32) -> Option<Vec<u8>> {
    if minimized(window) || unsafe { IsHungAppWindow(window.window()) }.as_bool() {
        return None;
    }
    let mut r = RECT::default();
    unsafe { GetWindowRect(window.window(), &mut r) }.ok()?;
    let (sw, sh) = (r.right - r.left, r.bottom - r.top);
    if !(1..=8192).contains(&sw) || !(1..=8192).contains(&sh) {
        return None;
    }
    let (full, d) = (Dib::new(sw, sh).ok()?, Dib::new(w, h).ok()?);
    const RENDER_FULL_CONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    unsafe {
        if !PrintWindow(window.window(), full.dc, RENDER_FULL_CONTENT).as_bool() {
            return None;
        }
        SetStretchBltMode(d.dc, HALFTONE);
        let k = (f64::from(sw) / f64::from(w)).min(f64::from(sh) / f64::from(h));
        let (cw, ch) = ((f64::from(w) * k) as i32, (f64::from(h) * k) as i32);
        StretchBlt(d.dc, 0, 0, w, h, Some(full.dc), (sw - cw) / 2, 0, cw, ch, SRCCOPY).as_bool().then(|| d.rgba())
    }
}
