//! Turning screen pictures into what video encoders take.

use rayon::prelude::*;
use std::sync::OnceLock;

/// A picture in memory as Windows hands it over: blue, green, red and one unused byte for each pixel.
#[derive(Clone, Copy)]
pub struct Bgra<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

impl Bgra<'_> {
    fn row(&self, y: usize) -> &[[u8; 4]] {
        self.data[y * self.stride..][..self.width * 4].as_chunks().0
    }
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4)
}

fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(threads()).build().expect("threads for pictures"))
}

/// Rows to give each thread, always an even number.
fn band(rows: usize) -> usize {
    if rows < 200 { rows.next_multiple_of(2).max(2) } else { rows.div_ceil(threads()).next_multiple_of(2) }
}

#[inline(always)]
fn luma(src: &[[u8; 4]], dst: &mut [u8]) {
    for (d, p) in dst.iter_mut().zip(src) {
        let p = u32::from_le_bytes(*p);
        *d = (((p & 0xFF) * 16 + ((p >> 8) & 0xFF) * 157 + ((p >> 16) & 0xFF) * 47 + 16 * 256 + 128) >> 8) as u8;
    }
}

#[inline(always)]
fn chroma(a: &[[u8; 4]], b: &[[u8; 4]], uv: &mut [u8]) {
    for ((d, p), q) in uv.as_chunks_mut::<2>().0.iter_mut().zip(a.as_chunks::<2>().0).zip(b.as_chunks::<2>().0) {
        let sum = |c: usize| i32::from(p[0][c]) + i32::from(p[1][c]) + i32::from(q[0][c]) + i32::from(q[1][c]);
        let (b, g, r) = (sum(0), sum(1), sum(2));
        d[0] = ((-26 * r - 86 * g + 112 * b + 512 + 131_072) >> 10) as u8;
        d[1] = ((112 * r - 102 * g - 10 * b + 512 + 131_072) >> 10) as u8;
    }
}

#[inline(always)]
fn two_rows(src: Bgra, y: usize, w: usize, luma_out: &mut [u8], uv: &mut [u8]) {
    let (top, bottom) = luma_out.split_at_mut(w);
    let (a, b) = (&src.row(y)[..w], &src.row(y + 1)[..w]);
    luma(a, top);
    luma(b, bottom);
    chroma(a, b, uv);
}

// The same code compiled for newer processors, where the compiler can do many pixels at a time.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn two_rows_avx2(src: Bgra, y: usize, w: usize, luma_out: &mut [u8], uv: &mut [u8]) {
    two_rows(src, y, w, luma_out, uv);
}

/// BGRA to NV12, BT.709 limited range. `w` and `h` must be even and no larger than the picture.
pub fn bgra_to_nv12(src: Bgra, w: usize, h: usize, dst: &mut [u8]) {
    assert!(w % 2 == 0 && h % 2 == 0 && w <= src.width && h <= src.height && dst.len() == w * h * 3 / 2);
    #[cfg(target_arch = "x86_64")]
    let fast = std::arch::is_x86_feature_detected!("avx2");
    let (y_plane, uv_plane) = dst.split_at_mut(w * h);
    let rows = band(h);
    pool().install(|| {
        y_plane.par_chunks_mut(rows * w).zip(uv_plane.par_chunks_mut(rows / 2 * w)).enumerate().for_each(|(i, (ys, uvs))| {
            for (k, (l, uv)) in ys.chunks_exact_mut(w * 2).zip(uvs.chunks_exact_mut(w)).enumerate() {
                let y = i * rows + k * 2;
                #[cfg(target_arch = "x86_64")]
                if fast {
                    // SAFETY: only reached when this processor has AVX2.
                    unsafe { two_rows_avx2(src, y, w, l, uv) };
                    continue;
                }
                two_rows(src, y, w, l, uv);
            }
        });
    });
}

/// Where a picture of one size lands inside another: how much it is scaled, and the space left and above.
pub fn placement(sw: usize, sh: usize, w: usize, h: usize) -> (f64, usize, usize) {
    let k = (w as f64 / sw as f64).min(h as f64 / sh as f64);
    let side = |v: usize, most: usize| ((v as f64 * k).round() as usize).clamp(1, most);
    (k, (w - side(sw, w)) / 2, (h - side(sh, h)) / 2)
}

/// Scales a picture to fit inside `w` by `h`, keeping its shape, with black bars. Used when a recorded window is resized.
pub fn fit_into(src: Bgra, dst: &mut [u8], w: usize, h: usize) {
    dst.fill(0);
    if src.width == 0 || src.height == 0 {
        return;
    }
    let (_, ox, oy) = placement(src.width, src.height, w, h);
    scale(src, [0.0, 0.0, src.width as f64, src.height as f64], dst, w, (ox, oy, w - 2 * ox, h - 2 * oy));
}

/// Fills `w` by `h` with one part of a picture: left, top, width and height.
pub fn zoom_into(src: Bgra, part: [f64; 4], dst: &mut [u8], w: usize, h: usize) {
    scale(src, part, dst, w, (0, 0, w, h));
}

fn scale(src: Bgra, [px, py, pw, ph]: [f64; 4], dst: &mut [u8], w: usize, (ox, oy, ow, oh): (usize, usize, usize, usize)) {
    let place = |i: usize, start: f64, from: f64, to: usize, most: usize| {
        let f = ((start + (i as f64 + 0.5) * from / to as f64 - 0.5) * 256.0).clamp(0.0, ((most - 1) * 256) as f64) as usize;
        (f >> 8, ((f >> 8) + 1).min(most - 1), (f & 255) as u32)
    };
    let columns: Vec<_> = (0..ow).map(|x| place(x, px, pw, ow, src.width)).collect();
    pool().install(|| {
        dst[oy * w * 4..][..oh * w * 4].par_chunks_mut(w * 4).enumerate().for_each(|(y, line)| {
            let (y0, y1, wy) = place(y, py, ph, oh, src.height);
            let (r0, r1) = (src.row(y0), src.row(y1));
            for (o, &(x0, x1, wx)) in line[ox * 4..].as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                for c in 0..3 {
                    let mix = |r: &[[u8; 4]]| u32::from(r[x0][c]) * (256 - wx) + u32::from(r[x1][c]) * wx;
                    o[c] = ((mix(r0) * (256 - wy) + mix(r1) * wy + 32_768) >> 16) as u8;
                }
            }
        });
    });
}

/// An NV12 picture that simple shapes can be painted onto.
pub struct Nv12<'a> {
    data: &'a mut [u8],
    w: usize,
    h: usize,
}

pub type Rgb = [u8; 3];

impl<'a> Nv12<'a> {
    pub fn new(data: &'a mut [u8], w: usize, h: usize) -> Self {
        assert!(data.len() == w * h * 3 / 2);
        Self { data, w, h }
    }

    /// Paints `color` over an area, as strongly as `cover` says for each point (0 to 1).
    pub fn paint(&mut self, [left, top, right, bottom]: [f64; 4], color: Rgb, cover: impl Fn(f64, f64) -> f64) {
        let edge = |v: f64, most: usize| v.clamp(0.0, most as f64) as usize;
        let (x0, x1) = (edge(left.floor(), self.w) & !1, edge(right.ceil() + 1.0, self.w) & !1);
        let (y0, y1) = (edge(top.floor(), self.h) & !1, edge(bottom.ceil() + 1.0, self.h) & !1);
        let [r, g, b] = color.map(f64::from);
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let (y, u, v) = (16.0 + l * 219.0 / 255.0, 128.0 + (b - l) / 1.8556 * 224.0 / 255.0, 128.0 + (r - l) / 1.5748 * 224.0 / 255.0);
        let mix = |old: &mut u8, new: f64, a: f64| *old = (f64::from(*old) + (new - f64::from(*old)) * a + 0.5) as u8;
        let (luma, chroma) = self.data.split_at_mut(self.w * self.h);
        for row in (y0..y1).step_by(2) {
            for x in (x0..x1).step_by(2) {
                let mut sum = 0.0;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let a = cover((x + dx) as f64 + 0.5, (row + dy) as f64 + 0.5).clamp(0.0, 1.0);
                    if a > 0.0 {
                        mix(&mut luma[(row + dy) * self.w + x + dx], y, a);
                        sum += a;
                    }
                }
                if sum > 0.0 {
                    let at = row / 2 * self.w + x;
                    mix(&mut chroma[at], u, sum / 4.0);
                    mix(&mut chroma[at + 1], v, sum / 4.0);
                }
            }
        }
    }

    /// A ring, or a filled circle when `thick` is at least the radius.
    pub fn ring(&mut self, x: f64, y: f64, radius: f64, thick: f64, color: Rgb, strength: f64) {
        self.paint([x - radius - 1.0, y - radius - 1.0, x + radius + 1.0, y + radius + 1.0], color, |px, py| {
            let d = (px - x).hypot(py - y);
            (radius - d + 0.5).clamp(0.0, 1.0) * (d - (radius - thick) + 0.5).clamp(0.0, 1.0) * strength
        });
    }

    pub fn rounded(&mut self, [x, y, w, h]: [f64; 4], corner: f64, color: Rgb, strength: f64) {
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        self.paint([x, y, x + w, y + h], color, |px, py| {
            let (dx, dy) = (((px - cx).abs() - w / 2.0 + corner).max(0.0), ((py - cy).abs() - h / 2.0 + corner).max(0.0));
            (corner - dx.hypot(dy) + 0.5).clamp(0.0, 1.0) * strength
        });
    }

    /// Paints a shape given as one strength for each pixel, such as text.
    pub fn stamp(&mut self, x: f64, y: f64, shape: &Shape, color: Rgb, strength: f64) {
        let (x, y) = (x.round(), y.round());
        self.paint([x, y, x + shape.width as f64, y + shape.height as f64], color, |px, py| {
            let (sx, sy) = (px - x, py - y);
            if sx < 0.0 || sy < 0.0 || sx >= shape.width as f64 || sy >= shape.height as f64 {
                return 0.0;
            }
            f64::from(shape.cover[sy as usize * shape.width + sx as usize]) / 255.0 * strength
        });
    }
}

#[derive(Default, Clone, Debug)]
pub struct Shape {
    pub width: usize,
    pub height: usize,
    pub cover: Vec<u8>,
}
