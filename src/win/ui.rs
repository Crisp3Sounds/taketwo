use std::ffi::c_void;
use std::sync::OnceLock;

use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect as SkRect, Stroke,
    Transform,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BitBlt,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBRUSH,
    HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GWLP_USERDATA, GetCursorPos, GetSystemMetrics, HICON, HMENU, HWND_TOPMOST, IDC_ARROW,
    LoadCursorW, MF_CHECKED, MF_GRAYED, MF_STRING, PostMessageW, RegisterClassExW, SM_CXICON,
    SM_CXSMICON, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
    ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_NULL, WNDCLASS_STYLES, WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};

use super::native::{Dib, to_wide};

pub const WM_FLOAT_INPUT: u32 = WM_APP + 21;

const FONT_REGULAR: &[u8] = include_bytes!("../../Assets/HankenGrotesk-400.ttf");
const FONT_SEMIBOLD: &[u8] = include_bytes!("../../Assets/HankenGrotesk-600.ttf");
const FONT_BOLD: &[u8] = include_bytes!("../../Assets/HankenGrotesk-700.ttf");

pub const ICON_ICO: &[u8] = include_bytes!("../../Assets/icon.ico");
pub const RECORDING_ICO: &[u8] = include_bytes!("../../Assets/recording.ico");

pub type Rgba = (u8, u8, u8, u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Regular,
    SemiBold,
    Bold,
}

struct Fonts {
    regular: FontArc,
    semibold: FontArc,
    bold: FontArc,
}

fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| Fonts {
        regular: FontArc::try_from_slice(FONT_REGULAR).expect("regular font"),
        semibold: FontArc::try_from_slice(FONT_SEMIBOLD).expect("semibold font"),
        bold: FontArc::try_from_slice(FONT_BOLD).expect("bold font"),
    })
}

fn font_for(weight: Weight) -> &'static FontArc {
    let f = fonts();
    match weight {
        Weight::Regular => &f.regular,
        Weight::SemiBold => &f.semibold,
        Weight::Bold => &f.bold,
    }
}

pub fn rounded_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut b = PathBuilder::new();
    if r <= 0.01 {
        b.push_rect(SkRect::from_xywh(x, y, w, h)?);
    } else {
        let k = r * 0.552_284_8;
        b.move_to(x + r, y);
        b.line_to(x + w - r, y);
        b.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
        b.line_to(x + w, y + h - r);
        b.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
        b.line_to(x + r, y + h);
        b.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
        b.line_to(x, y + r);
        b.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
        b.close();
    }
    b.finish()
}

fn paint(color: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(color.0, color.1, color.2, color.3);
    p.anti_alias = true;
    p
}

/// Draws in logical pixels onto a physical-pixel pixmap.
pub struct Ui<'a> {
    pub pix: &'a mut Pixmap,
    pub scale: f32,
}

impl<'a> Ui<'a> {
    pub fn new(pix: &'a mut Pixmap, scale: f32) -> Self {
        Self { pix, scale }
    }

    fn s(&self, v: f32) -> f32 {
        v * self.scale
    }

    pub fn clear(&mut self, color: Rgba) {
        self.pix
            .fill(Color::from_rgba8(color.0, color.1, color.2, color.3));
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        let (x, y, w, h, r) = (self.s(x), self.s(y), self.s(w), self.s(h), self.s(radius));
        if let Some(path) = rounded_path(x, y, w, h, r) {
            self.pix.fill_path(
                &path,
                &paint(color),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn frame(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba, width: f32) {
        let (x, y, w, h, r) = (self.s(x), self.s(y), self.s(w), self.s(h), self.s(radius));
        let sw = self.s(width).max(1.0);
        if let Some(path) = rounded_path(x + sw / 2.0, y + sw / 2.0, w - sw, h - sw, r) {
            let stroke = Stroke {
                width: sw,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            self.pix
                .stroke_path(&path, &paint(color), &stroke, Transform::identity(), None);
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, color: Rgba) {
        if let Some(path) = PathBuilder::from_circle(self.s(cx), self.s(cy), self.s(r)) {
            self.pix.fill_path(
                &path,
                &paint(color),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, color: Rgba, width: f32) {
        if let Some(path) = PathBuilder::from_circle(self.s(cx), self.s(cy), self.s(r)) {
            let stroke = Stroke {
                width: self.s(width).max(1.0),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            self.pix
                .stroke_path(&path, &paint(color), &stroke, Transform::identity(), None);
        }
    }

    pub fn triangle(&mut self, cx: f32, cy: f32, half_w: f32, half_h: f32, color: Rgba) {
        let mut b = PathBuilder::new();
        b.move_to(self.s(cx - half_w * 0.6), self.s(cy - half_h));
        b.line_to(self.s(cx + half_w), self.s(cy));
        b.line_to(self.s(cx - half_w * 0.6), self.s(cy + half_h));
        b.close();
        if let Some(path) = b.finish() {
            self.pix.fill_path(
                &path,
                &paint(color),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, color: Rgba, width: f32) {
        let mut b = PathBuilder::new();
        b.move_to(self.s(x1), self.s(y1));
        b.line_to(self.s(x2), self.s(y2));
        if let Some(path) = b.finish() {
            let stroke = Stroke {
                width: self.s(width).max(1.0),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            self.pix
                .stroke_path(&path, &paint(color), &stroke, Transform::identity(), None);
        }
    }

    pub fn text_width(&self, text: &str, size: f32, weight: Weight) -> f32 {
        let px = self.s(size);
        let scaled = font_for(weight).as_scaled(PxScale::from(px));
        let mut w = 0.0f32;
        let mut prev = None;
        for ch in text.chars() {
            let id = scaled.glyph_id(ch);
            if let Some(p) = prev {
                w += scaled.kern(p, id);
            }
            w += scaled.h_advance(id);
            prev = Some(id);
        }
        w / self.scale
    }

    pub fn fit(&self, text: &str, size: f32, weight: Weight, max_width: f32) -> String {
        if self.text_width(text, size, weight) <= max_width {
            return text.to_string();
        }
        let mut out = String::new();
        for ch in text.chars() {
            let mut trial = out.clone();
            trial.push(ch);
            trial.push('…');
            if self.text_width(&trial, size, weight) > max_width {
                break;
            }
            out.push(ch);
        }
        if out.is_empty() {
            "…".to_string()
        } else {
            out.push('…');
            out
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        text: &str,
        x: f32,
        cy: f32,
        size: f32,
        weight: Weight,
        color: Rgba,
        align: Align,
    ) -> f32 {
        let px = self.s(size);
        let scale = PxScale::from(px);
        let scaled = font_for(weight).as_scaled(scale);
        let width = self.text_width(text, size, weight) * self.scale;
        let x_px = self.s(x);
        let start = match align {
            Align::Left => x_px,
            Align::Center => x_px - width / 2.0,
            Align::Right => x_px - width,
        };
        let baseline = self.s(cy) + (scaled.ascent() + scaled.descent()) / 2.0;
        let pw = self.pix.width() as i32;
        let ph = self.pix.height() as i32;
        let data = self.pix.data_mut();
        let mut caret = start;
        let mut prev = None;
        for ch in text.chars() {
            let id = scaled.glyph_id(ch);
            if let Some(p) = prev {
                caret += scaled.kern(p, id);
            }
            let glyph = id.with_scale_and_position(scale, point(caret, baseline));
            if let Some(outline) = scaled.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                let ox = bounds.min.x.round() as i32;
                let oy = bounds.min.y.round() as i32;
                outline.draw(|gx, gy, cov| {
                    let px_i = ox + gx as i32;
                    let py_i = oy + gy as i32;
                    if px_i < 0 || py_i < 0 || px_i >= pw || py_i >= ph {
                        return;
                    }
                    let idx = ((py_i as u32 * pw as u32 + px_i as u32) * 4) as usize;
                    let a = (cov.clamp(0.0, 1.0)) * (color.3 as f32 / 255.0);
                    if a <= 0.0 {
                        return;
                    }
                    let inv = 1.0 - a;
                    data[idx] = (color.0 as f32 * a + data[idx] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    data[idx + 1] = (color.1 as f32 * a + data[idx + 1] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    data[idx + 2] = (color.2 as f32 * a + data[idx + 2] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    data[idx + 3] = (color.3 as f32 * a + data[idx + 3] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                });
            }
            caret += scaled.h_advance(id);
            prev = Some(id);
        }
        width / self.scale
    }
}

/// Registers a window class if it has not been registered yet.
pub fn register_class(
    name: PCWSTR,
    wndproc: windows::Win32::UI::WindowsAndMessaging::WNDPROC,
    cursor: bool,
    icon: Option<HICON>,
) -> Result<(), String> {
    unsafe {
        let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let hcursor = if cursor {
            LoadCursorW(None, IDC_ARROW).unwrap_or_default()
        } else {
            Default::default()
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: WNDCLASS_STYLES(0x0002 | 0x0001), // CS_VREDRAW | CS_HREDRAW
            lpfnWndProc: wndproc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance.into(),
            hIcon: icon.unwrap_or_default(),
            hCursor: hcursor,
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: name,
            hIconSm: icon.unwrap_or_default(),
        };
        RegisterClassExW(&wc);
        Ok(())
    }
}

/// Copies the rendered pixmap into the window during WM_PAINT.
pub fn present_window(hwnd: HWND, pix: &Pixmap, cache: &mut Option<(i32, i32, Dib)>) {
    let w = pix.width() as i32;
    let h = pix.height() as i32;
    if w < 1 || h < 1 {
        return;
    }
    let needs_new = match cache {
        Some((cw, ch, _)) => *cw != w || *ch != h,
        None => true,
    };
    if needs_new {
        match Dib::new(w, h) {
            Ok(d) => *cache = Some((w, h, d)),
            Err(_) => return,
        }
    }
    let Some((_, _, dib)) = cache.as_mut() else {
        return;
    };
    let src = pix.data();
    let dst = unsafe { std::slice::from_raw_parts_mut(dib.bits, (w * h * 4) as usize) };
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = s[3] as u32;
        // All regular windows are opaque; blend onto the dark background just in case.
        let inv = 255 - a;
        d[0] = ((s[2] as u32 + 18 * inv / 255) as u8).min(255);
        d[1] = ((s[1] as u32 + 19 * inv / 255) as u8).min(255);
        d[2] = ((s[0] as u32 + 24 * inv / 255) as u8).min(255);
        d[3] = 255;
    }
    unsafe {
        let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
        let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
        let _ = BitBlt(hdc, 0, 0, w, h, dib.dc, 0, 0, SRCCOPY);
        let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
    }
}

pub fn window_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

pub fn app_icon() -> HICON {
    let size = unsafe { GetSystemMetrics(SM_CXICON) };
    super::native::load_ico_hicon(ICON_ICO, size).unwrap_or_default()
}

pub fn small_app_icon() -> HICON {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON).max(16) };
    super::native::load_ico_hicon(ICON_ICO, size).unwrap_or_default()
}

pub struct PopupEntry {
    pub text: String,
    pub checked: bool,
    pub enabled: bool,
}

impl PopupEntry {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            checked: false,
            enabled: true,
        }
    }

    pub fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
}

/// Shows a simple popup menu at a screen position and returns the picked index.
pub fn popup_menu(
    owner: HWND,
    screen_x: i32,
    screen_y: i32,
    entries: &[PopupEntry],
) -> Option<usize> {
    unsafe {
        let menu: HMENU = CreatePopupMenu().ok()?;
        for (i, e) in entries.iter().enumerate() {
            if e.text == "-" {
                let _ = AppendMenuW(
                    menu,
                    windows::Win32::UI::WindowsAndMessaging::MF_SEPARATOR,
                    0,
                    PCWSTR::null(),
                );
                continue;
            }
            let mut flags = MF_STRING;
            if e.checked {
                flags |= MF_CHECKED;
            }
            if !e.enabled {
                flags |= MF_GRAYED;
            }
            let escaped = e.text.replace('&', "&&");
            let wide = to_wide(&escaped);
            let _ = AppendMenuW(menu, flags, i + 1, PCWSTR(wide.as_ptr()));
        }
        let _ = SetForegroundWindow(owner);
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0,
            screen_x,
            screen_y,
            owner,
            None,
        );
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        let value = cmd.0 as usize;
        if value >= 1 && value <= entries.len() {
            Some(value - 1)
        } else {
            None
        }
    }
}

pub fn popup_at_cursor(owner: HWND, entries: &[PopupEntry]) -> Option<usize> {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    popup_menu(owner, p.x, p.y, entries)
}

extern "system" fn float_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN
            | windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP
            | windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE
            | windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP => {
                let owner =
                    windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                if owner != 0 {
                    let _ = PostMessageW(
                        HWND(owner as *mut _),
                        WM_FLOAT_INPUT,
                        WPARAM(msg as usize),
                        lparam,
                    );
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// A small borderless, always-on-top window with per-pixel transparency.
pub struct FloatWindow {
    pub hwnd: HWND,
    interactive: bool,
}

impl FloatWindow {
    pub fn new(owner: HWND, interactive: bool) -> Result<Self, String> {
        unsafe {
            register_class(w!("TaketwoFloat"), Some(float_proc), false, None)?;
            let mut ex = windows::Win32::UI::WindowsAndMessaging::WS_EX_LAYERED
                | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOPMOST
                | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW
                | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;
            if !interactive {
                ex |= windows::Win32::UI::WindowsAndMessaging::WS_EX_TRANSPARENT;
            }
            let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let hwnd = CreateWindowExW(
                ex,
                w!("TaketwoFloat"),
                w!("Taketwo"),
                windows::Win32::UI::WindowsAndMessaging::WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                hinstance,
                None,
            )
            .map_err(|e| e.to_string())?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, owner.0 as isize);
            Ok(Self { hwnd, interactive })
        }
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive
    }

    /// Shows the pixmap at logical screen position `(x, y)`; pixmap must already be physical size.
    pub fn show(&self, x: i32, y: i32, pix: &Pixmap) {
        self.draw(x, y, pix);
        unsafe {
            // SetWindowPos is reliable even when the main window is minimized or hidden.
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                pix.width() as i32,
                pix.height() as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub fn draw(&self, x: i32, y: i32, pix: &Pixmap) {
        let w = pix.width() as i32;
        let h = pix.height() as i32;
        if w < 1 || h < 1 {
            return;
        }
        unsafe {
            let screen = GetDC(HWND::default());
            let mem = CreateCompatibleDC(screen);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(mem);
                let _ = ReleaseDC(HWND::default(), screen);
                return;
            };
            if !bits.is_null() {
                let src = pix.data();
                let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
                for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            let dst_pt = POINT { x, y };
            let src_pt = POINT { x: 0, y: 0 };
            let size = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                screen,
                Some(&dst_pt),
                Some(&size),
                mem,
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(HWND::default(), screen);
        }
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for FloatWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Renders a single string into a new pixmap, for small overlays.
pub fn render_label(
    text: &str,
    size: f32,
    weight: Weight,
    color: Rgba,
    pad: f32,
) -> (Pixmap, f32, f32) {
    // Measure with a temporary pixmap.
    let mut probe = Pixmap::new(4, 4).unwrap();
    let ui = Ui::new(&mut probe, 1.0);
    let width = ui.text_width(text, size, weight);
    let w = (width + pad * 2.0).ceil().max(1.0) as u32;
    let h = (size * 1.9 + pad * 2.0).ceil().max(1.0) as u32;
    let mut pix = Pixmap::new(w, h).unwrap();
    let mut ui = Ui::new(&mut pix, 1.0);
    ui.rect(
        0.0,
        0.0,
        w as f32,
        h as f32,
        h as f32 / 2.0,
        (18, 19, 24, 235),
    );
    ui.text(
        text,
        w as f32 / 2.0,
        h as f32 / 2.0,
        size,
        weight,
        color,
        Align::Center,
    );
    (pix, w as f32, h as f32)
}
