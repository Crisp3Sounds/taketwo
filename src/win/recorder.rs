//! Records to a high quality master file. Any export format is then made from that master.

use super::{
    Problem, Result,
    audio::{AudioInput, Clock, Which},
    ffmpeg::{self, CPU_ENCODER, Run},
    grab::{Gdi, Grabber, Wgc},
    input::{self, Seen, Shortcut, Watch},
    log,
    pipe::Pipe,
    targets::{self, Target},
};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use taketwo_core::{
    SAMPLE_RATE,
    formats::{self, Output},
    helpers::Helpers,
    mkv::{AUDIO, MkvWriter, VIDEO},
    pixels::{Bgra, Nv12, bgra_to_nv12, fit_into, placement, zoom_into},
    timeline::Timeline,
};
use windows::Win32::{
    Media::{timeBeginPeriod, timeEndPeriod},
    System::{
        Com::{COINIT_MULTITHREADED, CoInitializeEx},
        Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState},
    },
};

#[derive(Clone)]
pub struct Options {
    pub target: Target,
    pub cursor: bool,
    pub system_sound: bool,
    pub microphone: bool,
    pub microphone_id: Option<String>,
    pub fps: u32,
    pub quality: usize,
    /// Keeps PC sound and microphone apart as well as together.
    pub separate: bool,
    pub clicks: bool,
    pub keys: bool,
    pub zoom: bool,
    /// Taketwo's own shortcuts, which aren't shown on screen.
    pub ours: Vec<Shortcut>,
    /// Keeps only about this many seconds, ready to be saved as an instant replay.
    pub replay: Option<u32>,
}

impl Options {
    fn tracks(&self) -> usize {
        match (self.system_sound, self.microphone) {
            (false, false) => 0,
            (true, true) if self.separate => 3,
            _ => 1,
        }
    }

    fn helps(&self) -> bool {
        self.clicks || self.keys || self.zoom
    }
}

#[derive(Clone, Debug)]
pub struct Take {
    pub master: PathBuf,
    pub tracks: usize,
    pub size: (usize, usize),
    pub fps: f64,
    pub seconds: f64,
    pub warning: Option<String>,
    /// What to call saved files.
    pub name: String,
}

#[derive(Default)]
struct Stopwatch {
    before: Duration,
    since: Option<Instant>,
}

impl Stopwatch {
    fn elapsed(&self) -> Duration {
        self.before + self.since.map_or(Duration::ZERO, |s| s.elapsed())
    }
}

#[derive(Default)]
struct Shared {
    clock: Mutex<Stopwatch>,
    stopping: AtomicBool,
    paused: AtomicBool,
    sound: Mutex<Vec<AudioInput>>,
    zooms: AtomicU32,
    /// Where instant replay keeps its pieces. Held while they are being joined, so none are thrown away meanwhile.
    pieces: Mutex<Option<Pieces>>,
}

#[derive(Clone)]
struct Pieces {
    folder: PathBuf,
    tracks: usize,
    size: (usize, usize),
    fps: f64,
    /// Everything before this one has been deleted.
    first: usize,
}

impl Pieces {
    /// The finished ones, as number, start and end.
    fn list(&self) -> Vec<(usize, f64, f64)> {
        let text = fs::read_to_string(self.folder.join("list.csv")).unwrap_or_default();
        let line = |l: &str| {
            let mut p = l.trim().rsplitn(3, ',');
            let (end, start) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?);
            Some((p.next()?.strip_suffix(".nut")?.parse().ok()?, start, end))
        };
        // The last line may be half written, and then it doesn't end the way the others do.
        text.split_inclusive('\n').filter(|l| l.ends_with('\n')).filter_map(line).filter(|p| p.0 >= self.first).collect()
    }

    fn file(&self, n: usize) -> PathBuf {
        self.folder.join(format!("{n:06}.nut"))
    }
}

impl Shared {
    fn elapsed(&self) -> Duration {
        self.clock.lock().unwrap().elapsed()
    }

    /// Leaves out time that passed while the PC slept.
    fn skip(&self, gap: Duration) {
        if let Some(t) = &mut self.clock.lock().unwrap().since {
            *t += gap;
        }
    }

    fn set_paused(&self, on: bool) {
        let mut c = self.clock.lock().unwrap();
        if on {
            c.before = c.elapsed();
            c.since = None;
        } else if c.since.is_none() {
            c.since = Some(Instant::now());
        }
        self.paused.store(on, Ordering::Relaxed);
    }

    fn reset(&self) {
        *self.clock.lock().unwrap() = Stopwatch::default();
        self.paused.store(false, Ordering::Relaxed);
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }
}

pub enum Event {
    Started,
    Finished(Result<Take>),
}

#[derive(Clone)]
pub struct Recorder {
    shared: Arc<Shared>,
    pub has_sound: bool,
}

impl Recorder {
    pub fn start(options: Options, tell: impl Fn(Event) + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let me = Self { shared: shared.clone(), has_sound: options.system_sound || options.microphone };
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let work = Work { options, s: shared.clone(), tell: &tell };
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work.run())).unwrap_or_else(|_| Err("Recording stopped because of a bug in Taketwo. The log has the details.".into()));
            shared.sound.lock().unwrap_or_else(|e| e.into_inner()).clear();
            tell(Event::Finished(done));
        });
        me
    }

    pub fn stop(&self) {
        self.shared.stopping.store(true, Ordering::Relaxed);
    }

    pub fn paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }

    /// Does nothing until recording has really started.
    pub fn toggle_pause(&self) {
        if self.paused() || self.shared.clock.lock().unwrap().since.is_some() {
            self.shared.set_paused(!self.paused());
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.shared.elapsed()
    }

    pub fn toggle_zoom(&self) {
        self.shared.zooms.fetch_add(1, Ordering::Relaxed);
    }

    /// Saves the last few seconds of an instant replay as a recording of its own. Takes a moment, so not for the interface's thread.
    pub fn save_replay(&self, seconds: f64) -> Result<Take> {
        let until = self.elapsed().as_secs_f64();
        let patience = Instant::now();
        let gone = || Problem::from("Instant replay hasn't recorded anything yet.");
        loop {
            let mut kept = self.shared.pieces.lock().unwrap();
            let p = kept.as_mut().ok_or_else(gone)?;
            let all = p.list();
            // The piece with the moment you pressed the shortcut in it takes a second or two to be finished.
            let whole = all.last().is_some_and(|l| l.2 >= until) || self.shared.stopping();
            if !whole && patience.elapsed() < Duration::from_secs(8) {
                drop(kept);
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            let wanted: Vec<_> = all.into_iter().filter(|l| l.2 > until - seconds && l.1 < until && p.file(l.0).exists()).collect();
            let (Some(first), Some(last)) = (wanted.first(), wanted.last()) else { return Err(gone()) };
            let long = last.2 - first.1;
            let (id, name) = names("Replay");
            let list = p.folder.join("join.txt");
            fs::write(&list, formats::pieces(wanted.iter().map(|l| (p.file(l.0).to_string_lossy().into_owned(), l.2 - l.1))))?;
            let master = ffmpeg::session().join(format!("{id}.nut"));
            let mut ff = Run::start(&formats::join(&list.to_string_lossy(), &master.to_string_lossy()), false)?;
            if !ff.finish(Duration::from_secs(60)) {
                let _ = fs::remove_file(&master);
                return Err(Problem(format!("The replay couldn't be put together: {}", ffmpeg::last_line(&ff.errors()).unwrap_or_default())));
            }
            log::write(format_args!("Saved a replay of {long:.1}s from {} pieces", wanted.len()));
            return Ok(Take { master, tracks: p.tracks, size: p.size, fps: p.fps, seconds: long, warning: None, name });
        }
    }

    /// The loudest sound since the last time this was asked.
    pub fn peak(&self) -> f32 {
        self.shared.sound.lock().map_or(0.0, |s| s.iter().map(AudioInput::peak).fold(0.0, f32::max))
    }
}

/// A name for a new working file, and what to call the videos made from it.
pub fn names(kind: &str) -> (String, String) {
    let [y, mo, d, h, m, s, ms] = log::now();
    (format!("{y:04}{mo:02}{d:02}-{h:02}{m:02}{s:02}-{ms:03}"), format!("{kind} {y:04}-{mo:02}-{d:02} {h:02}-{m:02}-{s:02}"))
}

/// Work for the encoder thread: a new picture, a repeat of the last one, or only sound; then sound up to a point in time.
enum Block {
    Picture(u64, Vec<u8>),
    Repeat(u64),
    Sound,
}

/// What went wrong decides whether another way of recording is worth a try.
enum Failure {
    Encoder(Problem),
    Capture(Problem),
    Other(Problem),
}

const BASIC_NOTE: &str = "This PC used basic capture, so anything covering the window was recorded too.";
const RETRY_WITHIN: Duration = Duration::from_secs(5);

struct Work<'a> {
    options: Options,
    s: Arc<Shared>,
    tell: &'a dyn Fn(Event),
}

/// Everything set for the length of a recording: exact timers, and a screen that stays on.
struct Awake;

impl Awake {
    /// Instant replay runs all day, so it lets the PC sleep.
    fn new(stay: bool) -> Self {
        unsafe {
            timeBeginPeriod(1);
            if stay {
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            }
        }
        Self
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

impl Work<'_> {
    fn is_window(&self) -> bool {
        matches!(self.options.target, Target::Window(_))
    }

    fn run(&self) -> Result<Take> {
        let o = &self.options;
        let mut encoder = ffmpeg::best_encoder();
        if let Target::Window(w) = o.target {
            // A window that was minimized needs a moment to reach its real size.
            for _ in 0..20 {
                if targets::minimized(w) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250)); // let our own window finish closing
        let mut basic = false;
        loop {
            let mut grabber: Box<dyn Grabber> = match if basic { Err("tried already".into()) } else { Wgc::new(&o.target, o.cursor, o.fps) } {
                Ok(g) => Box::new(g),
                Err(e) => {
                    if !basic {
                        log::write(format_args!("Graphics capture failed, using screen copy: {e}"));
                    }
                    basic = true;
                    Box::new(Gdi::new(&o.target, o.cursor)?)
                }
            };
            let note = (basic && self.is_window()).then(|| BASIC_NOTE.to_owned());
            let (w, h) = grabber.size();
            let (w, h) = (w & !1, h & !1);
            if w < 2 || h < 2 {
                return Err("That window is too small to record.".into());
            }
            let sizes = 256..=4096;
            let name = if sizes.contains(&w) && sizes.contains(&h) { encoder } else { CPU_ENCODER };
            let early = || !self.s.stopping() && self.s.elapsed() < RETRY_WITHIN;
            match self.record(grabber.as_mut(), w, h, name, note) {
                Ok(t) => return Ok(t),
                Err(Failure::Encoder(e)) if name != CPU_ENCODER && early() => {
                    log::write(format_args!("{name} failed, using the CPU encoder: {e}"));
                    if o.fps <= 60 {
                        ffmpeg::distrust_hardware();
                    }
                    encoder = CPU_ENCODER;
                }
                Err(Failure::Capture(e)) if !basic && early() && !grabber.ended() => {
                    log::write(format_args!("Graphics capture gave up, using screen copy: {e}"));
                    basic = true;
                }
                Err(Failure::Encoder(e)) => return Err(Problem(format!("The video encoder stopped: {e}"))),
                Err(Failure::Capture(e) | Failure::Other(e)) => return Err(e),
            }
            self.s.reset();
        }
    }

    fn record(&self, grabber: &mut dyn Grabber, w: usize, h: usize, encoder: &str, mut note: Option<String>) -> Result<Take, Failure> {
        let (o, s) = (&self.options, &self.s);
        let tracks = o.tracks();
        let (id, name) = names("Recording");
        let fps = f64::from(o.fps);
        let text = |p: PathBuf| p.to_string_lossy().into_owned();
        // A replay is many pieces in a folder of their own, which goes away with it.
        let folder = ffmpeg::session().join("replay").join(&id);
        let _folder = o.replay.map(|_| Temporary(folder.clone()));
        let master = if o.replay.is_some() { folder.join("none.nut") } else { ffmpeg::session().join(format!("{id}.nut")) };
        let (pattern, list) = (text(folder.join("%06d.nut")), text(folder.join("list.csv")));
        let whole = text(master.clone());
        let output = if o.replay.is_some() {
            fs::create_dir_all(&folder).map_err(|e| Failure::Other(e.into()))?;
            Output::Pieces(&pattern, &list)
        } else {
            Output::File(&whole)
        };
        let take = |seconds: f64, warning: Option<String>| Take { master: master.clone(), tracks, size: (w, h), fps, seconds, warning, name: name.clone() };

        let size = w * h * 3 / 2;
        let pipe_name = format!(r"\\.\pipe\taketwo-{}-{id}", std::process::id());
        let other = |e: Problem| Failure::Other(e);
        let pipe = Pipe::new(&pipe_name, (size * 2).clamp(1 << 20, 64 << 20) as u32).map_err(other)?;
        let stopper = pipe.stopper();
        let mut ff = Run::start(&formats::record(&pipe_name, &output, encoder, o.quality, o.fps, tracks), false).map_err(other)?;
        let _awake = Awake::new(o.replay.is_none());
        if o.replay.is_some() {
            *s.pieces.lock().unwrap() = Some(Pieces { folder: folder.clone(), tracks, size: (w, h), fps, first: 0 });
        }

        let timelines: Vec<_> = (0..tracks).map(|_| Arc::new(Timeline::default())).collect();
        let listening = self.open_sound(&timelines, &mut note); // devices take a moment to wake, and nothing is kept until the clock starts
        let made = (|| {
            pipe.connect(Duration::from_secs(20), || ff.exited()).map_err(|_| Failure::Encoder("the encoder quit".into()))?;
            self.capture(grabber, pipe, &mut ff, &timelines, (w, h), listening)
        })();
        s.sound.lock().unwrap().clear();
        let elapsed = s.elapsed().as_secs_f64();
        match made {
            Ok(c) => {
                if !ff.finish(Duration::from_secs(60)) {
                    return self.salvage(Failure::Encoder("the encoder quit".into()), ff, &take, encoder, (w, h));
                }
                *s.pieces.lock().unwrap() = None;
                let fps = u64::from(o.fps);
                log::write(format_args!(
                    "Recorded {w}x{h}, {fps} fps, {encoder}, {}: {:.1}s, {} new pictures, {} of {} late",
                    grabber.name(), c.seconds, c.pictures, c.late, c.ticks
                ));
                if c.ended {
                    note = Some("The window was closed, so recording stopped there.".into());
                } else if c.ticks > fps && c.late > c.ticks / 10 && note.is_none() {
                    let kept = fps * (c.ticks - c.late) / c.ticks;
                    note = Some(format!("Your PC kept up with about {kept} of {fps} fps. Try a lower frame rate, or record one window or monitor."));
                }
                Ok(take(c.seconds, note))
            }
            Err(why) => {
                *s.pieces.lock().unwrap() = None;
                log::write(format_args!("{encoder} {w}x{h} stopped after {elapsed:.1}s"));
                if matches!(why, Failure::Encoder(_)) {
                    stopper.stop();
                }
                self.salvage(why, ff, &take, encoder, (w, h))
            }
        }
    }

    /// A full disk or graphics driver reset part-way still leaves a playable recording behind.
    fn salvage(&self, why: Failure, mut ff: Run, take: &dyn Fn(f64, Option<String>) -> Take, encoder: &str, size: (usize, usize)) -> Result<Take, Failure> {
        ff.finish(Duration::from_secs(8));
        let why = match why {
            Failure::Encoder(e) => Failure::Encoder(ffmpeg::last_line(&ff.errors()).map_or(e, Problem)),
            other => other,
        };
        let (Failure::Encoder(e) | Failure::Capture(e) | Failure::Other(e)) = &why;
        log::write(format_args!("{encoder} {size:?}: {e}"));
        let elapsed = self.s.elapsed();
        let kept = take(elapsed.as_secs_f64(), Some(format!("Recording stopped early ({}). Everything up to then was kept.", e.0.trim_end_matches('.'))));
        if elapsed >= RETRY_WITHIN && fs::metadata(&kept.master).is_ok_and(|m| m.len() > 20_000) {
            return Ok(kept);
        }
        let _ = fs::remove_file(&kept.master);
        Err(why)
    }

    /// Returns whether a microphone is being listened to. It is always the last in the list.
    fn open_sound(&self, timelines: &[Arc<Timeline>], note: &mut Option<String>) -> bool {
        let o = &self.options;
        let s = self.s.clone();
        let clock: Clock = Arc::new(move || {
            let c = s.clock.lock().unwrap();
            c.since.map(|_| c.elapsed().as_secs_f64())
        });
        let mut open = |which: Which, own: usize, name: &str, sorry: &str| match AudioInput::open(which, [Some(&timelines[0]), timelines.get(own)].into_iter().flatten().cloned().collect(), clock.clone()) {
            Ok(a) => {
                self.s.sound.lock().unwrap().push(a);
                true
            }
            Err(e) => {
                log::write(format_args!("{name}: {e}"));
                *note = Some(sorry.into());
                false
            }
        };
        if o.system_sound {
            open(Which::System, 1, "System sound", "PC sound could not be recorded. Check that a speaker or headset is connected.");
        }
        o.microphone && open(Which::Microphone(o.microphone_id.clone()), 2, "Microphone", "The microphone could not be recorded. Check Windows Settings, Privacy, Microphone.")
    }

    fn capture(&self, grabber: &mut dyn Grabber, pipe: Pipe, ff: &mut Run, timelines: &[Arc<Timeline>], (w, h): (usize, usize), listening: bool) -> Result<Captured, Failure> {
        let (o, s) = (&self.options, &self.s);
        let quit = || Failure::Encoder("the encoder quit".into());
        let size = w * h * 3 / 2;
        let mut fitted = Vec::new();
        let mut lens = o.helps().then(|| Lens::new(o, (w, h)));
        let mut convert = |p: Bgra, out: &mut [u8]| {
            if (p.width & !1, p.height & !1) == (w, h) {
                bgra_to_nv12(p, w, h, out);
                return;
            }
            fitted.resize(w * h * 4, 0);
            fit_into(p, &mut fitted, w, h);
            bgra_to_nv12(Bgra { data: &fitted, stride: w * 4, width: w, height: h }, w, h, out);
        };

        if listening {
            // A sleeping microphone can take a moment; don't start the clock and lose the first words.
            for _ in 0..150 {
                if s.stopping() || s.sound.lock().unwrap().last().is_some_and(AudioInput::awake) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        // Time zero is the first real picture, so recordings never open on black.
        let mut frame = Some(vec![0; size]);
        let patience = Instant::now();
        while !grabber
            .grab(&mut |p| {
                if let Some(l) = &mut lens {
                    l.keep(p);
                }
                convert(p, frame.as_mut().unwrap());
            })
            .map_err(Failure::Capture)?
        {
            if s.stopping() || grabber.ended() {
                return Err(Failure::Other("Nothing was recorded.".into()));
            }
            if patience.elapsed() > Duration::from_secs(3) {
                return Err(Failure::Capture("That window isn't showing anything to record. Open it on screen and try again.".into()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        // Sending pictures to the encoder happens on its own thread, so a slow moment there doesn't hold up capturing.
        let (give_back, free) = mpsc::channel::<Vec<u8>>();
        let (ready, todo) = mpsc::channel::<(Block, f64)>();
        let sounds = timelines.to_vec();
        let writer = std::thread::spawn(move || -> std::io::Result<()> {
            let mut mkv = MkvWriter::new(pipe);
            mkv.write_header(w, h, sounds.len())?;
            let (mut last, mut sent_ms) = (None, 0u64);
            let mut chunk = [[0.0f32; 2]; SAMPLE_RATE / 100];
            for (block, audio_until) in todo {
                let time = match block {
                    Block::Picture(t, p) => {
                        if let Some(old) = last.replace(p) {
                            let _ = give_back.send(old);
                        }
                        Some(t)
                    }
                    Block::Repeat(t) => Some(t),
                    Block::Sound => None,
                };
                if let Some((t, p)) = time.zip(last.as_ref()) {
                    mkv.write_block(VIDEO, t, p)?;
                }
                while !sounds.is_empty() && (sent_ms + 10) as f64 <= audio_until {
                    for (track, sound) in (AUDIO..).zip(&sounds) {
                        sound.read(&mut chunk);
                        let bytes: Vec<u8> = chunk.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
                        mkv.write_block(track, sent_ms, &bytes)?;
                    }
                    sent_ms += 10;
                }
            }
            mkv.into_inner().drain();
            Ok(())
        });
        let send = |b: Block, audio_until: f64| ready.send((b, audio_until)).map_err(|_| quit());

        s.set_paused(false);
        send(Block::Picture(0, frame.take().unwrap()), 0.0)?;
        (self.tell)(Event::Started);

        let limit = (300_000_000 / size).clamp(3, 12);
        let mut made = 1;
        let interval = 1000.0 / f64::from(o.fps);
        let (mut tick, mut last_ms, mut late, mut pictures, mut audio_sent, mut tidied, mut ended) = (0u64, 0u64, 0u64, 0u64, 0.0, 0.0, false);
        while !s.stopping() {
            if grabber.ended() {
                ended = true;
                break;
            }
            if ff.exited() || writer.is_finished() {
                return Err(quit());
            }
            if s.paused.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let ms = s.elapsed().as_secs_f64() * 1000.0;
            let wait = (tick + 1) as f64 * interval - ms;
            if wait > 0.0 {
                if wait > 1.6 {
                    std::thread::sleep(Duration::from_millis((wait as u64 - 1).max(1)));
                } else {
                    std::thread::yield_now();
                }
                if wait > 0.2 {
                    continue;
                }
            }
            let now = (tick + 1).max((ms / interval) as u64);
            if (now - tick) as f64 * interval > 5000.0 {
                s.skip(Duration::from_secs_f64((now - tick - 1) as f64 * interval / 1000.0));
                continue;
            }
            late += now - tick - 1;
            tick = now;
            let stamp = (tick as f64 * interval).round() as u64;
            if frame.is_none() {
                frame = free.try_recv().ok().or_else(|| {
                    (made < limit).then(|| {
                        made += 1;
                        vec![0; size]
                    })
                });
            }
            match &mut frame {
                None => late += 1, // the encoder is behind, so skip this picture
                Some(f) => {
                    let new = match &mut lens {
                        None => grabber.grab(&mut |p| convert(p, f)),
                        Some(l) => grabber.grab(&mut |p| l.keep(p)),
                    }
                    .map_err(Failure::Capture)?;
                    // With something drawn on top, the picture changes even while the screen stands still.
                    let drawn = lens.as_mut().is_some_and(|l| {
                        let go = l.step(ms / 1000.0, s.zooms.load(Ordering::Relaxed)) || new;
                        if go {
                            l.draw(f);
                        }
                        go
                    });
                    if new || drawn {
                        pictures += 1;
                        send(Block::Picture(stamp, frame.take().unwrap()), 0.0)?;
                        last_ms = stamp;
                    } else if stamp - last_ms >= 200 {
                        // An unchanged screen is only repeated now and then, which keeps idle recording cheap.
                        send(Block::Repeat(stamp), 0.0)?;
                        last_ms = stamp;
                    }
                }
            }
            if ms - audio_sent >= 50.0 {
                audio_sent = ms;
                send(Block::Sound, ms - 300.0)?;
            }
            if let Some(keep) = o.replay
                && ms - tidied >= 5000.0
                && let Ok(mut p) = s.pieces.try_lock()
                && let Some(p) = &mut *p
            {
                tidied = ms;
                let all = p.list();
                for l in all.iter().take_while(|l| l.2 < ms / 1000.0 - f64::from(keep) - 12.0) {
                    let _ = fs::remove_file(p.file(l.0));
                    p.first = l.0 + 1;
                }
            }
        }
        s.set_paused(true);
        let total = s.elapsed().as_secs_f64() * 1000.0;
        s.sound.lock().unwrap().clear();
        // The last picture lasts as long as the gap before it, so end with two close together.
        let end = (total as u64).max(last_ms + 2);
        let close = end.saturating_sub(interval.ceil() as u64).max(last_ms + 1);
        send(Block::Repeat(close), 0.0)?;
        send(Block::Repeat(end), total)?;
        drop(ready);
        match writer.join() {
            Ok(Ok(())) => Ok(Captured { seconds: total / 1000.0, pictures, late, ticks: tick, ended }),
            _ => Err(quit()),
        }
    }
}

struct Captured {
    seconds: f64,
    pictures: u64,
    late: u64,
    ticks: u64,
    ended: bool,
}

/// A folder that is deleted with everything in it once it is no longer needed.
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Draws the tutorial helpers. It keeps the clean picture, because rings and zooming go on while the screen stands still.
struct Lens {
    helpers: Helpers,
    watch: Watch,
    target: Target,
    size: (usize, usize),
    clean: Vec<u8>,
    zoomed: Vec<u8>,
    /// How the screen's pixels map onto the video's: scale, and the space left and above.
    place: (f64, usize, usize),
    zooms: u32,
    text: i32,
}

impl Lens {
    fn new(o: &Options, size: (usize, usize)) -> Self {
        let text = (size.0.min(size.1) as i32 * 38 / 1080).max(18);
        Self {
            helpers: Helpers::default(),
            watch: Watch::start(o.clicks, o.keys, o.ours.clone()),
            target: o.target.clone(),
            size,
            clean: vec![0; size.0 * size.1 * 4],
            zoomed: Vec::new(),
            place: (1.0, 0, 0),
            zooms: 0,
            text,
        }
    }

    fn keep(&mut self, p: Bgra) {
        let (w, h) = self.size;
        if (p.width & !1, p.height & !1) == (w, h) {
            self.place = (1.0, 0, 0);
            for (row, from) in self.clean.chunks_exact_mut(w * 4).zip(p.data.chunks(p.stride)) {
                row.copy_from_slice(&from[..w * 4]);
            }
        } else {
            self.place = placement(p.width.max(1), p.height.max(1), w, h);
            fit_into(p, &mut self.clean, w, h);
        }
    }

    fn step(&mut self, now: f64, zooms: u32) -> bool {
        let corner = match &self.target {
            Target::Window(w) => targets::frame(*w),
            Target::Monitors(all) => targets::union(all),
        };
        let (k, ox, oy) = self.place;
        let spot = |(x, y): (i32, i32)| (f64::from(x - corner.left) * k + ox as f64, f64::from(y - corner.top) * k + oy as f64);
        let inside = |(x, y): (f64, f64)| x >= 0.0 && y >= 0.0 && x < self.size.0 as f64 && y < self.size.1 as f64;
        for s in self.watch.seen() {
            match s {
                Seen::Click(x, y, main) => {
                    let at = spot((x, y));
                    if inside(at) {
                        self.helpers.click(at.0, at.1, main);
                    }
                }
                Seen::Keys(text) => {
                    if let Some(shape) = input::write(&text, self.text) {
                        self.helpers.caption(shape);
                    }
                }
            }
        }
        if (zooms.wrapping_sub(self.zooms)) % 2 == 1 {
            self.helpers.toggle_zoom();
        }
        self.zooms = zooms;
        let at = spot(input::cursor());
        let held = self.watch.held().filter(|_| inside(at));
        self.helpers.step(now, at, held, self.size)
    }

    fn draw(&mut self, out: &mut [u8]) {
        let (w, h) = self.size;
        let picture = |data| Bgra { data, stride: w * 4, width: w, height: h };
        if let Some(part) = self.helpers.view(self.size) {
            self.zoomed.resize(w * h * 4, 0);
            zoom_into(picture(&self.clean), part, &mut self.zoomed, w, h);
            bgra_to_nv12(picture(&self.zoomed), w, h, out);
        } else {
            bgra_to_nv12(picture(&self.clean), w, h, out);
        }
        self.helpers.paint(&mut Nv12::new(out, w, h), self.size);
    }
}
