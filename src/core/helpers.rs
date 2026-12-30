//! Things that help people follow a tutorial: rings around clicks, shortcuts written on screen, and zooming in.

use super::pixels::{Nv12, Shape};

const RIPPLE: f64 = 0.45;
const CAPTION: f64 = 1.6;
const FADE: f64 = 0.25;
const ZOOM: f64 = 2.0;
const GLIDE: f64 = 0.45;

const LEFT: [u8; 3] = [255, 196, 0];
const OTHER: [u8; 3] = [86, 156, 255];

struct Click {
    at: f64,
    x: f64,
    y: f64,
    main: bool,
}

/// All positions are in pixels of the picture before zooming; all times are in seconds.
#[derive(Default)]
pub struct Helpers {
    now: f64,
    clicks: Vec<Click>,
    held: Option<(f64, f64, bool)>,
    caption: Option<(f64, Shape)>,
    zoomed: bool,
    /// How far into the zoom, 0 to 1.
    depth: f64,
    centre: Option<(f64, f64)>,
}

fn smooth(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

impl Helpers {
    pub fn click(&mut self, x: f64, y: f64, main: bool) {
        self.clicks.push(Click { at: self.now, x, y, main });
    }

    pub fn caption(&mut self, text: Shape) {
        self.caption = Some((self.now, text));
    }

    pub fn toggle_zoom(&mut self) {
        self.zoomed = !self.zoomed;
    }

    pub fn zoomed(&self) -> bool {
        self.zoomed
    }

    /// Moves everything on to `now`. `held` is the button being held down. Returns whether the picture has to be drawn again.
    pub fn step(&mut self, now: f64, cursor: (f64, f64), held: Option<bool>, (w, h): (usize, usize)) -> bool {
        let dt = (now - self.now).clamp(0.0, 0.1);
        let before = self.busy();
        let was = (self.held, self.centre);
        self.now = now;
        self.clicks.retain(|c| now - c.at < RIPPLE);
        if self.caption.as_ref().is_some_and(|c| now - c.0 >= CAPTION) {
            self.caption = None;
        }
        self.held = held.map(|main| (cursor.0, cursor.1, main));
        self.depth = (self.depth + if self.zoomed { dt } else { -dt } / GLIDE).clamp(0.0, 1.0);
        if self.depth == 0.0 {
            self.centre = None;
        } else {
            // The view drifts after the cursor only once it nears the edge, so small movements don't rock the picture.
            let (cx, cy) = self.centre.unwrap_or(cursor);
            let follow = |c: f64, at: f64, size: usize| {
                let room = size as f64 / ZOOM * 0.25;
                let wanted = if (at - c).abs() > room { at - room * (at - c).signum() } else { c };
                let half = size as f64 / ZOOM / 2.0;
                (c + (wanted - c) * (1.0 - (-dt * 7.0).exp())).clamp(half, size as f64 - half)
            };
            let next = (follow(cx, cursor.0, w), follow(cy, cursor.1, h));
            // Movements too small to see would only cost work.
            if self.centre.is_none_or(|c| (c.0 - next.0).hypot(c.1 - next.1) > 0.2) {
                self.centre = Some(next);
            }
        }
        before || self.busy() || was != (self.held, self.centre)
    }

    /// True while something is moving or fading.
    fn busy(&self) -> bool {
        !self.clicks.is_empty() || self.caption.is_some() || (self.depth > 0.0 && self.depth < 1.0)
    }

    /// The part of the picture to show, or None for all of it.
    pub fn view(&self, (w, h): (usize, usize)) -> Option<[f64; 4]> {
        let (cx, cy) = self.centre?;
        let (w, h) = (w as f64, h as f64);
        let k = 1.0 + (ZOOM - 1.0) * smooth(self.depth);
        let (vw, vh) = (w / k, h / k);
        Some([(cx - vw / 2.0).clamp(0.0, w - vw), (cy - vh / 2.0).clamp(0.0, h - vh), vw, vh])
    }

    pub fn paint(&self, out: &mut Nv12, (w, h): (usize, usize)) {
        let [vx, vy, vw, _] = self.view((w, h)).unwrap_or([0.0, 0.0, w as f64, h as f64]);
        let k = w as f64 / vw;
        let unit = h.min(w) as f64 / 1080.0;
        let place = |x: f64, y: f64| ((x - vx) * k, (y - vy) * k);
        let color = |main: bool| if main { LEFT } else { OTHER };
        if let Some((x, y, main)) = self.held {
            let (x, y) = place(x, y);
            out.ring(x, y, 22.0 * unit, 99.0, color(main), 0.45);
        }
        for c in &self.clicks {
            let t = (self.now - c.at) / RIPPLE;
            let (x, y) = place(c.x, c.y);
            out.ring(x, y, (18.0 + 34.0 * (1.0 - (1.0 - t).powi(2))) * unit, 5.0 * unit.max(0.6), color(c.main), (1.0 - t) * 0.95);
        }
        if let Some((at, text)) = &self.caption {
            let age = self.now - at;
            let strength = (age / 0.06).min((CAPTION - age) / FADE).clamp(0.0, 1.0);
            let (tw, th) = (text.width as f64, text.height as f64);
            let pad = th * 0.45;
            let (bw, bh) = (tw + pad * 2.4, th + pad);
            let (x, y) = ((w as f64 - bw) / 2.0, h as f64 - bh - 56.0 * unit);
            out.rounded([x, y, bw, bh], bh * 0.28, [16, 20, 40], strength * 0.86);
            out.stamp(x + pad * 1.2, y + pad / 2.0, text, [255, 255, 255], strength);
        }
    }
}
