use std::sync::OnceLock;

use rayon::prelude::*;

fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2);
        let threads = (cores / 2).clamp(1, 4);
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("taketwo-px-{i}"))
            .build()
            .expect("pixel thread pool")
    })
}

fn bands<F>(rows: usize, step: usize, work: F)
where
    F: Fn(usize, usize) + Sync,
{
    let n = pool().current_num_threads();
    let units = rows / step;
    if n <= 1 || rows < 200 || units < n {
        work(0, rows);
        return;
    }
    pool().install(|| {
        (0..n).into_par_iter().for_each(|i| {
            let from = (units * i / n) * step;
            let to = if i == n - 1 {
                rows
            } else {
                (units * (i + 1) / n) * step
            };
            work(from, to);
        });
    });
}

/// BGRA to NV12, BT.709 limited range. Width and height must be even.
///
/// # Safety
/// `src_ptr` must be valid for `h` rows of `w * 4` bytes spaced by `stride` bytes.
pub unsafe fn bgra_to_nv12(src_ptr: *const u8, stride: usize, w: usize, h: usize, dst: &mut [u8]) {
    assert!(
        dst.len() >= w * h * 3 / 2,
        "NV12 destination buffer too small"
    );
    assert!(w % 2 == 0 && h % 2 == 0, "NV12 width/height must be even");

    let src_addr = src_ptr as usize;
    let dst_addr = dst.as_mut_ptr() as usize;
    #[cfg(target_arch = "x86_64")]
    let use_avx2 = std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let use_avx2 = false;

    bands(h, 2, |from, to| unsafe {
        let src = src_addr as *const u8;
        let d = dst_addr as *mut u8;

        for y in from..to {
            let row_src = src.add(y * stride) as *const u32;
            let row_dst = d.add(y * w);
            #[cfg(target_arch = "x86_64")]
            if use_avx2 {
                luma_avx2(row_src, row_dst, w);
                continue;
            }
            let _ = use_avx2;
            luma_scalar(row_src, row_dst, w);
        }

        let mut y = from;
        while y < to {
            let a = src.add(y * stride) as *const u32;
            let b = src.add((y + 1) * stride) as *const u32;
            let uv = d.add(w * h + (y / 2) * w);
            let mut x = 0;
            while x < w {
                let p = *a.add(x);
                let q = *a.add(x + 1);
                let r = *b.add(x);
                let s = *b.add(x + 1);

                let rb =
                    (p & 0x00FF_00FF) + (q & 0x00FF_00FF) + (r & 0x00FF_00FF) + (s & 0x00FF_00FF);
                let g =
                    (((p >> 8) & 0xFF) + ((q >> 8) & 0xFF) + ((r >> 8) & 0xFF) + ((s >> 8) & 0xFF))
                        as i32;
                let bl = (rb & 0xFFFF) as i32;
                let rd = (rb >> 16) as i32;

                *uv.add(x) = ((-26 * rd - 86 * g + 112 * bl + 512 + 131072) >> 10) as u8;
                *uv.add(x + 1) = ((112 * rd - 102 * g - 10 * bl + 512 + 131072) >> 10) as u8;
                x += 2;
            }
            y += 2;
        }
    });
}

#[inline]
unsafe fn luma_scalar(s: *const u32, d: *mut u8, w: usize) {
    unsafe {
        for x in 0..w {
            let p = *s.add(x);
            *d.add(x) = (((p & 0xFF) * 16
                + ((p >> 8) & 0xFF) * 157
                + ((p >> 16) & 0xFF) * 47
                + 16 * 256
                + 128)
                >> 8) as u8;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn luma_avx2(s: *const u32, d: *mut u8, w: usize) {
    use std::arch::x86_64::*;

    unsafe {
        let mask = _mm256_set1_epi32(0xFF);
        let bias = _mm256_set1_epi32(16 * 256 + 128);
        let c_b = _mm256_set1_epi32(16);
        let c_g = _mm256_set1_epi32(157);
        let c_r = _mm256_set1_epi32(47);

        let calc_y = |ptr: *const u32| -> __m256i {
            let v = _mm256_loadu_si256(ptr as *const __m256i);
            let b = _mm256_mullo_epi32(_mm256_and_si256(v, mask), c_b);
            let g = _mm256_mullo_epi32(_mm256_and_si256(_mm256_srli_epi32(v, 8), mask), c_g);
            let r = _mm256_mullo_epi32(_mm256_and_si256(_mm256_srli_epi32(v, 16), mask), c_r);
            let sum = _mm256_add_epi32(_mm256_add_epi32(b, g), _mm256_add_epi32(r, bias));
            _mm256_srli_epi32(sum, 8)
        };

        let mut x = 0;
        while x + 32 <= w {
            let y0 = calc_y(s.add(x));
            let y1 = calc_y(s.add(x + 8));
            let y2 = calc_y(s.add(x + 16));
            let y3 = calc_y(s.add(x + 24));

            // _mm256_packus_epi32 interleaves 128-bit lanes; permute4x64(0xD8) restores sequential order.
            let p01 = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi32(y0, y1));
            let p23 = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi32(y2, y3));
            let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(p01, p23));

            _mm256_storeu_si256(d.add(x) as *mut __m256i, packed);
            x += 32;
        }

        while x < w {
            let p = *s.add(x);
            *d.add(x) = (((p & 0xFF) * 16
                + ((p >> 8) & 0xFF) * 157
                + ((p >> 16) & 0xFF) * 47
                + 16 * 256
                + 128)
                >> 8) as u8;
            x += 1;
        }
    }
}

/// Scales a frame to fit inside the output, keeping its shape, with black bars.
/// Used when a recorded window is resized.
///
/// # Safety
/// `src_ptr` must be valid for `sh` rows of `sw * 4` bytes spaced by `stride` bytes.
pub unsafe fn fit_into(
    src_ptr: *const u8,
    stride: usize,
    sw: usize,
    sh: usize,
    dst: &mut [u8],
    w: usize,
    h: usize,
) {
    assert!(dst.len() >= w * h * 4, "FitInto buffer too small");
    dst[..w * h * 4].fill(0);
    if sw < 1 || sh < 1 || w < 1 || h < 1 {
        return;
    }

    let k = (w as f64 / sw as f64).min(h as f64 / sh as f64);
    let ow = ((sw as f64 * k).round() as usize).clamp(1, w);
    let oh = ((sh as f64 * k).round() as usize).clamp(1, h);
    let ox = (w - ow) / 2;
    let oy = (h - oh) / 2;

    let src_addr = src_ptr as usize;
    let dst_addr = dst.as_mut_ptr() as usize;

    bands(oh, 1, |from, to| unsafe {
        let src = src_addr as *const u8;
        let d = dst_addr as *mut u8;
        let max_fy = ((sh - 1) * 256) as i32;
        let max_fx = ((sw - 1) * 256) as i32;
        let max_x1 = (sw - 1) * 4;

        for y in from..to {
            let fy = ((((y as f64 + 0.5) * sh as f64 / oh as f64 - 0.5) * 256.0) as i32)
                .clamp(0, max_fy) as usize;
            let y0 = fy >> 8;
            let wy = (fy & 255) as u32;
            let y1 = (y0 + 1).min(sh - 1);

            let r0 = src.add(y0 * stride);
            let r1 = src.add(y1 * stride);
            let mut o = d.add(((y + oy) * w + ox) * 4);

            for x in 0..ow {
                let fx = ((((x as f64 + 0.5) * sw as f64 / ow as f64 - 0.5) * 256.0) as i32)
                    .clamp(0, max_fx) as usize;
                let x0 = (fx >> 8) * 4;
                let wx = (fx & 255) as u32;
                let x1 = (x0 + 4).min(max_x1);

                for c in 0..3 {
                    let t = (*r0.add(x0 + c) as u32) * (256 - wx) + (*r0.add(x1 + c) as u32) * wx;
                    let b = (*r1.add(x0 + c) as u32) * (256 - wx) + (*r1.add(x1 + c) as u32) * wx;
                    *o.add(c) = ((t * (256 - wy) + b * wy + 32768) >> 16) as u8;
                }
                *o.add(3) = 255;
                o = o.add(4);
            }
        }
    });
}
