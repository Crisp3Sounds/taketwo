use std::path::Path;

use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetDC,
    GetMonitorInfoW, HALFTONE, HDC, HMONITOR, MONITORINFOEXW, ReleaseDC, SRCCOPY,
    SetStretchBltMode, StretchBlt,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindowVisible, PW_RENDERFULLCONTENT,
    WS_EX_TOOLWINDOW,
};
use windows::core::{PCWSTR, PWSTR};

use super::native::{Dib, Rect, from_wide_nul, to_wide, window_frame};

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: isize, hdcblt: isize, nflags: u32) -> i32;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorTarget {
    pub handle: isize,
    pub bounds: Rect,
    pub work: Rect,
    pub primary: bool,
    pub number: usize,
    pub hertz: i32,
}

impl MonitorTarget {
    pub fn label(&self) -> String {
        format!("Monitor {}", self.number)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowTarget {
    pub handle: isize,
    pub title: String,
    pub app: String,
}

pub struct Targets;

impl Targets {
    pub fn monitors() -> Vec<MonitorTarget> {
        struct RawMon {
            handle: isize,
            bounds: Rect,
            work: Rect,
            primary: bool,
            device: String,
        }

        unsafe extern "system" fn enum_proc(
            hmon: HMONITOR,
            _hdc: HDC,
            _rc: *mut RECT,
            data: LPARAM,
        ) -> BOOL {
            unsafe {
                let list = &mut *(data.0 as *mut Vec<RawMon>);
                let mut info: MONITORINFOEXW = std::mem::zeroed();
                info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                if GetMonitorInfoW(hmon, &mut info.monitorInfo).as_bool() {
                    list.push(RawMon {
                        handle: hmon.0 as isize,
                        bounds: info.monitorInfo.rcMonitor.into(),
                        work: info.monitorInfo.rcWork.into(),
                        primary: (info.monitorInfo.dwFlags & 1) != 0,
                        device: from_wide_nul(&info.szDevice),
                    });
                }
                BOOL(1)
            }
        }

        let mut raw = Vec::<RawMon>::new();
        unsafe {
            let _ = EnumDisplayMonitors(
                HDC::default(),
                None,
                Some(enum_proc),
                LPARAM(&mut raw as *mut _ as isize),
            );
        }

        raw.sort_by(|a, b| {
            a.bounds
                .left
                .cmp(&b.bounds.left)
                .then_with(|| a.bounds.top.cmp(&b.bounds.top))
        });

        raw.into_iter()
            .enumerate()
            .map(|(i, m)| MonitorTarget {
                handle: m.handle,
                bounds: m.bounds,
                work: m.work,
                primary: m.primary,
                number: i + 1,
                hertz: monitor_hertz(&m.device),
            })
            .collect()
    }

    pub fn windows() -> Vec<WindowTarget> {
        unsafe extern "system" fn enum_win(hwnd: HWND, data: LPARAM) -> BOOL {
            unsafe {
                let list = &mut *(data.0 as *mut Vec<WindowTarget>);
                if !IsWindowVisible(hwnd).as_bool() {
                    return BOOL(1);
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == std::process::id() {
                    return BOOL(1);
                }
                let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                    return BOOL(1);
                }
                let mut cloaked = 0i32;
                if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4)
                    .is_ok()
                    && cloaked != 0
                {
                    return BOOL(1);
                }
                let mut text_buf = [0u16; 512];
                let tlen = GetWindowTextW(hwnd, &mut text_buf);
                if tlen <= 0 {
                    return BOOL(1);
                }
                let title = String::from_utf16_lossy(&text_buf[..tlen as usize]);

                let mut cls_buf = [0u16; 128];
                let clen = GetClassNameW(hwnd, &mut cls_buf);
                let cls = String::from_utf16_lossy(&cls_buf[..clen.max(0) as usize]);
                if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
                    return BOOL(1);
                }

                if !IsIconic(hwnd).as_bool() {
                    let mut r = RECT::default();
                    if GetWindowRect(hwnd, &mut r).is_ok()
                        && ((r.right - r.left) < 40 || (r.bottom - r.top) < 40)
                    {
                        return BOOL(1);
                    }
                }

                let app = process_name(pid);
                list.push(WindowTarget {
                    handle: hwnd.0 as isize,
                    title,
                    app,
                });
                BOOL(1)
            }
        }

        let mut list = Vec::<WindowTarget>::new();
        unsafe {
            let _ = EnumWindows(Some(enum_win), LPARAM(&mut list as *mut _ as isize));
        }
        list
    }

    pub fn frame(window: isize) -> Rect {
        window_frame(HWND(window as *mut _))
    }

    pub fn union(monitors: &[MonitorTarget]) -> Rect {
        if monitors.is_empty() {
            return Rect::default();
        }
        let left = monitors.iter().map(|m| m.bounds.left).min().unwrap_or(0);
        let top = monitors.iter().map(|m| m.bounds.top).min().unwrap_or(0);
        let right = monitors.iter().map(|m| m.bounds.right).max().unwrap_or(0);
        let bottom = monitors.iter().map(|m| m.bounds.bottom).max().unwrap_or(0);
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn thumbnail_rect(area: Rect, w: i32, h: i32) -> Option<Vec<u8>> {
        if w < 1 || h < 1 || area.width() < 1 || area.height() < 1 {
            return None;
        }
        let dib = Dib::new(w, h).ok()?;
        unsafe {
            let screen = GetDC(HWND::default());
            SetStretchBltMode(dib.dc, HALFTONE);
            let _ = StretchBlt(
                dib.dc,
                0,
                0,
                w,
                h,
                screen,
                area.left,
                area.top,
                area.width(),
                area.height(),
                SRCCOPY,
            );
            ReleaseDC(HWND::default(), screen);
        }
        Some(dib.flush_and_opaque_vec())
    }

    pub fn thumbnail_window(window: isize, w: i32, h: i32) -> Option<Vec<u8>> {
        let hwnd = HWND(window as *mut _);
        unsafe {
            if IsIconic(hwnd).as_bool() || IsHungAppWindow(hwnd).as_bool() {
                return None;
            }
            let mut rr = RECT::default();
            if GetWindowRect(hwnd, &mut rr).is_err() {
                return None;
            }
            let r: Rect = rr.into();
            if r.width() < 1 || r.height() < 1 || r.width() > 8000 || r.height() > 8000 {
                return None;
            }
            let full = Dib::new(r.width(), r.height()).ok()?;
            if PrintWindow(window, full.dc.0 as isize, PW_RENDERFULLCONTENT) == 0 {
                return None;
            }
            let d = Dib::new(w, h).ok()?;
            let k = (w as f64 / r.width() as f64).max(h as f64 / r.height() as f64);
            let sw = (w as f64 / k) as i32;
            let sh = (h as f64 / k) as i32;
            SetStretchBltMode(d.dc, HALFTONE);
            let _ = StretchBlt(
                d.dc,
                0,
                0,
                w,
                h,
                full.dc,
                (r.width() - sw) / 2,
                0,
                sw,
                sh,
                SRCCOPY,
            );
            Some(d.flush_and_opaque_vec())
        }
    }
}

fn monitor_hertz(device: &str) -> i32 {
    unsafe {
        let dev_w = to_wide(device);
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(PCWSTR(dev_w.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool()
            && dm.dmDisplayFrequency > 1
        {
            dm.dmDisplayFrequency as i32
        } else {
            60
        }
    }
}

fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
                .is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}
