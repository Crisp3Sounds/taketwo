use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use super::grabbers::{CaptureTarget, GdiGrabber, Grabber, WgcGrabber};
use super::log::Log;
use super::native::format_still_stem;

/// One still picture in BGRA order, top-down.
pub struct Still {
    pub bgra: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub path: PathBuf,
}

fn grab_once(grabber: &mut dyn Grabber, timeout: Duration) -> Option<(Vec<u8>, usize, usize)> {
    let start = Instant::now();
    loop {
        let mut out: Option<(Vec<u8>, usize, usize)> = None;
        let got = grabber.grab(&mut |px, stride, w, h| {
            if w <= 0 || h <= 0 {
                return;
            }
            let (w, h) = (w as usize, h as usize);
            let mut buf = vec![0u8; w * h * 4];
            unsafe {
                for y in 0..h {
                    std::ptr::copy_nonoverlapping(
                        px.add(y * stride),
                        buf[y * w * 4..].as_mut_ptr(),
                        w * 4,
                    );
                }
            }
            out = Some((buf, w, h));
        });
        if got && out.is_some() {
            return out;
        }
        if start.elapsed() > timeout {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Captures a single frame using Windows Graphics Capture, falling back to screen copy.
pub fn capture_bgra(
    target: &CaptureTarget,
    cursor: bool,
) -> Result<(Vec<u8>, usize, usize), String> {
    match WgcGrabber::new(target, cursor, 60) {
        Ok(mut g) => {
            if let Some((buf, w, h)) = grab_once(&mut g, Duration::from_millis(2500)) {
                return Ok((buf, w, h));
            }
            Log::write("Screenshot: graphics capture gave no frame, using screen copy");
        }
        Err(e) => {
            Log::write(format!("Screenshot: graphics capture unavailable: {e}"));
        }
    }
    let mut g = GdiGrabber::new(target, cursor)?;
    grab_once(&mut g, Duration::from_millis(1500))
        .ok_or_else(|| "That screen or window could not be captured.".to_string())
}

/// Quickly grabs the desktop with GDI, used as the backdrop for the area picker.
pub fn capture_desktop_gdi(target: &CaptureTarget) -> Result<(Vec<u8>, usize, usize), String> {
    let mut g = GdiGrabber::new(target, false)?;
    grab_once(&mut g, Duration::from_millis(1000))
        .ok_or_else(|| "The screen could not be captured.".to_string())
}

/// Saves BGRA pixels as a PNG file.
pub fn save_bgra_png(path: &Path, bgra: &[u8], w: usize, h: usize) -> Result<(), String> {
    let file = File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    let mut rgba = vec![0u8; w * h * 4];
    for (src, dst) in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
    writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// The first free `stem.ext` inside `folder`, adding " (2)", " (3)" and so on.
pub fn unique_output(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut candidate = folder.join(format!("{stem}{ext}"));
    let mut n = 2;
    while candidate.exists() {
        candidate = folder.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    candidate
}

/// Captures the target and writes it to the chosen folder as a PNG.
pub fn take_screenshot(
    target: &CaptureTarget,
    cursor: bool,
    folder: &Path,
) -> Result<Still, String> {
    fs::create_dir_all(folder).map_err(|e| format!("Could not make the output folder: {e}"))?;
    let (bgra, width, height) = capture_bgra(target, cursor)?;
    let stem = format_still_stem("Screenshot");
    let path = unique_output(folder, &stem, ".png");
    save_bgra_png(&path, &bgra, width, height)?;
    Ok(Still {
        bgra,
        width,
        height,
        path,
    })
}
