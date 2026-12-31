use std::sync::mpsc;

use tiny_skia::Pixmap;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, IDC_CROSS,
    LoadCursorW, SW_SHOW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
    WINDOW_EX_STYLE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY,
    WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::PCWSTR;

use super::app::{AppEvent, AreaMode};
use super::grabbers::CaptureTarget;
use super::native::{Dib, Rect, to_wide};
use super::screenshot::capture_desktop_gdi;
use super::targets::{MonitorTarget, Targets};
use super::ui::{Align, Ui, Weight, present_window, register_class, window_scale};

const ACCENT: (u8, u8, u8, u8) = (255, 90, 95, 255);
const WHITE: (u8, u8, u8, u8) = (255, 255, 255, 255);

struct PickerState {
    bg: Pixmap,
    out: Pixmap,
    origin_x: i32,
    origin_y: i32,
    start: Option<(i32, i32)>,
    current: (i32, i32),
    cursor: (i32, i32),
    mode: AreaMode,
    tx: mpsc::Sender<AppEvent>,
    cache: Option<(i32, i32, Dib)>,
}

impl PickerState {
    fn selection(&self) -> Option<Rect> {
        let (sx, sy) = self.start?;
        let (cx, cy) = self.current;
        let left = sx.min(cx);
        let right = sx.max(cx);
        let top = sy.min(cy);
        let bottom = sy.max(cy);
        Some(Rect::new(left, top, right, bottom))
    }

    fn render(&mut self, hwnd: HWND) {
        let w = self.bg.width();
        let h = self.bg.height();
        if w < 2 || h < 2 {
            return;
        }
        self.out.data_mut().copy_from_slice(self.bg.data());
        let scale = window_scale(hwnd);
        let sel = self.selection().filter(|r| r.width() > 0 && r.height() > 0);
        {
            let mut ui = Ui::new(&mut self.out, scale);
            let to_log = |v: i32| v as f32 / scale;
            let lw = w as f32 / scale;
            let lh = h as f32 / scale;

            if let Some(r) = sel {
                let l = to_log(r.left);
                let t = to_log(r.top);
                let rr = to_log(r.right);
                let b = to_log(r.bottom);
                let dim = (0, 0, 0, 130);
                ui.rect(0.0, 0.0, lw, t, 0.0, dim);
                ui.rect(0.0, b, lw, lh - b, 0.0, dim);
                ui.rect(0.0, t, l, b - t, 0.0, dim);
                ui.rect(rr, t, lw - rr, b - t, 0.0, dim);
                ui.frame(l, t, rr - l, b - t, 0.0, ACCENT, 2.0);
                let handle = (0, 0, 0, 0);
                let _ = handle;
                for (hx, hy) in [(l, t), (rr, t), (l, b), (rr, b)] {
                    ui.rect(hx - 4.0, hy - 4.0, 8.0, 8.0, 2.0, WHITE);
                    ui.frame(hx - 4.0, hy - 4.0, 8.0, 8.0, 2.0, ACCENT, 1.5);
                }

                let label = format!("{} × {}", r.width(), r.height());
                let size = 14.0;
                let tw = ui.text_width(&label, size, Weight::SemiBold);
                let pill_w = tw + 24.0;
                let pill_h = 30.0;
                let px = (l + (rr - l - pill_w) / 2.0).clamp(6.0, (lw - pill_w - 6.0).max(6.0));
                let py = if t - pill_h - 10.0 > 6.0 {
                    t - pill_h - 10.0
                } else {
                    t + 10.0
                };
                ui.rect(px, py, pill_w, pill_h, 8.0, (18, 19, 24, 235));
                ui.text(
                    &label,
                    px + pill_w / 2.0,
                    py + pill_h / 2.0,
                    size,
                    Weight::SemiBold,
                    WHITE,
                    Align::Center,
                );
            }

            let hint = match self.mode {
                AreaMode::Record => "Drag to choose what to record  ·  Esc to cancel",
                AreaMode::Screenshot => "Drag to capture an area  ·  Esc to cancel",
            };
            let size = 13.0;
            let tw = ui.text_width(hint, size, Weight::SemiBold);
            let hw = tw + 32.0;
            let hh = 36.0;
            let hx = ((lw - hw) / 2.0).max(8.0);
            let hy = (lh - hh - 36.0).max(8.0);
            ui.rect(hx, hy, hw, hh, hh / 2.0, (18, 19, 24, 225));
            ui.text(
                hint,
                hx + hw / 2.0,
                hy + hh / 2.0,
                size,
                Weight::SemiBold,
                WHITE,
                Align::Center,
            );
        }
        present_window(hwnd, &self.out, &mut self.cache);
    }
}

extern "system" fn picker_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PickerState;
        match msg {
            WM_NCDESTROY => {
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SIZE => {
                if !ptr.is_null() {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                if !ptr.is_null() {
                    let state = &mut *ptr;
                    state.render(hwnd);
                    let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                    let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                    let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if let Ok(cur) = LoadCursorW(None, IDC_CROSS) {
                    SetCursor(cur);
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let state = &mut *ptr;
                    if state.cursor != (x, y) {
                        state.cursor = (x, y);
                        if state.start.is_some() {
                            state.current = (x, y);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                if !ptr.is_null() {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let state = &mut *ptr;
                    state.start = Some((x, y));
                    state.current = (x, y);
                    SetCapture(hwnd);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if !ptr.is_null() {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let state = &mut *ptr;
                    state.current = (x, y);
                    let _ = ReleaseCapture();
                    if let Some(r) = state.selection() {
                        if r.width() >= 8 && r.height() >= 8 {
                            let area = Rect::new(
                                state.origin_x + r.left,
                                state.origin_y + r.top,
                                state.origin_x + r.right,
                                state.origin_y + r.bottom,
                            );
                            let _ = state.tx.send(AppEvent::AreaPicked {
                                area,
                                mode: state.mode,
                            });
                            let _ = DestroyWindow(hwnd);
                            return LRESULT(0);
                        }
                    }
                    state.start = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if !ptr.is_null() {
                    let state = &*ptr;
                    let _ = state.tx.send(AppEvent::AreaCancelled);
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if wparam.0 == 0x1B {
                    // VK_ESCAPE
                    if !ptr.is_null() {
                        let state = &*ptr;
                        let _ = state.tx.send(AppEvent::AreaCancelled);
                        let _ = DestroyWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Opens the full-screen overlay for picking a rectangle to record or capture.
pub fn open_area_picker(
    owner: HWND,
    monitors: Vec<MonitorTarget>,
    mode: AreaMode,
    tx: mpsc::Sender<AppEvent>,
) -> Result<(), String> {
    let virtual_rect = Targets::union(&monitors);
    if virtual_rect.width() < 8 || virtual_rect.height() < 8 {
        return Err("No screens were found.".to_string());
    }
    let target = CaptureTarget::part(virtual_rect, &monitors);
    let (bgra, w, h) = capture_desktop_gdi(&target)?;
    if w < 2 || h < 2 {
        return Err("The screen could not be captured.".to_string());
    }
    let mut bg = Pixmap::new(w as u32, h as u32).ok_or("Not enough memory for the area picker.")?;
    for (src, dst) in bgra.chunks_exact(4).zip(bg.data_mut().chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
    let out = Pixmap::new(w as u32, h as u32).ok_or("Not enough memory for the area picker.")?;

    let state = Box::new(PickerState {
        bg,
        out,
        origin_x: virtual_rect.left,
        origin_y: virtual_rect.top,
        start: None,
        current: (0, 0),
        cursor: (-1, -1),
        mode,
        tx,
        cache: None,
    });
    let state_ptr = Box::into_raw(state);

    let class = to_wide("TaketwoPicker");
    unsafe {
        register_class(PCWSTR(class.as_ptr()), Some(picker_proc), false, None)?;
        let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0),
            PCWSTR(class.as_ptr()),
            PCWSTR(to_wide("Taketwo area picker").as_ptr()),
            WS_POPUP,
            virtual_rect.left,
            virtual_rect.top,
            w as i32,
            h as i32,
            Some(&owner),
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                drop(Box::from_raw(state_ptr));
                return Err(e.to_string());
            }
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
    Ok(())
}
