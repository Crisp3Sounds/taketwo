//! Software renderer for scenes. Draws each visible source of a `Scene` into an opaque
//! BGRA frame. This is the reference implementation; the recorder can use it directly
//! or as a fallback when the GPU compositor is not available.

use std::fs::File;

use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, PathBuilder, Pixmap, PixmapPaint, Rect as SkRect,
    Transform,
};

use crate::core::compose::fit_box;
use crate::core::scenes::{Scene, SourceKind};

use super::native::Rect;
use super::targets::Targets;
use super::ui::{Align, Ui, Weight};

fn color(c: [u8; 4], opacity: f32) -> Color {
    let a = (c[3] as f32 * opacity.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u8;
    Color::from_rgba8(c[0], c[1], c[2], a)
}

fn bgra_to_pixmap(bgra: &[u8], w: usize, h: usize) -> Option<Pixmap> {
    if w == 0 || h == 0 || bgra.len() < w * h * 4 {
        return None;
    }
    let mut pix = Pixmap::new(w as u32, h as u32)?;
    for (src, dst) in bgra.chunks_exact(4).zip(pix.data_mut().chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
    Some(pix)
}

fn load_png(path: &str) -> Option<Pixmap> {
    let file = File::open(path).ok()?;
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let (w, h) = (info.width as usize, info.height as usize);
    let mut pix = Pixmap::new(w as u32, h as u32)?;
    let data = pix.data_mut();
    match info.color_type {
        png::ColorType::Rgba => {
            for (s, d) in bytes.chunks_exact(4).zip(data.chunks_exact_mut(4)) {
                let a = s[3] as u32;
                d[0] = (s[0] as u32 * a / 255) as u8;
                d[1] = (s[1] as u32 * a / 255) as u8;
                d[2] = (s[2] as u32 * a / 255) as u8;
                d[3] = s[3];
            }
        }
        png::ColorType::Rgb => {
            for (s, d) in bytes.chunks_exact(3).zip(data.chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        png::ColorType::Grayscale => {
            for (&g, d) in bytes.iter().zip(data.chunks_exact_mut(4)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (s, d) in bytes.chunks_exact(2).zip(data.chunks_exact_mut(4)) {
                let a = s[1] as u32;
                let v = (s[0] as u32 * a / 255) as u8;
                d[0] = v;
                d[1] = v;
                d[2] = v;
                d[3] = s[1];
            }
        }
        png::ColorType::Indexed => return None,
    }
    Some(pix)
}

fn weight(w: u16) -> Weight {
    match w {
        0..=499 => Weight::Regular,
        500..=599 => Weight::SemiBold,
        _ => Weight::Bold,
    }
}

fn source_thumbnail(kind: &SourceKind, w: usize, h: usize) -> Option<Vec<u8>> {
    match kind {
        SourceKind::Monitor { number } => {
            let m = Targets::monitors()
                .into_iter()
                .find(|m| m.number == *number)?;
            Targets::thumbnail_rect(m.bounds, w as i32, h as i32)
        }
        SourceKind::Area {
            left,
            top,
            width,
            height,
        } => {
            let area = Rect::new(
                *left,
                *top,
                left.saturating_add_unsigned(*width),
                top.saturating_add_unsigned(*height),
            );
            Targets::thumbnail_rect(area, w as i32, h as i32)
        }
        SourceKind::Window { title, app } => {
            let windows = Targets::windows();
            let found = windows
                .iter()
                .find(|w| w.title == *title && (app.is_empty() || w.app == *app))
                .or_else(|| {
                    windows
                        .iter()
                        .find(|w| !title.is_empty() && w.title.contains(title))
                })
                .or_else(|| windows.iter().find(|w| !app.is_empty() && w.app == *app))?;
            Targets::thumbnail_window(found.handle, w as i32, h as i32)
        }
        _ => None,
    }
}

/// Renders a scene at `width × height` pixels and returns top-down, opaque BGRA.
pub fn render_scene(scene: &Scene, width: usize, height: usize) -> Option<Vec<u8>> {
    if width < 2 || height < 2 {
        return None;
    }
    let (cw, ch) = if scene.width > 0 && scene.height > 0 {
        (scene.width as f32, scene.height as f32)
    } else {
        (width as f32, height as f32)
    };
    let sx = width as f32 / cw;
    let sy = height as f32 / ch;

    let mut canvas = Pixmap::new(width as u32, height as u32)?;
    {
        let bg = scene.background;
        let mut paint = Paint::default();
        paint.set_color_rgba8(bg[0], bg[1], bg[2], bg[3]);
        if let Some(rect) = SkRect::from_xywh(0.0, 0.0, width as f32, height as f32) {
            let path = PathBuilder::from_rect(rect);
            canvas.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    for src in scene.paint_order() {
        let opacity = src.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            continue;
        }
        let x = src.x * sx;
        let y = src.y * sy;
        let w = src.width * sx;
        let h = src.height * sy;
        if w < 1.0 || h < 1.0 {
            continue;
        }
        match &src.kind {
            SourceKind::Color { color: c } => {
                if let Some(rect) = SkRect::from_xywh(x, y, w, h) {
                    let mut paint = Paint::default();
                    paint.set_color(color(*c, opacity));
                    canvas.fill_path(
                        &PathBuilder::from_rect(rect),
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            }
            SourceKind::Image { path } => {
                if let Some(img) = load_png(path) {
                    let (iw, ih) = (img.width() as f32, img.height() as f32);
                    let [fx, fy, fw, fh] = fit_box(iw, ih, w, h);
                    let paint = PixmapPaint {
                        opacity,
                        quality: FilterQuality::Bilinear,
                        ..Default::default()
                    };
                    let ts = Transform::from_row(fw / iw, 0.0, 0.0, fh / ih, x + fx, y + fy);
                    canvas.draw_pixmap(0, 0, img.as_ref(), &paint, ts, None);
                }
            }
            SourceKind::Text {
                text,
                size,
                weight: wt,
                color: tc,
                center,
            } => {
                let mut ui = Ui::new(&mut canvas, 1.0);
                let a = (tc[3] as f32 * opacity).round().clamp(0.0, 255.0) as u8;
                let col = (tc[0], tc[1], tc[2], a);
                let cy = y + h / 2.0;
                if *center {
                    ui.text(
                        text,
                        x + w / 2.0,
                        cy,
                        *size * sy,
                        weight(*wt),
                        col,
                        Align::Center,
                    );
                } else {
                    ui.text(text, x, cy, *size * sy, weight(*wt), col, Align::Left);
                }
            }
            other => {
                let tw = w.round().max(1.0) as usize;
                let th = h.round().max(1.0) as usize;
                if let Some(bgra) = source_thumbnail(other, tw, th) {
                    if let Some(layer) = bgra_to_pixmap(&bgra, tw, th) {
                        let paint = PixmapPaint {
                            opacity,
                            quality: FilterQuality::Bilinear,
                            ..Default::default()
                        };
                        let ts = Transform::from_row(w / tw as f32, 0.0, 0.0, h / th as f32, x, y);
                        canvas.draw_pixmap(0, 0, layer.as_ref(), &paint, ts, None);
                    }
                }
            }
        }
    }

    let mut out = vec![0u8; width * height * 4];
    for (s, d) in canvas.data().chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = 255;
    }
    Some(out)
}

use super::grabbers::Grabber;

/// Live grabber that renders a scene on every tick, so scenes can be recorded or streamed.
pub struct SceneGrabber {
    scene: Scene,
    width: i32,
    height: i32,
    buf: Vec<u8>,
}

impl SceneGrabber {
    pub fn new(scene: Scene) -> Self {
        let (w, h) = if scene.width > 0 && scene.height > 0 {
            (scene.width as i32 & !1, scene.height as i32 & !1)
        } else {
            let r = Targets::union(&Targets::monitors());
            ((r.width().max(2)) & !1, (r.height().max(2)) & !1)
        };
        Self {
            scene,
            width: w.max(2),
            height: h.max(2),
            buf: Vec::new(),
        }
    }
}

impl Grabber for SceneGrabber {
    fn width(&self) -> i32 {
        self.width
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn ended(&self) -> bool {
        false
    }

    fn kind_name(&self) -> &'static str {
        "SceneGrabber"
    }

    fn grab(&mut self, read: &mut dyn FnMut(*const u8, usize, i32, i32)) -> bool {
        match render_scene(&self.scene, self.width as usize, self.height as usize) {
            Some(buf) => {
                self.buf = buf;
                read(
                    self.buf.as_ptr(),
                    self.width as usize * 4,
                    self.width,
                    self.height,
                );
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::scenes::{SceneSource, SourceKind};

    fn color_source(
        name: &str,
        rect: (f32, f32, f32, f32),
        c: [u8; 4],
        opacity: f32,
    ) -> SceneSource {
        SceneSource {
            name: name.into(),
            visible: true,
            x: rect.0,
            y: rect.1,
            width: rect.2,
            height: rect.3,
            opacity,
            z: 0,
            kind: SourceKind::Color { color: c },
        }
    }

    #[test]
    fn renders_background_and_layers_in_order() {
        let mut scene = Scene::new("Test");
        scene.background = [0, 0, 0, 255];
        scene.add_source(color_source(
            "bg",
            (0.0, 0.0, 64.0, 32.0),
            [0, 0, 255, 255],
            1.0,
        ));
        scene.add_source(color_source(
            "box",
            (10.0, 8.0, 20.0, 10.0),
            [255, 0, 0, 255],
            0.5,
        ));
        let out = render_scene(&scene, 64, 32).unwrap();
        assert_eq!(out.len(), 64 * 32 * 4);
        // Top-left is pure blue background (BGRA: B=255, G=0, R=0).
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        // Inside the half-opacity red box: blue ~128, red ~128.
        let p = (12 * 64 + 12) * 4;
        assert!(out[p] >= 126 && out[p] <= 128, "blue {}", out[p]);
        assert!(out[p + 2] >= 126 && out[p + 2] <= 128, "red {}", out[p + 2]);
    }

    #[test]
    fn renders_text_layers() {
        let mut scene = Scene::new("Text");
        scene.background = [0, 0, 0, 255];
        scene.add_source(SceneSource {
            name: "title".into(),
            visible: true,
            x: 0.0,
            y: 0.0,
            width: 160.0,
            height: 48.0,
            opacity: 1.0,
            z: 0,
            kind: SourceKind::Text {
                text: "On air".into(),
                size: 28.0,
                weight: 700,
                color: [255, 255, 255, 255],
                center: true,
            },
        });
        let out = render_scene(&scene, 160, 48).unwrap();
        assert!(
            out.chunks_exact(4)
                .any(|p| p[0] > 100 && p[1] > 100 && p[2] > 100)
        );
    }

    #[test]
    fn hidden_sources_are_skipped_and_bad_sizes_rejected() {
        let mut scene = Scene::new("Hidden");
        scene.background = [0, 255, 0, 255];
        let mut s = color_source("red", (0.0, 0.0, 10.0, 10.0), [255, 0, 0, 255], 1.0);
        s.visible = false;
        scene.add_source(s);
        let out = render_scene(&scene, 16, 8).unwrap();
        assert_eq!(&out[0..4], &[0, 255, 0, 255]);
        assert!(render_scene(&scene, 1, 1).is_none());
    }
}
