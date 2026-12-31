//! Software layer compositing primitives for scenes (BGRA, top-down, straight alpha input
//! blended into an opaque BGRA canvas). The GPU path mirrors these rules.

/// Returns `(x, y, w, h)` of a `sw × sh` image aspect-fitted and centred inside `bw × bh`.
pub fn fit_box(sw: f32, sh: f32, bw: f32, bh: f32) -> [f32; 4] {
    if sw <= 0.0 || sh <= 0.0 || bw <= 0.0 || bh <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let k = (bw / sw).min(bh / sh);
    let w = (sw * k).min(bw);
    let h = (sh * k).min(bh);
    [(bw - w) * 0.5, (bh - h) * 0.5, w, h]
}

#[inline]
fn blend_px(dst: &mut [u8], sa: f32, sr: u8, sg: u8, sb: u8) {
    let inv = 1.0 - sa;
    dst[0] = (sb as f32 * sa + dst[0] as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[1] = (sg as f32 * sa + dst[1] as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[2] = (sr as f32 * sa + dst[2] as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[3] = 255;
}

/// Alpha-blends a solid BGRA colour rectangle onto an opaque BGRA canvas.
#[allow(clippy::too_many_arguments)]
pub fn fill_rect(
    dst: &mut [u8],
    stride: usize,
    dw: usize,
    dh: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: [u8; 4],
) {
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x.saturating_add(w).max(0) as usize).min(dw);
    let y1 = (y.saturating_add(h).max(0) as usize).min(dh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let a = color[3] as f32 / 255.0;
    for py in y0..y1 {
        let row = py * stride;
        for px in x0..x1 {
            let o = row + px * 4;
            if o + 4 > dst.len() {
                break;
            }
            blend_px(&mut dst[o..o + 4], a, color[2], color[1], color[0]);
        }
    }
}

/// Nearest-neighbour scales a BGRA source (straight alpha) into a destination box and blends it.
#[allow(clippy::too_many_arguments)]
pub fn draw_layer(
    dst: &mut [u8],
    stride: usize,
    dw: usize,
    dh: usize,
    src: &[u8],
    src_w: usize,
    src_h: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
) {
    if src_w == 0 || src_h == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let opacity = opacity.clamp(0.0, 1.0);
    let x0 = x.floor().max(0.0) as usize;
    let y0 = y.floor().max(0.0) as usize;
    let x1 = ((x + w).ceil().max(0.0) as usize).min(dw);
    let y1 = ((y + h).ceil().max(0.0) as usize).min(dh);
    if x0 >= x1 || y0 >= y1 || src.len() < src_w * src_h * 4 {
        return;
    }
    for py in y0..y1 {
        let v = (((py as f32 + 0.5 - y) / h) * src_h as f32) as isize;
        let sy = v.clamp(0, src_h as isize - 1) as usize;
        for px in x0..x1 {
            let u = (((px as f32 + 0.5 - x) / w) * src_w as f32) as isize;
            let sx = u.clamp(0, src_w as isize - 1) as usize;
            let so = (sy * src_w + sx) * 4;
            let o = py * stride + px * 4;
            if o + 4 > dst.len() {
                break;
            }
            let a = src[so + 3] as f32 / 255.0 * opacity;
            if a <= 0.0 {
                continue;
            }
            blend_px(&mut dst[o..o + 4], a, src[so + 2], src[so + 1], src[so]);
        }
    }
}

/// Linear cross-fade between two equally sized BGRA frames (`t` 0 = a, 1 = b).
pub fn crossfade(a: &[u8], b: &[u8], t: f32) -> Vec<u8> {
    let t = t.clamp(0.0, 1.0);
    let n = a.len().min(b.len());
    let mut out = Vec::with_capacity(n);
    if n % 4 == 0 {
        for (pa, pb) in a[..n].chunks_exact(4).zip(b[..n].chunks_exact(4)) {
            for c in 0..3 {
                out.push((pa[c] as f32 * (1.0 - t) + pb[c] as f32 * t).round() as u8);
            }
            out.push(255);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfade_interpolates_frames() {
        let a = vec![0u8, 0, 0, 255, 100, 100, 100, 255];
        let b = vec![200u8, 100, 50, 255, 0, 0, 0, 255];
        let mid = crossfade(&a, &b, 0.5);
        assert_eq!(mid.len(), 8);
        assert_eq!(&mid[0..4], &[100, 50, 25, 255]);
        assert_eq!(&mid[4..8], &[50, 50, 50, 255]);
        assert_eq!(crossfade(&a, &b, 0.0), a);
        assert_eq!(crossfade(&a, &b, 1.0), b);
    }

    #[test]
    fn fit_box_letterboxes_and_pillarboxes() {
        assert_eq!(fit_box(100.0, 50.0, 50.0, 50.0), [0.0, 12.5, 50.0, 25.0]);
        assert_eq!(fit_box(50.0, 100.0, 100.0, 100.0), [25.0, 0.0, 50.0, 100.0]);
        assert_eq!(fit_box(0.0, 10.0, 10.0, 10.0), [0.0; 4]);
    }

    #[test]
    fn fill_rect_blends_and_clips() {
        let mut dst = vec![0u8; 4 * 4 * 4];
        fill_rect(&mut dst, 16, 4, 4, -1, -1, 3, 3, [255, 0, 0, 255]); // red, clipped to 2x2 at origin
        assert_eq!(&dst[0..4], &[255, 0, 0, 255]);
        assert_eq!(&dst[(16 + 4)..(16 + 8)], &[255, 0, 0, 255]);
        assert_eq!(&dst[8..12], &[0, 0, 0, 0]); // untouched
        fill_rect(&mut dst, 16, 4, 4, 0, 0, 1, 1, [0, 0, 255, 128]); // half blue over red
        assert!(dst[0] >= 127 && dst[0] <= 128 && dst[2] >= 127);
    }

    #[test]
    fn draw_layer_scales_and_respects_opacity() {
        let mut src = vec![0u8; 2 * 2 * 4];
        for px in src.chunks_exact_mut(4) {
            px[0] = 0;
            px[1] = 200;
            px[2] = 0;
            px[3] = 255;
        }
        let mut dst = vec![0u8; 8 * 8 * 4];
        draw_layer(&mut dst, 32, 8, 8, &src, 2, 2, 0.0, 0.0, 8.0, 8.0, 1.0);
        assert_eq!(&dst[0..4], &[0, 200, 0, 255]);
        assert_eq!(
            &dst[(7 * 32 + 7 * 4)..(7 * 32 + 7 * 4 + 4)],
            &[0, 200, 0, 255]
        );
        let mut dst2 = vec![0u8; 8 * 8 * 4];
        draw_layer(&mut dst2, 32, 8, 8, &src, 2, 2, 0.0, 0.0, 8.0, 8.0, 0.0);
        assert_eq!(&dst2[0..4], &[0, 0, 0, 0]);
        // transparent pixels leave the destination alone
        let clear = vec![0u8; 4];
        draw_layer(&mut dst2, 32, 8, 8, &clear, 1, 1, 0.0, 0.0, 8.0, 8.0, 1.0);
        assert_eq!(&dst2[0..4], &[0, 0, 0, 0]);
    }
}
