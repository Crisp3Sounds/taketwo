use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::core::formats::{FfmpegArgs, Format};

use super::log::{home_dir, session_dir};
use super::native::CREATE_NO_WINDOW_FLAG;

#[cfg(feature = "bundle-ffmpeg")]
static FFMPEG_BR: &[u8] = include_bytes!("../../Assets/ffmpeg.br");

static PATH_CACHE: Mutex<Option<PathBuf>> = Mutex::new(None);
static ENCODER_CACHE: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug)]
pub enum ExportError {
    Cancelled,
    Failed(String),
}

pub struct Ffmpeg;

impl Ffmpeg {
    /// Unpacks the bundled FFmpeg the first time the app runs.
    pub fn path() -> Result<PathBuf, String> {
        let mut guard = PATH_CACHE.lock().unwrap();
        if let Some(p) = guard.as_ref() {
            return Ok(p.clone());
        }

        let bin = home_dir().join("bin");
        let _ = fs::create_dir_all(&bin);
        let _ = fs::create_dir_all(session_dir());
        let exe = bin.join("ffmpeg-9.0.2.exe");

        if !exe.exists() {
            #[cfg(feature = "bundle-ffmpeg")]
            {
                let temp = bin.join(format!("ffmpeg-9.0.2.exe.{}", std::process::id()));
                {
                    let mut decompressor = brotli::Decompressor::new(FFMPEG_BR, 1 << 20);
                    let mut out =
                        File::create(&temp).map_err(|e| format!("Could not unpack FFmpeg: {e}"))?;
                    std::io::copy(&mut decompressor, &mut out)
                        .map_err(|e| format!("Could not decompress FFmpeg: {e}"))?;
                }
                let _ = fs::remove_file(&exe);
                fs::rename(&temp, &exe)
                    .map_err(|e| format!("Could not finalize FFmpeg unpack: {e}"))?;
            }
            #[cfg(not(feature = "bundle-ffmpeg"))]
            {
                // Fallback to system ffmpeg on PATH during unbundled dev/test builds
                let p = PathBuf::from("ffmpeg");
                *guard = Some(p.clone());
                return Ok(p);
            }
        }

        *guard = Some(exe.clone());
        Ok(exe)
    }

    pub fn start<I, S>(args: I, read_output: bool) -> Result<Child, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let exe = Self::path()?;
        let _ = fs::create_dir_all(session_dir());
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .current_dir(session_dir())
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(if read_output {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        cmd.spawn()
            .map_err(|_| "The video encoder could not start.".to_string())
    }

    /// The graphics card's H.264 encoder if it really works on this PC, otherwise the CPU one.
    pub fn best_encoder() -> String {
        {
            let guard = ENCODER_CACHE.lock().unwrap();
            if let Some(enc) = guard.as_ref() {
                return enc.clone();
            }
        }
        let detected = Self::detect_encoder();
        let mut guard = ENCODER_CACHE.lock().unwrap();
        if let Some(enc) = guard.as_ref() {
            return enc.clone();
        }
        *guard = Some(detected.clone());
        detected
    }

    pub fn distrust_hardware() {
        let mut guard = ENCODER_CACHE.lock().unwrap();
        *guard = Some("libx264".to_string());
    }

    fn detect_encoder() -> String {
        for name in ["h264_nvenc", "h264_amf", "h264_qsv"] {
            let mut args = vec![
                "-hide_banner".to_string(),
                "-loglevel".to_string(),
                "error".to_string(),
                "-nostdin".to_string(),
                "-f".to_string(),
                "lavfi".to_string(),
                "-i".to_string(),
                "testsrc2=s=1280x720:r=60:d=0.2,format=nv12".to_string(),
            ];
            args.extend(FfmpegArgs::encoder(name, 1, 60));
            args.push("-f".to_string());
            args.push("null".to_string());
            args.push("-".to_string());

            let Ok(mut child) = Self::start(&args, false) else {
                continue;
            };
            let mut stderr = child.stderr.take();
            let err_thread = std::thread::spawn(move || {
                let mut s = String::new();
                if let Some(mut r) = stderr.take() {
                    let _ = r.read_to_string(&mut s);
                }
                s
            });

            let deadline = Instant::now() + Duration::from_secs(8);
            let mut code = None;
            while Instant::now() < deadline {
                if let Ok(Some(status)) = child.try_wait() {
                    code = status.code();
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            if code.is_none() {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            }
            let err_text = err_thread.join().unwrap_or_default();
            if code == Some(0) && err_text.trim().is_empty() {
                return name.to_string();
            }
        }
        "libx264".to_string()
    }

    pub fn export(
        master: &Path,
        output: &Path,
        format: Format,
        audio: bool,
        seconds: f64,
        mut progress: impl FnMut(f64),
        cancel: &Arc<AtomicBool>,
    ) -> Result<(), ExportError> {
        let parent = output.parent().unwrap_or_else(|| Path::new("."));
        let stem = output
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Recording".to_string());
        let partial = parent.join(format!(".{stem}.partial{}", format.ext));
        let palette = session_dir().join("palette.png");

        struct Cleanup<'a>(&'a Path, &'a Path);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0);
                let _ = fs::remove_file(self.1);
            }
        }
        let _cleanup = Cleanup(&partial, &palette);

        let runs = FfmpegArgs::export(
            &master.to_string_lossy(),
            &partial.to_string_lossy(),
            format.id,
            audio,
            &palette.to_string_lossy(),
        )
        .map_err(ExportError::Failed)?;

        let total_runs = runs.len() as f64;
        for (n, run_args) in runs.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(ExportError::Cancelled);
            }
            let mut child = Self::start(run_args, true).map_err(ExportError::Failed)?;
            let stdout = child.stdout.take();
            let mut stderr = child.stderr.take();

            let err_thread = std::thread::spawn(move || {
                let mut s = String::new();
                if let Some(mut r) = stderr.take() {
                    let _ = r.read_to_string(&mut s);
                }
                s
            });

            // Watch cancellation while reading -progress lines from stdout
            let cancel_flag = Arc::clone(cancel);
            let done_flag = Arc::new(AtomicBool::new(false));
            let done_watch = Arc::clone(&done_flag);
            let pid = child.id();
            std::thread::spawn(move || {
                while !done_watch.load(Ordering::Relaxed) {
                    if cancel_flag.load(Ordering::Relaxed) {
                        kill_pid(pid);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            });

            if let Some(out) = stdout {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    if cancel.load(Ordering::Relaxed) {
                        let _ = child.kill();
                        break;
                    }
                    if let Some(rest) = line.strip_prefix("out_time_us=") {
                        if let Ok(us) = rest.trim().parse::<i64>() {
                            if us > 0 && seconds > 0.0 {
                                let part = (us as f64 / 1e6 / seconds).min(1.0);
                                let total = ((n as f64 + part) / total_runs).min(1.0);
                                progress(total);
                            }
                        }
                    }
                }
            }

            let status = child.wait().ok();
            done_flag.store(true, Ordering::Relaxed);
            let err_text = err_thread.join().unwrap_or_default();

            if cancel.load(Ordering::Relaxed) {
                return Err(ExportError::Cancelled);
            }
            if status.and_then(|s| s.code()) != Some(0) {
                let msg = Self::last_line(&err_text)
                    .unwrap_or_else(|| format!("The {} file could not be made.", format.name));
                return Err(ExportError::Failed(msg));
            }
        }

        let _ = fs::remove_file(output);
        fs::rename(&partial, output).map_err(|e| ExportError::Failed(e.to_string()))?;
        Ok(())
    }

    /// Extracts frame 1 of the master file as a scaled BGRA image `(bgra, width, height)`.
    pub fn still_bgra(master: &Path) -> Option<(Vec<u8>, u32, u32)> {
        let png_path = session_dir().join("still.png");
        let _ = fs::remove_file(&png_path);
        let master_s = master.to_string_lossy().into_owned();
        let png_s = png_path.to_string_lossy().into_owned();
        let mut child = Self::start(
            [
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-y",
                "-i",
                &master_s,
                "-frames:v",
                "1",
                "-vf",
                "scale=920:420:force_original_aspect_ratio=decrease",
                &png_s,
            ],
            false,
        )
        .ok()?;
        let mut stderr = child.stderr.take();
        std::thread::spawn(move || {
            let mut s = Vec::new();
            if let Some(mut r) = stderr.take() {
                let _ = r.read_to_end(&mut s);
            }
        });
        let status = child.wait().ok()?;
        if !status.success() {
            return None;
        }
        decode_png_to_bgra(&png_path)
    }

    /// Probes an interrupted `.nut` or `.mkv` session file for `(seconds, has_audio)`.
    pub fn probe_session_file(file: &Path) -> Option<(f64, bool)> {
        let path_s = file.to_string_lossy().into_owned();
        let mut child = Self::start(
            [
                "-hide_banner",
                "-nostdin",
                "-i",
                &path_s,
                "-map",
                "0:v",
                "-c",
                "copy",
                "-f",
                "null",
                "-",
            ],
            false,
        )
        .ok()?;
        let mut info = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut info);
        }
        let _ = child.wait();
        let seconds = parse_last_ffmpeg_time(&info)?;
        if seconds <= 0.0 {
            return None;
        }
        let has_audio = info.contains("Audio:");
        Some((seconds, has_audio))
    }

    pub fn last_line(text: &str) -> Option<String> {
        text.lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .map(String::from)
    }
}

fn kill_pid(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

fn parse_last_ffmpeg_time(info: &str) -> Option<f64> {
    let mut last = None;
    let mut rest = info;
    while let Some(idx) = rest.find("time=") {
        rest = &rest[idx + 5..];
        // Format: HH:MM:SS.dd
        let token: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ':' || *c == '.')
            .collect();
        let parts: Vec<&str> = token.split(':').collect();
        if parts.len() == 3 {
            if let (Ok(h), Ok(m), Ok(s)) = (
                parts[0].parse::<f64>(),
                parts[1].parse::<f64>(),
                parts[2].parse::<f64>(),
            ) {
                last = Some(h * 3600.0 + m * 60.0 + s);
            }
        }
    }
    last
}

fn decode_png_to_bgra(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let file = File::open(path).ok()?;
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let w = info.width;
    let h = info.height;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    match info.color_type {
        png::ColorType::Rgba => {
            for (src, dst) in bytes.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
        }
        png::ColorType::Rgb => {
            for (src, dst) in bytes.chunks_exact(3).zip(bgra.chunks_exact_mut(4)) {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
        }
        png::ColorType::Grayscale => {
            for (&g, dst) in bytes.iter().zip(bgra.chunks_exact_mut(4)) {
                dst[0] = g;
                dst[1] = g;
                dst[2] = g;
                dst[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (src, dst) in bytes.chunks_exact(2).zip(bgra.chunks_exact_mut(4)) {
                dst[0] = src[0];
                dst[1] = src[0];
                dst[2] = src[0];
                dst[3] = 255;
            }
        }
        png::ColorType::Indexed => return None,
    }
    Some((bgra, w, h))
}
