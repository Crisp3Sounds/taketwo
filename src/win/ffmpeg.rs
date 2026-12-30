use super::{Problem, Result, log};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use taketwo_core::formats::{self, Format, Hide};

pub const CPU_ENCODER: &str = "libx264";
static PACKED: &[u8] = include_bytes!("../../Assets/ffmpeg.br");

pub fn home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| ".".into())).join("Taketwo"))
}

pub fn session() -> PathBuf {
    home().join("session")
}

/// Unpacks the bundled FFmpeg the first time the app runs.
pub fn path() -> Result<PathBuf> {
    static READY: Mutex<Option<PathBuf>> = Mutex::new(None);
    let mut ready = READY.lock().unwrap();
    if let Some(p) = &*ready {
        return Ok(p.clone());
    }
    let bin = home().join("bin");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(session())?;
    let exe = bin.join("ffmpeg-9.0.2.exe");
    if !exe.exists() {
        let temp = bin.join(format!("ffmpeg-9.0.2.exe.{}", std::process::id()));
        let mut plain = brotli_decompressor::Decompressor::new(PACKED, 1 << 16);
        std::io::copy(&mut plain, &mut fs::File::create(&temp)?)?;
        fs::rename(&temp, &exe)?;
    }
    Ok(ready.insert(exe).clone())
}

/// A running FFmpeg. What it complains about is collected in the background.
pub struct Run {
    pub child: Child,
    errors: Option<JoinHandle<String>>,
}

impl Run {
    pub fn start(args: &[String], read_output: bool) -> Result<Self> {
        const NO_WINDOW: u32 = 0x0800_0000;
        let out = if read_output { Stdio::piped() } else { Stdio::null() };
        let mut child = Command::new(path()?)
            .args(args)
            .current_dir(session())
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(Stdio::piped())
            .creation_flags(NO_WINDOW)
            .spawn()
            .map_err(|e| Problem(format!("The video encoder could not start: {e}")))?;
        let mut pipe = child.stderr.take().expect("piped");
        let errors = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = pipe.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        });
        Ok(Self { child, errors: Some(errors) })
    }

    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Waits for the end, or stops it when that takes too long. True when it finished without a problem.
    pub fn finish(&mut self, patience: Duration) -> bool {
        let end = Instant::now() + patience;
        while !self.exited() {
            if Instant::now() > end {
                let _ = self.child.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.child.wait().is_ok_and(|s| s.success())
    }

    pub fn errors(&mut self) -> String {
        self.errors.take().and_then(|t| t.join().ok()).unwrap_or_default()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if !self.exited() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn args<const N: usize>(a: [&str; N]) -> Vec<String> {
    a.map(String::from).to_vec()
}

pub fn last_line(text: &str) -> Option<String> {
    text.lines().map(str::trim).rfind(|l| !l.is_empty()).map(String::from)
}

static ENCODER: Mutex<Option<&'static str>> = Mutex::new(None);

/// The graphics card's H.264 encoder if it really works on this PC, otherwise the CPU one.
pub fn best_encoder() -> &'static str {
    let mut known = ENCODER.lock().unwrap();
    *known.get_or_insert_with(|| {
        let works = |name: &&str| {
            let mut a = args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=60:d=0.2,format=nv12"]);
            a.extend(formats::encoder(name, 1, 60));
            a.extend(args(["-f", "null", "-"]));
            Run::start(&a, false).is_ok_and(|mut r| r.finish(Duration::from_secs(8)) && r.errors().trim().is_empty())
        };
        ["h264_nvenc", "h264_amf", "h264_qsv"].into_iter().find(works).unwrap_or(CPU_ENCODER)
    })
}

pub fn distrust_hardware() {
    *ENCODER.lock().unwrap() = Some(CPU_ENCODER);
}

pub enum Ended {
    Cancelled,
    Failed(Problem),
}

impl<E: Into<Problem>> From<E> for Ended {
    fn from(e: E) -> Self {
        Self::Failed(e.into())
    }
}

/// Makes a file in another format from a recording, reporting progress from 0 to 1.
pub fn export(master: &Path, output: &Path, format: &Format, tracks: usize, seconds: f64, progress: &dyn Fn(f64), cancel: &AtomicBool) -> Result<(), Ended> {
    let name = output.file_stem().unwrap_or_default().to_string_lossy();
    let partial = output.with_file_name(format!(".{name}.partial{}", format.ext));
    let palette = session().join("palette.png");
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let runs = formats::export(&text(master), &text(&partial), format.id, tracks, &text(&palette));
    let count = runs.len() as f64;
    let done = (|| {
        for (n, run) in runs.iter().enumerate() {
            follow(run, seconds, &|p| progress((n as f64 + p) / count), cancel, &format!("The {} file could not be made.", format.name))?;
        }
        fs::rename(&partial, output)?;
        Ok(())
    })();
    let _ = fs::remove_file(&partial);
    let _ = fs::remove_file(&palette);
    done
}

pub fn follow(run: &[String], seconds: f64, progress: &dyn Fn(f64), cancel: &AtomicBool, failure: &str) -> Result<(), Ended> {
    let mut ff = Run::start(run, true)?;
    let out = ff.child.stdout.take().expect("piped");
    // FFmpeg reports about twice a second, which is also how soon a cancel is noticed.
    for line in BufReader::new(out).lines().map_while(Result::ok) {
        if cancel.load(Ordering::Relaxed) {
            let _ = ff.child.kill();
        }
        if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok())
            && us > 0.0
            && seconds > 0.0
        {
            progress((us / 1e6 / seconds).min(1.0));
        }
    }
    let good = ff.finish(Duration::from_secs(60));
    if cancel.load(Ordering::Relaxed) {
        return Err(Ended::Cancelled);
    }
    if good { Ok(()) } else { Err(Problem(last_line(&ff.errors()).unwrap_or_else(|| failure.into())).into()) }
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The first picture of a recording, small enough for the finished page.
pub fn still(master: &Path) -> Option<Picture> {
    let a = args([
        "-hide_banner", "-loglevel", "error", "-nostdin", "-i", &master.to_string_lossy(), "-frames:v", "1", "-vf",
        "scale=920:420:force_original_aspect_ratio=decrease,format=rgba", "-f", "image2pipe", "-c:v", "pam", "pipe:1",
    ]);
    let mut r = Run::start(&a, true).ok()?;
    let mut data = Vec::new();
    r.child.stdout.take()?.read_to_end(&mut data).ok()?;
    const END: &[u8] = b"ENDHDR\n";
    let head = data.windows(END.len()).position(|w| w == END)? + END.len();
    let text = std::str::from_utf8(&data[..head]).ok()?;
    let number = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.trim().parse::<u32>().ok());
    let (width, height) = (number("WIDTH")?, number("HEIGHT")?);
    let rgba = data.split_off(head);
    (rgba.len() == width as usize * height as usize * 4).then_some(Picture { width, height, rgba })
}

/// What FFmpeg says about a file: length, picture size, frame rate and sound tracks.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    pub seconds: f64,
    pub size: (usize, usize),
    pub fps: f64,
    pub tracks: usize,
}

/// Reads through a whole recording, which also works for one that was cut off.
pub fn measure(file: &Path) -> Option<Facts> {
    let a = args(["-hide_banner", "-nostdin", "-i", &file.to_string_lossy(), "-map", "0:v", "-c", "copy", "-f", "null", "-"]);
    let mut r = Run::start(&a, false).inspect_err(|e| log::write(format_args!("Measure: {e}"))).ok()?;
    r.finish(Duration::from_secs(120));
    let info = r.errors();
    let time = info.rsplit("time=").next()?.split_whitespace().next()?;
    let mut parts = time.split(':').map(|p| p.parse::<f64>().ok());
    let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
    let input = info.split("Output #").next()?;
    let video = input.lines().find(|l| l.contains("Video:"))?;
    let size = video.split([' ', ',']).find_map(|w| {
        let (a, b) = w.split_once('x')?;
        Some((a.parse().ok().filter(|&v| v > 1)?, b.parse().ok()?))
    })?;
    let fps = video.split(", ").find_map(|w| w.strip_suffix(" fps")?.trim().parse().ok()).unwrap_or(60.0);
    Some(Facts { seconds: h * 3600.0 + m * 60.0 + s, size, fps, tracks: input.lines().filter(|l| l.contains("Audio:")).count() })
}

/// Saves a recording as an MP4 no bigger than `bytes`.
#[allow(clippy::too_many_arguments)]
pub fn fit(master: &Path, output: &Path, bytes: u64, facts: Facts, progress: &dyn Fn(f64), cancel: &AtomicBool) -> Result<(), Ended> {
    let Facts { seconds, size, fps, tracks } = facts;
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let partial = output.with_file_name(format!(".{}.partial.mp4", output.file_stem().unwrap_or_default().to_string_lossy()));
    let small = || fs::metadata(&partial).is_ok_and(|m| m.len() <= bytes);
    let notes = session().join("fit");
    let failure = "The smaller video could not be made.";
    let done = (|| {
        // Often it already fits, and then nothing has to be lost. The sound shrinks when saving, the picture doesn't.
        let sound = (seconds * 192_000.0 * tracks as f64) as u64;
        if fs::metadata(master)?.len().saturating_sub(sound) <= bytes {
            for run in formats::export(&text(master), &text(&partial), "mp4", tracks.min(1), "") {
                follow(&run, seconds, &|_| {}, cancel, failure)?;
            }
        }
        let mut aim = bytes;
        for _ in 0..4 {
            if small() {
                break;
            }
            let plan = formats::plan(aim, seconds, size, fps, tracks > 0).ok_or("It's too long to fit in that size. Trim it, or pick a bigger size.")?;
            log::write(format_args!("Fitting {seconds:.1}s into {bytes} bytes: {plan:?}"));
            for (n, run) in formats::fit(&text(master), &text(&partial), &plan, &text(&notes)).iter().enumerate() {
                follow(run, seconds, &|p| progress((n as f64 + p) / 2.0), cancel, failure)?;
            }
            let got = fs::metadata(&partial)?.len();
            aim = (aim as f64 * (bytes as f64 / got as f64).min(1.0) * 0.97) as u64;
        }
        if !small() {
            return Err("It couldn't be made that small. Trim it, or pick a bigger size.".into());
        }
        fs::rename(&partial, output)?;
        Ok(())
    })();
    let _ = fs::remove_file(&partial);
    for end in ["-0.log", "-0.log.mbtree"] {
        let _ = fs::remove_file(session().join(format!("fit{end}")));
    }
    done
}

/// Cuts and hides parts of a recording, as a new master.
pub fn edit(master: &Path, output: &Path, (from, length): (f64, f64), hides: &[Hide], facts: Facts, progress: &dyn Fn(f64), cancel: &AtomicBool) -> Result<(), Ended> {
    let sizes = 256..=4096;
    let encoder = if sizes.contains(&facts.size.0) && sizes.contains(&facts.size.1) { best_encoder() } else { CPU_ENCODER };
    let run = |encoder| {
        let a = formats::edit(&master.to_string_lossy(), &output.to_string_lossy(), from, length, hides, facts.size, facts.fps, encoder, facts.tracks);
        follow(&a, length, progress, cancel, "The edited video could not be made.")
    };
    let mut done = run(encoder);
    if let Err(Ended::Failed(e)) = &done
        && encoder != CPU_ENCODER
    {
        log::write(format_args!("Editing with {encoder} failed, using the CPU encoder: {e}"));
        done = run(CPU_ENCODER);
    }
    if done.is_err() {
        let _ = fs::remove_file(output);
    }
    done
}
