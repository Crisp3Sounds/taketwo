use std::sync::mpsc;

use tiny_skia::Pixmap;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, SW_SHOW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, WINDOW_EX_STYLE, WM_CAPTURECHANGED,
    WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCDESTROY, WM_PAINT, WM_PASTE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::core::presets::{self, Preset};

use super::app::{AppEvent, BoolSetting, Source};
use super::grabbers::CaptureTarget;
use super::native::{Dib, Rect, to_wide};
use super::screenshot::capture_desktop_gdi;
use super::targets::MonitorTarget;
use super::ui::{Align, Ui, Weight, present_window, register_class};

const W: f32 = 720.0;
const H: f32 = 464.0;
const LIST_TOP: f32 = 80.0;
const ROW_H: f32 = 42.0;
const ROW_BOX_H: f32 = 38.0;
const MAX_ROWS: usize = 8;

const PANEL: (u8, u8, u8, u8) = (18, 20, 27, 215);
const TEXT: (u8, u8, u8, u8) = (241, 243, 248, 255);
const MUTED: (u8, u8, u8, u8) = (150, 155, 170, 255);
const DIM: (u8, u8, u8, u8) = (108, 112, 128, 255);
const ACCENT: (u8, u8, u8, u8) = (255, 90, 95, 255);

#[derive(Clone, Debug)]
pub enum PaletteAction {
    EditStreamKey,
    ToggleRecord,
    TogglePause,
    GoLive,
    ScreenshotCurrent,
    ScreenshotArea,
    PickArea,
    SetSource(Source),
    SetFormat(String),
    SetFps(i32),
    SetQuality(usize),
    SetCountdown(u32),
    ToggleBool(BoolSetting),
    CycleStreamService,
    CycleStreamBitrate,
    CycleStreamResolution,
    ToggleStreamLocal,
    CycleSceneTransition,
    CycleSystemGain,
    CycleMicGain,
    CycleSystemOffset,
    CycleMicOffset,
    OpenFolder,
    CheckUpdates,
    ShowMain,
    Quit,
    RunBang(String),
    SetScene(String),
    RecordScene,
    OcrLastScreenshot,
    OcrCurrentScreen,
    MusicPause,
    MusicResume,
    MusicNext,
    MusicPrev,
    LoadProfile(String),
    Noop,
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub title: String,
    pub subtitle: String,
    pub category: String,
    pub keywords: String,
    pub action: PaletteAction,
}

impl PaletteItem {
    pub fn new(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        category: impl Into<String>,
        keywords: impl Into<String>,
        action: PaletteAction,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            category: category.into(),
            keywords: keywords.into(),
            action,
        }
    }
}

#[derive(Clone)]
struct Entry {
    title: String,
    subtitle: String,
    category: String,
    action: PaletteAction,
}

struct PaletteState {
    bg: Pixmap,
    out: Pixmap,
    cache: Option<(i32, i32, Dib)>,
    scale: f32,
    items: Vec<PaletteItem>,
    presets: Vec<Preset>,
    query: String,
    edit: Edit,
    first: usize,
    sel: usize,
    tx: mpsc::Sender<AppEvent>,
}

fn key_prompt(query: &str) -> bool {
    query
        .split_whitespace()
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("!key"))
}

fn display_query(query: &str) -> String {
    if key_prompt(query) && query.split_whitespace().nth(1).is_some() {
        "!key ••••••••".into()
    } else {
        query.to_owned()
    }
}

// Byte offsets always fall on UTF-8 boundaries. Keep the key prefix outside
// the editable range so deleting it cannot expose the secret as plain text.
#[derive(Default)]
struct Edit {
    anchor: usize,
    caret: usize,
    dragging: bool,
    stops: Vec<(usize, f32)>,
}

fn start_of_value(q: &str) -> usize {
    if key_prompt(q) {
        let end = q.len() - q.trim_start().len() + 4;
        if q.len() > end {
            return end + q[end..].chars().next().unwrap().len_utf8();
        }
    }
    0
}

impl Edit {
    fn at(pos: usize) -> Self {
        Self {
            anchor: pos,
            caret: pos,
            ..Self::default()
        }
    }
    fn select(&mut self, pos: usize, extend: bool) {
        self.caret = pos;
        if !extend {
            self.anchor = pos;
        }
    }
    fn range(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    fn replace(&mut self, q: &mut String, text: &str) -> bool {
        let range = self.range();
        let mut next = q.clone();
        next.replace_range(range.clone(), text);
        let limit = if key_prompt(&next) { 4096 } else { 180 };
        if next.chars().count() > limit
            || (key_prompt(&next) && next.split_whitespace().count() > 2)
        {
            return false;
        }
        self.select((range.start + text.len()).max(start_of_value(&next)), false);
        *q = next;
        true
    }
    fn paste(&mut self, q: &mut String, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() || text.contains(char::is_control) {
            return false;
        }
        if q.trim().eq_ignore_ascii_case("!key")
            && self.caret == q.len()
            && self.range().is_empty()
            && !q.ends_with(' ')
        {
            return self.replace(q, &format!(" {text}"));
        }
        self.replace(q, text)
    }
    fn select_all(&mut self, q: &str) {
        self.anchor = start_of_value(q);
        self.caret = q.len();
    }

    fn navigate(&mut self, q: &mut String, vk: u16, shift: bool) {
        let start = start_of_value(q);
        if start != 0 && start == q.len() && vk == VK_BACK.0 {
            q.clear();
            *self = Self::default();
            return;
        }
        let left = q[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
            .max(start);
        let right = self.caret + q[self.caret..].chars().next().map_or(0, char::len_utf8);
        let range = self.range();
        if vk == VK_BACK.0 || vk == VK_DELETE.0 {
            if range.is_empty() {
                self.anchor = if vk == VK_BACK.0 { left } else { right };
            }
            self.replace(q, "");
            return;
        }
        let collapse = !shift && !range.is_empty();
        let pos = if vk == VK_HOME.0 {
            start
        } else if vk == VK_END.0 {
            q.len()
        } else if vk == VK_LEFT.0 {
            if collapse { range.start } else { left }
        } else if collapse {
            range.end
        } else {
            right
        };
        self.select(pos, shift);
    }

    fn point(&mut self, q: &str, x: f32, extend: bool) {
        let pos = self
            .stops
            .iter()
            .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
            .map_or(q.len(), |s| s.0);
        if q.is_char_boundary(pos) {
            self.select(pos.max(start_of_value(q)), extend);
        }
    }

    fn draw(&mut self, ui: &mut Ui<'_>, q: &str) {
        let start = start_of_value(q);
        let mut visible = String::new();
        let mut left = self.caret;
        let width = |s: &str| ui.text_width(s, 16., Weight::SemiBold);
        let glyph = |i: usize, ch: char| if start > 0 && i >= start { '•' } else { ch };
        for (i, ch) in q[..self.caret].char_indices().rev() {
            visible.insert(0, glyph(i, ch));
            if width(&visible) > W - 88. {
                visible.remove(0);
                break;
            }
            left = i;
        }
        let mut cx = 56. + width(&visible);
        let mut a = 56.;
        self.stops.clear();
        self.stops.push((left, 56.));
        visible.clear();
        for (offset, ch) in q[left..].char_indices() {
            let i = left + offset;
            visible.push(glyph(i, ch));
            let x = 56. + width(&visible);
            if x > W - 88. + 56. {
                visible.pop();
                break;
            }
            let end = i + ch.len_utf8();
            self.stops.push((end, x));
            if end <= self.anchor {
                a = x;
            }
            if end == self.caret {
                cx = x;
            }
        }
        if a != cx {
            ui.rect(cx.min(a), 24., (cx - a).abs(), 28., 3., (74, 105, 215, 210));
        }
        if q.is_empty() {
            ui.text(
                "Search settings and actions, or type !rec / !live",
                60.,
                38.,
                16.,
                Weight::Regular,
                DIM,
                Align::Left,
            );
        } else {
            ui.text(&visible, 56., 38., 16., Weight::SemiBold, TEXT, Align::Left);
        }
        ui.rect(cx, 27., 2., 22., 1., ACCENT);
    }
}

impl PaletteState {
    fn entries(&self) -> Vec<Entry> {
        let q = self.query.trim();
        if q.starts_with('!') {
            let mut out = Vec::new();
            let ql = q.to_ascii_lowercase();
            match presets::describe_bang(q, &self.presets) {
                Ok(preview) => out.push(Entry {
                    title: display_query(q),
                    subtitle: preview,
                    category: "Run".to_string(),
                    action: PaletteAction::RunBang(q.to_string()),
                }),
                Err(e) => {
                    if ql.split_whitespace().count() == 1 {
                        out.push(Entry {
                            title: q.to_string(),
                            subtitle: e,
                            category: "Hint".to_string(),
                            action: PaletteAction::Noop,
                        });
                    }
                }
            }
            for p in &self.presets {
                let pl = p.name.to_ascii_lowercase();
                if pl != ql && pl.contains(&ql) {
                    let desc = presets::describe_bang(&p.name, &self.presets)
                        .unwrap_or_else(|_| "Saved preset".to_string());
                    out.push(Entry {
                        title: p.name.clone(),
                        subtitle: desc,
                        category: "Preset".to_string(),
                        action: PaletteAction::RunBang(p.name.clone()),
                    });
                }
            }

            return out;
        }

        let tokens: Vec<String> = q
            .to_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect();
        let mut matched: Vec<(u8, Entry)> = Vec::new();
        for it in &self.items {
            let hay = format!(
                "{} {} {} {}",
                it.title, it.subtitle, it.category, it.keywords
            )
            .to_lowercase();
            if tokens.iter().all(|t| hay.contains(t)) {
                let tl = it.title.to_lowercase();
                let score = if tokens.is_empty() {
                    0
                } else if tl.starts_with(&q.to_lowercase()) {
                    0
                } else if tl.contains(&q.to_lowercase()) {
                    1
                } else {
                    2
                };
                matched.push((
                    score,
                    Entry {
                        title: it.title.clone(),
                        subtitle: it.subtitle.clone(),
                        category: it.category.clone(),
                        action: it.action.clone(),
                    },
                ));
            }
        }
        matched.sort_by_key(|(s, _)| *s);
        let mut out: Vec<Entry> = matched.into_iter().map(|(_, e)| e).collect();
        for p in &self.presets {
            let name_l = p.name.to_lowercase();
            let hay = format!("{} preset bang", name_l);
            if tokens.iter().all(|t| hay.contains(t)) && !out.iter().any(|e| e.title == p.name) {
                let desc = presets::describe_bang(&p.name, &self.presets)
                    .unwrap_or_else(|_| "Saved preset".to_string());
                out.push(Entry {
                    title: p.name.clone(),
                    subtitle: desc,
                    category: "Preset".to_string(),
                    action: PaletteAction::RunBang(p.name.clone()),
                });
            }
        }

        out
    }

    fn on_query_changed(&mut self) {
        self.first = 0;
        self.sel = 0;
    }

    fn move_sel(&mut self, delta: i32) {
        let len = self.entries().len();
        if len == 0 {
            self.sel = 0;
            return;
        }
        let cur = self.sel.min(len - 1) as i32;
        self.sel = (cur + delta).rem_euclid(len as i32) as usize;
    }

    fn activate(&mut self, hwnd: HWND, entries: &[Entry]) {
        if let Some(e) = entries.get(self.sel.min(entries.len().saturating_sub(1))) {
            if matches!(e.action, PaletteAction::EditStreamKey)
                || self.query.trim().eq_ignore_ascii_case("!key")
            {
                self.query = "!key ".into();
                self.edit = Edit::at(self.query.len());
                self.on_query_changed();
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return;
            }
            if !matches!(e.action, PaletteAction::Noop) {
                let _ = self.tx.send(AppEvent::PaletteAction(e.action.clone()));
            }
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    fn render(&mut self, hwnd: HWND) {
        let entries = self.entries();
        if self.sel >= entries.len() {
            self.sel = entries.len().saturating_sub(1);
        }
        self.first = self
            .first
            .min(self.sel)
            .max((self.sel + 1).saturating_sub(MAX_ROWS))
            .min(entries.len().saturating_sub(MAX_ROWS));
        if self.out.width() != self.bg.width() || self.out.height() != self.bg.height() {
            return;
        }
        self.out.data_mut().copy_from_slice(self.bg.data());
        let scale = self.scale;
        {
            let mut ui = Ui::new(&mut self.out, scale);
            ui.rect(10.0, 10.0, W - 20.0, H - 20.0, 20.0, PANEL);
            ui.frame(
                10.0,
                10.0,
                W - 20.0,
                H - 20.0,
                20.0,
                (255, 255, 255, 26),
                1.0,
            );

            // Search icon
            ui.ring(38.0, 38.0, 6.5, MUTED, 2.0);
            ui.line(43.0, 43.0, 48.0, 48.0, MUTED, 2.2);

            self.edit.draw(&mut ui, &self.query);
            ui.line(22.0, 68.0, W - 22.0, 68.0, (255, 255, 255, 22), 1.0);

            if entries.is_empty() {
                ui.text(
                    "No matching settings or commands.",
                    W / 2.0,
                    200.0,
                    13.0,
                    Weight::Regular,
                    MUTED,
                    Align::Center,
                );
            } else {
                for (i, e) in entries.iter().skip(self.first).take(MAX_ROWS).enumerate() {
                    let y = LIST_TOP + i as f32 * ROW_H;
                    let selected = i + self.first == self.sel;
                    if selected {
                        ui.rect(20.0, y, W - 40.0, ROW_BOX_H, 10.0, (255, 90, 95, 40));
                        ui.frame(20.0, y, W - 40.0, ROW_BOX_H, 10.0, (255, 90, 95, 150), 1.0);
                        ui.rect(20.0, y + 8.0, 3.0, ROW_BOX_H - 16.0, 1.5, ACCENT);
                    } else {
                        ui.rect(20.0, y, W - 40.0, ROW_BOX_H, 10.0, (255, 255, 255, 10));
                    }
                    let title = ui.fit(&e.title, 13.0, Weight::SemiBold, 590.0);
                    ui.text(
                        &title,
                        36.0,
                        y + 12.0,
                        13.0,
                        Weight::SemiBold,
                        TEXT,
                        Align::Left,
                    );
                    let subtitle = ui.fit(&e.subtitle, 10.5, Weight::Regular, 620.0);
                    ui.text(
                        &subtitle,
                        36.0,
                        y + 27.0,
                        10.5,
                        Weight::Regular,
                        MUTED,
                        Align::Left,
                    );
                    ui.text(
                        &e.category,
                        W - 34.0,
                        y + 19.0,
                        10.0,
                        Weight::SemiBold,
                        MUTED,
                        Align::Right,
                    );
                }
            }

            ui.text(
                "↑↓ move   Enter run   Esc close",
                26.0,
                H - 27.0,
                10.5,
                Weight::Regular,
                MUTED,
                Align::Left,
            );
            ui.text(
                "Try !rec 30s 3440x1440 60fps  ·  !save !clip = !rec 30s  ·  !key <stream key>",
                W - 26.0,
                H - 27.0,
                10.5,
                Weight::Regular,
                DIM,
                Align::Right,
            );
        }
        present_window(hwnd, &self.out, &mut self.cache);
    }
}

fn blur_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize, horizontal: bool) {
    let lines = if horizontal { h } else { w };
    let len = if horizontal { w } else { h };
    if len == 0 || radius == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let win = (radius * 2 + 1) as u32;
    let mut line_in = vec![0u8; len * 4];
    let mut line_out = vec![0u8; len * 4];
    for li in 0..lines {
        for i in 0..len {
            let (sx, sy) = if horizontal { (i, li) } else { (li, i) };
            let si = (sy * w + sx) * 4;
            line_in[i * 4..i * 4 + 4].copy_from_slice(&src[si..si + 4]);
        }
        let mut sum = [0u32; 3];
        for i in -(radius as i32)..=(radius as i32) {
            let ii = i.clamp(0, len as i32 - 1) as usize;
            for c in 0..3 {
                sum[c] += line_in[ii * 4 + c] as u32;
            }
        }
        for i in 0..len {
            for c in 0..3 {
                line_out[i * 4 + c] = (sum[c] / win) as u8;
            }
            line_out[i * 4 + 3] = 255;
            let rem = (i as i32 - radius as i32).clamp(0, len as i32 - 1) as usize;
            let add = (i as i32 + radius as i32 + 1).clamp(0, len as i32 - 1) as usize;
            for c in 0..3 {
                sum[c] = sum[c] - line_in[rem * 4 + c] as u32 + line_in[add * 4 + c] as u32;
            }
        }
        for i in 0..len {
            let (dx, dy) = if horizontal { (i, li) } else { (li, i) };
            let di = (dy * w + dx) * 4;
            dst[di..di + 4].copy_from_slice(&line_out[i * 4..i * 4 + 4]);
        }
    }
}

fn blur_and_tint(pix: &mut Pixmap, radius: usize) {
    let w = pix.width() as usize;
    let h = pix.height() as usize;
    let mut a = pix.data().to_vec();
    let mut b = vec![0u8; a.len()];
    for _ in 0..2 {
        blur_pass(&a, &mut b, w, h, radius, true);
        blur_pass(&b, &mut a, w, h, radius, false);
    }
    for px in a.chunks_exact_mut(4) {
        px[0] = ((px[0] as f32) * 0.42 + 8.0) as u8;
        px[1] = ((px[1] as f32) * 0.42 + 9.0) as u8;
        px[2] = ((px[2] as f32) * 0.42 + 13.0) as u8;
        px[3] = 255;
    }
    pix.data_mut().copy_from_slice(&a);
}

extern "system" fn palette_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PaletteState;
        match msg {
            WM_NCDESTROY => {
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CLOSE => {
                if !ptr.is_null() {
                    let state = &*ptr;
                    let _ = state.tx.send(AppEvent::PaletteDismissed);
                }
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_PAINT => {
                if !ptr.is_null() {
                    (*ptr).render(hwnd);
                } else {
                    let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                    let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                    let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            // TranslateMessage sends Ctrl+V as the SYN control character.
            WM_PASTE | WM_CHAR if msg == WM_PASTE || wparam.0 == 0x16 => {
                if !ptr.is_null() {
                    if let Some(text) = super::native::clipboard_text(hwnd) {
                        let state = &mut *ptr;
                        if state.edit.paste(&mut state.query, &text) {
                            state.on_query_changed();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_CHAR if matches!(wparam.0, 1 | 3 | 24) && !ptr.is_null() => {
                let state = &mut *ptr;
                if wparam.0 == 1 {
                    state.edit.select_all(&state.query);
                } else if !key_prompt(&state.query) && !state.edit.range().is_empty() {
                    let selected = &state.query[state.edit.range()];
                    if super::native::put_text_on_clipboard(hwnd, selected) && wparam.0 == 24 {
                        state.edit.replace(&mut state.query, "");
                        state.on_query_changed();
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_CHAR => {
                if !ptr.is_null() {
                    if let Some(ch) = char::from_u32(wparam.0 as u32) {
                        if !ch.is_control() {
                            let state = &mut *ptr;

                            if state.edit.replace(&mut state.query, &ch.to_string()) {
                                state.on_query_changed();
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if !ptr.is_null() {
                    let state = &mut *ptr;
                    match wparam.0 as u16 {
                        vk if vk == VK_ESCAPE.0 => {
                            let _ = state.tx.send(AppEvent::PaletteDismissed);
                            let _ = DestroyWindow(hwnd);
                        }
                        vk if vk == VK_RETURN.0 => {
                            let entries = state.entries();
                            state.activate(hwnd, &entries);
                        }
                        vk if [VK_BACK, VK_DELETE, VK_HOME, VK_END, VK_LEFT, VK_RIGHT]
                            .iter()
                            .any(|k| k.0 == vk) =>
                        {
                            state.edit.navigate(
                                &mut state.query,
                                vk,
                                GetKeyState(VK_SHIFT.0 as i32) < 0,
                            );
                            if vk == VK_BACK.0 || vk == VK_DELETE.0 {
                                state.on_query_changed();
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        vk if vk == VK_UP.0 => {
                            state.move_sel(-1);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        vk if vk == VK_DOWN.0 => {
                            state.move_sel(1);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL if !ptr.is_null() => {
                let state = &mut *ptr;
                let len = state.entries().len();
                if len > 0 {
                    let delta = if (wparam.0 >> 16) as i16 > 0 { -3 } else { 3 };
                    state.first = state
                        .first
                        .saturating_add_signed(delta)
                        .min(len.saturating_sub(MAX_ROWS));
                    state.sel = state
                        .sel
                        .clamp(state.first, (state.first + MAX_ROWS - 1).min(len - 1));
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED | WM_LBUTTONUP if !ptr.is_null() => {
                if (*ptr).edit.dragging {
                    (*ptr).edit.dragging = false;
                    if msg == WM_LBUTTONUP {
                        let _ = ReleaseCapture();
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_MOUSEMOVE if !ptr.is_null() => {
                let state = &mut *ptr;
                let x = lparam.0 as i16 as f32 / state.scale;
                let y = (lparam.0 >> 16) as i16 as f32 / state.scale;
                let down = msg == WM_LBUTTONDOWN;
                if state.edit.dragging || (down && (10.0..68.0).contains(&y)) {
                    if down {
                        state.edit.dragging = true;
                        let _ = SetCapture(hwnd);
                    }
                    state
                        .edit
                        .point(&state.query, x, !down || GetKeyState(VK_SHIFT.0 as i32) < 0);
                    let _ = InvalidateRect(hwnd, None, false);
                } else if (20.0..W - 20.).contains(&x)
                    && y >= LIST_TOP
                    && (y - LIST_TOP) % ROW_H < ROW_BOX_H
                {
                    let row = ((y - LIST_TOP) / ROW_H) as usize;
                    let idx = state.first + row;
                    if row < MAX_ROWS && (down || idx != state.sel) {
                        let entries = state.entries();
                        if idx < entries.len() {
                            state.sel = idx;
                            if down {
                                state.activate(hwnd, &entries);
                            } else {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Opens the command palette centered on the primary screen over a blurred desktop backdrop.
pub fn open_palette(
    owner: HWND,
    initial: &str,
    monitors: &[MonitorTarget],
    fallback_scale: f32,
    items: Vec<PaletteItem>,
    presets: Vec<Preset>,
    tx: mpsc::Sender<AppEvent>,
) -> Result<HWND, String> {
    let work = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())
        .map(|m| m.work)
        .unwrap_or(Rect::new(0, 0, 1280, 720));
    let scale = if fallback_scale > 0.0 {
        fallback_scale
    } else {
        1.0
    };
    let w = (W * scale).round() as i32;
    let h = (H * scale).round() as i32;
    let x = work.left + (work.width() - w) / 2;
    let y = work.top + ((work.height() - h) as f32 * 0.36).round() as i32;
    let y = y.max(work.top);

    let target = CaptureTarget::part(Rect::new(x, y, x + w, y + h), monitors);
    let mut bg = match capture_desktop_gdi(&target) {
        Ok((bgra, cw, ch)) if cw > 0 && ch > 0 => {
            let mut pix = Pixmap::new(cw as u32, ch as u32)
                .ok_or_else(|| "Not enough memory for the command palette.".to_string())?;
            for (src, dst) in bgra.chunks_exact(4).zip(pix.data_mut().chunks_exact_mut(4)) {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
            pix
        }
        _ => {
            let mut pix = Pixmap::new(w.max(1) as u32, h.max(1) as u32)
                .ok_or_else(|| "Not enough memory for the command palette.".to_string())?;
            pix.fill(tiny_skia::Color::from_rgba8(18, 19, 24, 255));
            pix
        }
    };
    blur_and_tint(&mut bg, ((11.0 * scale).round() as usize).max(4));
    let out = Pixmap::new(bg.width(), bg.height())
        .ok_or_else(|| "Not enough memory for the command palette.".to_string())?;

    let state = Box::new(PaletteState {
        bg,
        out,
        cache: None,
        scale,
        items,
        presets,
        query: initial.to_owned(),
        edit: Edit::at(initial.len()),
        first: 0,
        sel: 0,
        tx,
    });
    let state_ptr = Box::into_raw(state);

    let class = to_wide("TaketwoPalette");
    unsafe {
        register_class(PCWSTR(class.as_ptr()), Some(palette_proc), false, None)?;
        let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let title = to_wide("Taketwo command palette");
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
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
        Ok(hwnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_and_select_all_use_rendered_text_boundaries() {
        let mut pix = Pixmap::new(720, 464).unwrap();
        let mut ui = Ui::new(&mut pix, 1.);
        let mut q = String::from("one two three");
        let mut edit = Edit::at(q.len());
        edit.draw(&mut ui, &q);
        edit.point(&q, edit.stops[7].1, false);
        edit.point(&q, edit.stops[4].1, true);
        assert_eq!(&q[edit.range()], "two");
        assert!(edit.paste(&mut q, "second"));
        assert_eq!(q, "one second three");
        edit.select_all(&q);
        assert!(edit.paste(&mut q, "!key dummy"));
        edit.select_all(&q);
        assert_eq!(&q[edit.range()], "dummy");
        assert!(edit.paste(&mut q, "replacement"));
        assert_eq!(q, "!key replacement");
    }

    #[test]
    fn selection_replaces_unicode_and_protects_key_prefix() {
        let mut q = String::from("aé🎧b");
        let mut edit = Edit::at(q.len());
        edit.navigate(&mut q, VK_LEFT.0, false);
        edit.navigate(&mut q, VK_LEFT.0, true);
        edit.navigate(&mut q, VK_LEFT.0, true);
        assert!(edit.paste(&mut q, "new"));
        assert_eq!(q, "anewb");
        edit.navigate(&mut q, VK_DELETE.0, false);
        assert_eq!(q, "anew");
        let mut q = String::from("!key dummy");
        let mut edit = Edit::at(q.len());
        edit.navigate(&mut q, VK_HOME.0, true);
        assert!(edit.paste(&mut q, "replacement"));
        assert_eq!(q, "!key replacement");
        edit.navigate(&mut q, VK_HOME.0, false);
        edit.navigate(&mut q, VK_BACK.0, false);
        assert_eq!(q, "!key replacement");
    }

    #[test]
    fn pasted_key_round_trips_without_appearing_in_preview() {
        let key = format!("Dummy_AbC-{}+=", "x".repeat(240));
        for prefix in ["!key ", "!KEY"] {
            let mut query = prefix.to_owned();
            assert!(Edit::at(query.len()).paste(&mut query, &format!(" {key}\r\n")));
            assert_eq!(display_query(&query), "!key ••••••••");
            assert!(!presets::describe_bang(&query, &[]).unwrap().contains(&key));
            assert!(matches!(presets::parse_bang(&query, &[]),
                Ok(presets::BangCommand::SetKey(value)) if value == key));
        }
    }

    #[test]
    fn invalid_paste_never_inserts_a_partial_key() {
        let mut query = String::from("!key ");
        for text in ["  ", "one two", "one\n!live", &"x".repeat(4097)] {
            assert!(!Edit::at(query.len()).paste(&mut query, text));
            assert_eq!(query, "!key ");
        }
    }
}
