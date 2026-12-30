//! Shows single pictures from a recording and plays parts of it with sound, for the editor.

use super::{
    Result,
    ffmpeg::{Run, args},
    log,
};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Media::Audio::*,
    System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
};

const RATE: f64 = 30.0;

pub enum Shown {
    /// A picture, and the time it belongs to while playing.
    Picture(Vec<u8>, Option<f64>),
    Stopped,
}

type Show = Arc<dyn Fn(Shown) + Send + Sync>;

#[derive(Default)]
struct Shared {
    wanted: Mutex<(Option<f64>, bool)>,
    /// Goes up whenever playing starts or stops, which ends whatever was playing before.
    turn: AtomicU64,
    playing: AtomicBool,
}

pub struct Player {
    file: PathBuf,
    sound: bool,
    size: (usize, usize),
    show: Show,
    s: Arc<Shared>,
}

fn time(s: f64) -> String {
    format!("{:.3}", s.max(0.0))
}

/// One picture as red, green, blue and alpha, or None when there is none at that time.
pub fn picture(file: &Path, at: f64, (w, h): (usize, usize), exact: bool) -> Option<Vec<u8>> {
    let mut a = args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    if !exact {
        a.push("-noaccurate_seek".into());
    }
    let size = format!("scale={w}:{h}:flags=bicubic,format=rgba");
    a.extend(args(["-ss", &time(at), "-i", &file.to_string_lossy(), "-map", "0:v:0", "-frames:v", "1", "-vf", &size, "-f", "rawvideo", "pipe:1"]));
    let mut r = Run::start(&a, true).ok()?;
    let mut px = vec![0; w * h * 4];
    r.child.stdout.take()?.read_exact(&mut px).ok()?;
    Some(px)
}

impl Player {
    pub fn new(file: PathBuf, sound: bool, size: (usize, usize), show: impl Fn(Shown) + Send + Sync + 'static) -> Self {
        Self { file, sound, size, show: Arc::new(show), s: Arc::default() }
    }

    pub fn playing(&self) -> bool {
        self.s.playing.load(Ordering::Relaxed)
    }

    /// Shows the picture at a time. While dragging, only the newest request matters.
    pub fn seek(&self, at: f64) {
        {
            let mut w = self.s.wanted.lock().unwrap();
            w.0 = Some(at);
            if w.1 {
                return;
            }
            w.1 = true;
        }
        let (s, file, size, show) = (self.s.clone(), self.file.clone(), self.size, self.show.clone());
        std::thread::spawn(move || {
            loop {
                let at = {
                    let mut w = s.wanted.lock().unwrap();
                    let Some(at) = w.0.take() else {
                        w.1 = false;
                        return;
                    };
                    at
                };
                if let Some(px) = picture(&file, at, size, true)
                    && !s.playing.load(Ordering::Relaxed)
                {
                    show(Shown::Picture(px, None));
                }
            }
        });
    }

    pub fn stop(&self) {
        self.s.turn.fetch_add(1, Ordering::SeqCst);
        self.s.playing.store(false, Ordering::Relaxed);
    }

    pub fn play(&self, from: f64, to: f64) {
        let turn = self.s.turn.fetch_add(1, Ordering::SeqCst) + 1;
        self.s.playing.store(true, Ordering::Relaxed);
        let (s, file, size, show, sound) = (self.s.clone(), self.file.clone(), self.size, self.show.clone(), self.sound);
        std::thread::spawn(move || {
            let over = || s.turn.load(Ordering::SeqCst) != turn;
            if let Err(e) = run(&file, (from, to), size, sound, &*show, &over) {
                log::write(format_args!("Play: {e}"));
            }
            if !over() {
                s.playing.store(false, Ordering::Relaxed);
                show(Shown::Stopped);
            }
        });
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
        self.s.wanted.lock().unwrap().0 = None;
    }
}

fn run(file: &Path, (from, to): (f64, f64), (w, h): (usize, usize), sound: bool, show: &dyn Fn(Shown), over: &dyn Fn() -> bool) -> Result<()> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let file = file.to_string_lossy();
    let start = |rest: &[&str]| {
        let mut a = args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &time(from), "-i", &file, "-t", &time(to - from)]);
        a.extend(rest.iter().map(|s| s.to_string()));
        a.push("pipe:1".into());
        Run::start(&a, true)
    };
    let shape = format!("fps={RATE},scale={w}:{h}:flags=fast_bilinear,format=rgba");
    let mut video = start(&["-map", "0:v:0", "-vf", &shape, "-f", "rawvideo"])?;
    let mut pictures = video.child.stdout.take().ok_or("no pictures")?;
    let mut speaker = None;
    if sound {
        let open = || -> Result<_> {
            let mut r = start(&["-map", "0:a:0", "-ar", "48000", "-ac", "2", "-f", "s16le"])?;
            let samples = r.child.stdout.take().ok_or("no sound")?;
            Ok((Speaker::open()?, r, samples))
        };
        speaker = open().inspect_err(|e| log::write(format_args!("Preview sound: {e}"))).ok();
    }
    let ended = AtomicBool::new(false);
    let go = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let mut clock: Option<Instant> = None;
        let delay = if let Some((out, _keep, mut samples)) = speaker.take() {
            let (go, ended) = (&go, &ended);
            let delay = out.delay();
            scope.spawn(move || {
                let _keep = _keep;
                let _ = out.play(&mut samples, || go.wait(), &|| ended.load(Ordering::Relaxed));
            });
            Some(delay)
        } else {
            None
        };
        let mut waited = false;
        for n in 0u32.. {
            let mut px = vec![0; w * h * 4];
            if over() || pictures.read_exact(&mut px).is_err() {
                break;
            }
            let clock = *clock.get_or_insert_with(|| {
                if delay.is_some() {
                    go.wait();
                    waited = true;
                }
                Instant::now()
            });
            let due = Duration::from_secs_f64(f64::from(n) / RATE) + delay.unwrap_or_default();
            let now = clock.elapsed();
            if now > due + Duration::from_millis(200) {
                continue; // behind: skip pictures to stay with the sound
            }
            std::thread::sleep(due.saturating_sub(now));
            if over() {
                break;
            }
            show(Shown::Picture(px, Some((from + f64::from(n) / RATE).min(to))));
        }
        ended.store(true, Ordering::Relaxed);
        if delay.is_some() && !waited {
            go.wait();
        }
    });
    Ok(())
}

struct Speaker {
    client: IAudioClient,
    out: IAudioRenderClient,
    room: u32,
}

// SAFETY: made on a thread that uses free-threaded COM, and only handed to another one of the same kind.
unsafe impl Send for Speaker {}

impl Speaker {
    fn open() -> Result<Self> {
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let client: IAudioClient = all.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 2, nSamplesPerSec: 48_000, nAvgBytesPerSec: 192_000, nBlockAlign: 4, wBitsPerSample: 16, cbSize: 0 };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 1_500_000, 0, &format, None)?;
            Ok(Self { out: client.GetService()?, room: client.GetBufferSize()?, client })
        }
    }

    /// How long sound takes from here to being heard.
    fn delay(&self) -> Duration {
        Duration::from_nanos(unsafe { self.client.GetStreamLatency() }.unwrap_or(0).max(0) as u64 * 100)
    }

    fn play(&self, samples: &mut impl Read, ready: impl FnOnce() -> std::sync::BarrierWaitResult, over: &dyn Fn() -> bool) -> Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut fill = |most: u32| -> Result<bool> {
                let free = (self.room - self.client.GetCurrentPadding()?).min(most);
                if free == 0 {
                    return Ok(true);
                }
                let mut b = vec![0; free as usize * 4];
                let mut got = 0;
                while got < b.len() {
                    match samples.read(&mut b[got..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => got += n,
                    }
                }
                let to = self.out.GetBuffer(free)?;
                std::slice::from_raw_parts_mut(to, b.len()).copy_from_slice(&b);
                self.out.ReleaseBuffer(free, 0)?;
                Ok(got == b.len())
            };
            let mut more = fill(u32::MAX).unwrap_or(false);
            ready();
            self.client.Start()?;
            while !over() {
                if more {
                    more = fill(u32::MAX)?;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            self.client.Stop()?;
        }
        Ok(())
    }
}
