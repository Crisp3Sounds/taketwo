use std::fs;
use std::io::{self, Read, Write};
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HWND};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::Storage::FileSystem::{FlushFileBuffers, PIPE_ACCESS_OUTBOUND};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::UI::WindowsAndMessaging::IsIconic;
use windows::core::PCWSTR;

use crate::core::audio_timeline::AudioTimeline;
use crate::core::formats::FfmpegArgs;
use crate::core::mkv_writer::{MkvWriter, SAMPLE_RATE};
use crate::core::pixels::{bgra_to_nv12, fit_into};
use crate::core::scenes::Scene;

use super::audio_input::AudioInput;
use super::ffmpeg::Ffmpeg;
use super::grabbers::{CaptureTarget, GdiGrabber, Grabber, WgcGrabber};
use super::log::{Log, session_dir};
use super::native::{format_session_stamp, to_wide};

const BASIC_NOTE: &str =
    "This PC used basic capture, so anything covering the window was recorded too.";

#[derive(Debug, Clone)]
pub struct StreamConfig {
    pub url: String,
    pub bitrate_kbps: u32,
    /// Final local path for a copy saved while streaming (None = stream only).
    pub save_local_to: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct RecordOptions {
    pub target: CaptureTarget,
    pub cursor: bool,
    pub system_sound: bool,
    pub microphone: bool,
    pub microphone_id: Option<String>,
    pub fps: i32,
    pub quality: usize,
    /// Overrides the encoded frame size (letterboxed capture), used by presets and streaming.
    pub out_size: Option<(u32, u32)>,
    /// When set, the capture is sent live to an RTMP(S) server instead of recording a master file.
    pub stream: Option<StreamConfig>,
    /// When set, frames come from rendering this scene instead of a single capture target.
    pub scene: Option<Scene>,
    /// Mixer strip gains (1.0 = 100%).
    pub system_gain: f32,
    pub mic_gain: f32,
    /// Mixer strip sync offsets in milliseconds (positive = later).
    pub system_offset_ms: i32,
    pub mic_offset_ms: i32,
    /// Microphone cleanup chain (high-pass + noise gate).
    pub mic_dsp: bool,
}

#[derive(Debug, Clone)]
pub struct Take {
    /// Master `.nut` for recordings; temporary `.mkv` for a local copy made while streaming.
    pub master: PathBuf,
    pub has_audio: bool,
    pub seconds: f64,
    pub warning: Option<String>,
    pub streamed: bool,
    /// Destination for the local copy of a stream (already final, no export needed).
    pub local_target: Option<PathBuf>,
}

struct Stopwatch {
    accumulated: Duration,
    running_since: Option<Instant>,
}

impl Stopwatch {
    fn new() -> Self {
        Self {
            accumulated: Duration::ZERO,
            running_since: None,
        }
    }

    fn start(&mut self) {
        if self.running_since.is_none() {
            self.running_since = Some(Instant::now());
        }
    }

    fn stop(&mut self) {
        if let Some(t) = self.running_since.take() {
            self.accumulated += t.elapsed();
        }
    }

    fn reset(&mut self) {
        self.accumulated = Duration::ZERO;
        self.running_since = None;
    }

    fn is_running(&self) -> bool {
        self.running_since.is_some()
    }

    fn elapsed(&self) -> Duration {
        match self.running_since {
            Some(t) => self.accumulated + t.elapsed(),
            None => self.accumulated,
        }
    }
}

struct Block {
    time_ms: i64,
    picture: Option<Vec<u8>>,
    repeat: bool,
    audio_until_ms: f64,
}

enum AttemptError {
    Encoder(String),
    Other(String),
}

struct PowerAndTimerGuard;

impl PowerAndTimerGuard {
    fn enter() -> Self {
        unsafe {
            timeBeginPeriod(1);
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        Self
    }
}

impl Drop for PowerAndTimerGuard {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Records to a high quality master file. Any export format is then made from that master.
pub struct Recorder {
    clock: Arc<Mutex<Stopwatch>>,
    stopping: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    has_sound: bool,
    sounds: Arc<Mutex<(Option<AudioInput>, Option<AudioInput>)>>,
    master_slot: Arc<Mutex<Option<PathBuf>>>,
    started_rx: Mutex<Option<mpsc::Receiver<Result<(), String>>>>,
    finished_rx: Mutex<Option<mpsc::Receiver<Result<Take, String>>>>,
    worker: Option<JoinHandle<()>>,
}

impl Recorder {
    pub fn new(options: RecordOptions, on_done: Box<dyn FnOnce() + Send>) -> Self {
        let clock = Arc::new(Mutex::new(Stopwatch::new()));
        let stopping = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let has_sound = options.system_sound || options.microphone;
        let sounds = Arc::new(Mutex::new((None, None)));

        let (started_tx, started_rx) = mpsc::channel::<Result<(), String>>();
        let (finished_tx, finished_rx) = mpsc::channel::<Result<Take, String>>();

        let clock_w = Arc::clone(&clock);
        let stopping_w = Arc::clone(&stopping);
        let paused_w = Arc::clone(&paused);
        let sounds_w = Arc::clone(&sounds);
        let master_slot = Arc::new(Mutex::new(None::<PathBuf>));
        let master_slot_w = Arc::clone(&master_slot);

        let worker = thread::Builder::new()
            .name("taketwo-recorder".to_string())
            .spawn(move || {
                let res = run_recorder(
                    options,
                    clock_w,
                    stopping_w,
                    paused_w,
                    sounds_w,
                    master_slot_w,
                    started_tx.clone(),
                );
                if let Err(ref e) = res {
                    let _ = started_tx.send(Err(e.clone()));
                }
                let _ = finished_tx.send(res);
                on_done();
            })
            .expect("spawn recorder thread");

        Self {
            clock,
            stopping,
            paused,
            has_sound,
            sounds,
            master_slot,
            started_rx: Mutex::new(Some(started_rx)),
            finished_rx: Mutex::new(Some(finished_rx)),
            worker: Some(worker),
        }
    }

    pub fn master_path(&self) -> Option<PathBuf> {
        self.master_slot.lock().unwrap().clone()
    }

    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, value: bool) {
        let mut clk = self.clock.lock().unwrap();
        let is_paused = self.paused.load(Ordering::Relaxed);
        if !clk.is_running() && !is_paused {
            return;
        }
        self.paused.store(value, Ordering::Relaxed);
        if value {
            clk.stop();
        } else {
            clk.start();
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.clock.lock().unwrap().elapsed()
    }

    pub fn has_sound(&self) -> bool {
        self.has_sound
    }

    pub fn take_peak(&self) -> f32 {
        let guard = self.sounds.lock().unwrap();
        let p1 = guard.0.as_ref().map_or(0.0, AudioInput::take_peak);
        let p2 = guard.1.as_ref().map_or(0.0, AudioInput::take_peak);
        p1.max(p2)
    }

    pub fn try_take_finished(&self) -> Option<Result<Take, String>> {
        let mut guard = self.finished_rx.lock().unwrap();
        if let Some(rx) = guard.as_ref() {
            if let Ok(res) = rx.try_recv() {
                *guard = None;
                return Some(res);
            }
        }
        None
    }

    pub fn wait_started(&self) -> Option<Result<(), String>> {
        let rx = self.started_rx.lock().unwrap().take()?;
        rx.recv().ok()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn open_grabber(
    target: &CaptureTarget,
    cursor: bool,
    fps: i32,
) -> Result<(Box<dyn Grabber>, Option<String>), String> {
    match WgcGrabber::new(target, cursor, fps) {
        Ok(g) => Ok((Box::new(g), None)),
        Err(e) => {
            Log::write(format!("Graphics capture failed, using screen copy: {e}"));
            let note = if target.window != 0 {
                Some(BASIC_NOTE.to_string())
            } else {
                None
            };
            let g = GdiGrabber::new(target, cursor)?;
            Ok((Box::new(g), note))
        }
    }
}

fn run_recorder(
    options: RecordOptions,
    clock: Arc<Mutex<Stopwatch>>,
    stopping: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    sounds: Arc<Mutex<(Option<AudioInput>, Option<AudioInput>)>>,
    master_slot: Arc<Mutex<Option<PathBuf>>>,
    started_tx: mpsc::Sender<Result<(), String>>,
) -> Result<Take, String> {
    let mut hardware = Ffmpeg::best_encoder();

    // A window that was minimized needs a moment to reach its real size.
    if options.target.window != 0 {
        let hwnd = HWND(options.target.window as *mut _);
        for _ in 0..20 {
            if !unsafe { IsIconic(hwnd).as_bool() } {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    // Let our own window finish closing
    thread::sleep(Duration::from_millis(250));

    let mut basic = false;
    loop {
        let (mut grabber, mut note): (Box<dyn Grabber>, Option<String>) =
            if let Some(scene) = options.scene.clone() {
                (
                    Box::new(super::scene_render::SceneGrabber::new(scene)),
                    None,
                )
            } else if basic {
                let g = GdiGrabber::new(&options.target, options.cursor)?;
                let n = if options.target.window != 0 {
                    Some(BASIC_NOTE.to_string())
                } else {
                    None
                };
                (Box::new(g), n)
            } else {
                open_grabber(&options.target, options.cursor, options.fps)?
            };

        let mut w = grabber.width() & !1;
        let mut h = grabber.height() & !1;
        if let Some((ow, oh)) = options.out_size {
            w = (ow as i32) & !1;
            h = (oh as i32) & !1;
        }
        if w < 2 || h < 2 {
            return Err("That window is too small to record.".to_string());
        }

        let encoder = if w > 4096 || h > 4096 || w < 256 || h < 256 || options.stream.is_some() {
            "libx264".to_string()
        } else {
            hardware.clone()
        };

        let is_wgc = grabber.kind_name() == "WgcGrabber";
        match record_once(
            &options,
            &mut *grabber,
            w as usize,
            h as usize,
            &encoder,
            &mut note,
            &clock,
            &stopping,
            &paused,
            &sounds,
            &master_slot,
            &started_tx,
        ) {
            Ok(take) => return Ok(take),
            Err(AttemptError::Encoder(msg))
                if encoder != "libx264"
                    && !stopping.load(Ordering::Relaxed)
                    && clock.lock().unwrap().elapsed().as_secs_f64() < 5.0 =>
            {
                Log::write(format!("{encoder} failed, using the CPU encoder: {msg}"));
                if options.fps <= 60 {
                    Ffmpeg::distrust_hardware();
                }
                hardware = "libx264".to_string();
                clock.lock().unwrap().reset();
                paused.store(false, Ordering::Relaxed);
            }
            Err(AttemptError::Other(msg))
                if is_wgc
                    && !stopping.load(Ordering::Relaxed)
                    && !grabber.ended()
                    && clock.lock().unwrap().elapsed().as_secs_f64() < 5.0 =>
            {
                Log::write(format!(
                    "Graphics capture gave up, using screen copy: {msg}"
                ));
                basic = true;
                clock.lock().unwrap().reset();
                paused.store(false, Ordering::Relaxed);
            }
            Err(AttemptError::Encoder(msg)) => {
                if let Some(rest) = msg.strip_prefix("Stream failed: ") {
                    return Err(format!("Stream failed: {rest}"));
                }
                return Err(format!("The video encoder stopped: {msg}"));
            }
            Err(AttemptError::Other(msg)) => return Err(msg),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_once(
    options: &RecordOptions,
    grabber: &mut dyn Grabber,
    w: usize,
    h: usize,
    encoder: &str,
    note: &mut Option<String>,
    clock: &Arc<Mutex<Stopwatch>>,
    stopping: &Arc<AtomicBool>,
    paused: &Arc<AtomicBool>,
    sounds: &Arc<Mutex<(Option<AudioInput>, Option<AudioInput>)>>,
    master_slot: &Arc<Mutex<Option<PathBuf>>>,
    started_tx: &mpsc::Sender<Result<(), String>>,
) -> Result<Take, AttemptError> {
    let _ = fs::create_dir_all(session_dir());
    let stamp = format_session_stamp();
    let master: Option<PathBuf> = if options.stream.is_none() {
        Some(session_dir().join(format!("{stamp}.nut")))
    } else {
        None
    };
    *master_slot.lock().unwrap() = master.clone();
    let live_local_name: Option<String> = options.stream.as_ref().and_then(|s| {
        s.save_local_to
            .as_ref()
            .map(|_| format!("live-{stamp}.mkv"))
    });
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pipe_name = format!(
        r"\\.\pipe\taketwo-{}-{}-{}",
        std::process::id(),
        seq,
        Instant::now().elapsed().as_nanos()
    );

    let timeline = Arc::new(AudioTimeline::new());
    let size = w * h * 3 / 2;
    // Frame buffers dominate recording memory: at 3440x1440 one NV12 frame is ~7 MB.
    // Keep the pipeline buffered to about 24 MB total; if the encoder falls behind we
    // drop frames rather than growing memory.
    let max_buffers = (24_000_000usize / size.max(1)).clamp(3, 6);
    let has_sound = options.system_sound || options.microphone;

    let out_buf_size = (size.clamp(1 << 20, 8 << 20)) as u32;
    let pipe_w = to_wide(&pipe_name);
    let pipe_handle: HANDLE = unsafe {
        CreateNamedPipeW(
            PCWSTR(pipe_w.as_ptr()),
            PIPE_ACCESS_OUTBOUND,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            out_buf_size,
            0,
            0,
            None,
        )
    };
    if pipe_handle.is_invalid() {
        return Err(AttemptError::Encoder(
            "Could not create recording pipe.".to_string(),
        ));
    }

    let ff_args = if let Some(stream) = &options.stream {
        FfmpegArgs::stream(
            &pipe_name,
            &stream.url,
            stream.bitrate_kbps,
            options.fps,
            has_sound,
            live_local_name.as_deref(),
        )
    } else {
        FfmpegArgs::record(
            &pipe_name,
            &master
                .as_ref()
                .map(|m| m.to_string_lossy())
                .unwrap_or_default(),
            encoder,
            options.quality,
            options.fps,
            has_sound,
        )
    };
    let streaming = options.stream.is_some();
    let fail_message = |why: String| {
        if streaming {
            AttemptError::Encoder(format!("Stream failed: {why}"))
        } else {
            AttemptError::Encoder(why)
        }
    };
    let mut ff = match Ffmpeg::start(&ff_args, false) {
        Ok(c) => c,
        Err(e) => {
            unsafe {
                let _ = CloseHandle(pipe_handle);
            }
            return Err(AttemptError::Other(e));
        }
    };

    let mut ff_stderr = ff.stderr.take();
    let errors_thread = thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut r) = ff_stderr.take() {
            let _ = r.read_to_string(&mut s);
        }
        s
    });

    let _power = PowerAndTimerGuard::enter();

    // Open sound inputs before starting clock so devices can wake up
    open_sound(options, &timeline, clock, sounds, note);

    // Connect named pipe on a helper thread so we can monitor FFmpeg exit / 20s timeout
    let raw_pipe_val = pipe_handle.0 as usize;
    let (conn_tx, conn_rx) = mpsc::channel::<io::Result<()>>();
    thread::spawn(move || {
        let h = HANDLE(raw_pipe_val as *mut _);
        let res = unsafe {
            match ConnectNamedPipe(h, None) {
                Ok(()) => Ok(()),
                Err(_) if GetLastError() == ERROR_PIPE_CONNECTED => Ok(()),
                Err(e) => Err(io::Error::other(e.to_string())),
            }
        };
        let _ = conn_tx.send(res);
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let connected = loop {
        if let Ok(res) = conn_rx.try_recv() {
            break res.is_ok();
        }
        if ff.try_wait().ok().flatten().is_some() || Instant::now() >= deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(5));
    };

    if !connected {
        close_sound(sounds);
        unsafe {
            let _ = CloseHandle(pipe_handle);
        }
        let _ = ff.kill();
        let _ = ff.wait();
        let err_str = errors_thread.join().unwrap_or_default();
        let why = Ffmpeg::last_line(&err_str).unwrap_or_else(|| "the encoder quit".to_string());
        if let Some(m) = &master {
            let _ = fs::remove_file(m);
        }
        return Err(fail_message(why));
    }

    // Wrap pipe handle in a std::fs::File for safe buffered/stream writing + RAII close
    let pipe_file = unsafe { fs::File::from_raw_handle(pipe_handle.0 as RawHandle) };

    let mut frame = Some(vec![0u8; size]);
    let mut fitted: Option<Vec<u8>> = None;

    // Wait up to 1.5s for sleeping microphone to deliver its first buffer
    for _ in 0..150 {
        if stopping.load(Ordering::Relaxed) {
            break;
        }
        let mic_awake = sounds
            .lock()
            .unwrap()
            .1
            .as_ref()
            .map_or(true, AudioInput::awake);
        if mic_awake {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    // Time zero is the first real picture, so recordings never open on black.
    let patience = Instant::now();
    loop {
        let dst_buf = frame.as_mut().unwrap();
        let mut convert = |px: *const u8, stride: usize, gw: i32, gh: i32| {
            convert_frame(
                px,
                stride,
                gw as usize,
                gh as usize,
                w,
                h,
                &mut fitted,
                dst_buf,
            );
        };
        if grabber.grab(&mut convert) {
            break;
        }
        if stopping.load(Ordering::Relaxed) || grabber.ended() {
            close_sound(sounds);
            drop(pipe_file);
            let _ = ff.kill();
            let _ = ff.wait();
            if let Some(m) = &master {
                let _ = fs::remove_file(m);
            }
            return Err(AttemptError::Other("Nothing was recorded.".to_string()));
        }
        if patience.elapsed().as_secs_f64() > 3.0 {
            close_sound(sounds);
            drop(pipe_file);
            let _ = ff.kill();
            let _ = ff.wait();
            if let Some(m) = &master {
                let _ = fs::remove_file(m);
            }
            return Err(AttemptError::Other(
                "That window isn't showing anything to record. Open it on screen and try again."
                    .to_string(),
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }

    let (free_tx, free_rx) = mpsc::channel::<Vec<u8>>();
    let (ready_tx, ready_rx) = mpsc::channel::<Block>();
    let writer_failed = Arc::new(AtomicBool::new(false));
    let writer_failed_w = Arc::clone(&writer_failed);
    let timeline_w = Arc::clone(&timeline);

    let writer_handle = thread::Builder::new()
        .name("taketwo-muxer".to_string())
        .spawn(move || -> io::Result<fs::File> {
            let mut mkv = MkvWriter::new(pipe_file, w as u32, h as u32, has_sound);
            if let Err(e) = mkv.write_header() {
                writer_failed_w.store(true, Ordering::Relaxed);
                return Err(e);
            }
            let chunk = (SAMPLE_RATE / 100) as usize; // 10 ms = 480 frames
            let mut samples = vec![0.0f32; chunk * 2];
            let mut audio_ms: i64 = 0;
            let mut last: Option<Vec<u8>> = None;

            while let Ok(b) = ready_rx.recv() {
                if let Some(pic) = b.picture {
                    if let Some(prev) = last.take() {
                        let _ = free_tx.send(prev);
                    }
                    last = Some(pic);
                    if let Some(ref cur) = last {
                        if let Err(e) = mkv.write_block(1, b.time_ms, cur) {
                            writer_failed_w.store(true, Ordering::Relaxed);
                            return Err(e);
                        }
                    }
                } else if b.repeat {
                    if let Some(ref cur) = last {
                        if let Err(e) = mkv.write_block(1, b.time_ms, cur) {
                            writer_failed_w.store(true, Ordering::Relaxed);
                            return Err(e);
                        }
                    }
                }

                if has_sound {
                    while (audio_ms + 10) as f64 <= b.audio_until_ms {
                        timeline_w.read(&mut samples);
                        let bytes = unsafe {
                            std::slice::from_raw_parts(
                                samples.as_ptr() as *const u8,
                                samples.len() * 4,
                            )
                        };
                        if let Err(e) = mkv.write_block(2, audio_ms, bytes) {
                            writer_failed_w.store(true, Ordering::Relaxed);
                            return Err(e);
                        }
                        audio_ms += 10;
                    }
                }
            }
            mkv.flush()?;
            Ok(mkv.into_inner())
        })
        .expect("spawn muxer thread");

    clock.lock().unwrap().start();
    let _ = ready_tx.send(Block {
        time_ms: 0,
        picture: frame.take(),
        repeat: false,
        audio_until_ms: 0.0,
    });
    let _ = started_tx.send(Ok(()));

    let mut made = 1usize;
    let mut tick: i64 = 0;
    let mut last_ms: i64 = 0;
    let mut late: i64 = 0;
    let mut pictures: i64 = 0;
    let mut audio_sent: f64 = 0.0;
    let interval = 1000.0 / options.fps as f64;
    let mut ended = false;
    let mut io_error = false;

    while !stopping.load(Ordering::Relaxed) {
        if grabber.ended() {
            ended = true;
            break;
        }
        if writer_failed.load(Ordering::Relaxed) || ff.try_wait().ok().flatten().is_some() {
            io_error = true;
            break;
        }
        if paused.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(10));
            continue;
        }

        let ms = clock.lock().unwrap().elapsed().as_secs_f64() * 1000.0;
        let due = (tick + 1) as f64 * interval;
        if ms < due {
            if due - ms > 1.6 {
                let sleep_ms = ((due - ms) as u64).saturating_sub(1).max(1);
                thread::sleep(Duration::from_millis(sleep_ms));
            } else {
                thread::yield_now();
            }
            let ms_now = clock.lock().unwrap().elapsed().as_secs_f64() * 1000.0;
            if due - ms_now > 0.2 {
                continue;
            }
        }

        let ms = clock.lock().unwrap().elapsed().as_secs_f64() * 1000.0;
        let now = (tick + 1).max((ms / interval) as i64);
        late += now - tick - 1;
        tick = now;
        let stamp = (tick as f64 * interval).round() as i64;

        if frame.is_none() {
            if let Ok(b) = free_rx.try_recv() {
                frame = Some(b);
            } else if made < max_buffers {
                made += 1;
                frame = Some(vec![0u8; size]);
            }
        }

        if let Some(ref mut dst_buf) = frame {
            let mut convert = |px: *const u8, stride: usize, gw: i32, gh: i32| {
                convert_frame(
                    px,
                    stride,
                    gw as usize,
                    gh as usize,
                    w,
                    h,
                    &mut fitted,
                    dst_buf,
                );
            };
            if grabber.grab(&mut convert) {
                pictures += 1;
                let _ = ready_tx.send(Block {
                    time_ms: stamp,
                    picture: frame.take(),
                    repeat: false,
                    audio_until_ms: 0.0,
                });
                last_ms = stamp;
            } else if stamp - last_ms >= 200 {
                // An unchanged screen is only repeated now and then, which keeps idle recording cheap.
                let _ = ready_tx.send(Block {
                    time_ms: stamp,
                    picture: None,
                    repeat: true,
                    audio_until_ms: 0.0,
                });
                last_ms = stamp;
            }
        } else {
            // Encoder is behind, skip this picture
            late += 1;
        }

        if ms - audio_sent >= 50.0 {
            audio_sent = ms;
            let _ = ready_tx.send(Block {
                time_ms: 0,
                picture: None,
                repeat: false,
                audio_until_ms: ms - 300.0,
            });
        }
    }

    // Pause clock & finalize
    {
        let mut clk = clock.lock().unwrap();
        paused.store(true, Ordering::Relaxed);
        clk.stop();
    }
    let total_ms = clock.lock().unwrap().elapsed().as_secs_f64() * 1000.0;
    close_sound(sounds);

    if !io_error {
        let _ = ready_tx.send(Block {
            time_ms: (total_ms as i64).max(last_ms + 1),
            picture: None,
            repeat: true,
            audio_until_ms: total_ms,
        });
    }
    drop(ready_tx);

    match writer_handle.join() {
        Ok(Ok(mut pipe_file)) => {
            let _ = pipe_file.flush();
            unsafe {
                use std::os::windows::io::AsRawHandle;
                let _ = FlushFileBuffers(HANDLE(pipe_file.as_raw_handle()));
            }
            drop(pipe_file);
        }
        _ => {
            io_error = true;
        }
    }

    let wait_budget = if io_error {
        Duration::from_secs(8)
    } else {
        Duration::from_secs(60)
    };
    let wait_start = Instant::now();
    let mut exit_code = None;
    while wait_start.elapsed() < wait_budget {
        if let Ok(Some(st)) = ff.try_wait() {
            exit_code = st.code();
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    if exit_code.is_none() {
        let _ = ff.kill();
        let _ = ff.wait();
    }
    let err_output = errors_thread.join().unwrap_or_default();

    if io_error || exit_code != Some(0) {
        let why = Ffmpeg::last_line(&err_output).unwrap_or_else(|| "the encoder quit".to_string());
        let secs = total_ms / 1000.0;
        if streaming {
            Log::write(format!("Stream {w}x{h} stopped after {secs:.1}s: {why}"));
            if let Some(name) = &live_local_name {
                let _ = fs::remove_file(session_dir().join(name));
            }
            return Err(AttemptError::Encoder(format!("Stream failed: {why}")));
        }
        Log::write(format!("{encoder} {w}x{h} stopped after {secs:.1}s: {why}"));
        if secs >= 5.0 {
            if let Some(m) = &master {
                if let Ok(meta) = fs::metadata(m) {
                    if meta.len() > 20_000 {
                        let trimmed = why.trim_end_matches('.');
                        return Ok(Take {
                            master: m.clone(),
                            has_audio: has_sound,
                            seconds: secs,
                            warning: Some(format!(
                                "Recording stopped early ({trimmed}). Everything up to then was kept."
                            )),
                            streamed: false,
                            local_target: None,
                        });
                    }
                }
            }
        }
        if let Some(m) = &master {
            let _ = fs::remove_file(m);
        }
        return Err(AttemptError::Encoder(why));
    }

    if ended {
        *note = Some("The window was closed, so recording stopped there.".to_string());
    } else if tick > options.fps as i64 && late > tick / 10 && note.is_none() {
        let kept = options.fps as i64 * (tick - late) / tick;
        *note = Some(format!(
            "Your PC kept up with about {} of {} fps. Try a lower frame rate, or record one window or monitor.",
            kept, options.fps
        ));
    }

    if let Some(stream) = &options.stream {
        Log::write(format!(
            "Streamed {}x{}, {} fps, {} kbps: {:.1}s, {} new pictures, {} of {} late",
            w,
            h,
            options.fps,
            stream.bitrate_kbps,
            total_ms / 1000.0,
            pictures,
            late,
            tick
        ));
        let local_master = live_local_name
            .map(|name| session_dir().join(name))
            .unwrap_or_default();
        return Ok(Take {
            master: local_master,
            has_audio: has_sound,
            seconds: total_ms / 1000.0,
            warning: note.clone(),
            streamed: true,
            local_target: stream.save_local_to.clone(),
        });
    }

    Log::write(format!(
        "Recorded {}x{}, {} fps, {}, {}: {:.1}s, {} new pictures, {} of {} late",
        w,
        h,
        options.fps,
        encoder,
        grabber.kind_name(),
        total_ms / 1000.0,
        pictures,
        late,
        tick
    ));

    Ok(Take {
        master: master.unwrap_or_default(),
        has_audio: has_sound,
        seconds: total_ms / 1000.0,
        warning: note.clone(),
        streamed: false,
        local_target: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn convert_frame(
    px: *const u8,
    stride: usize,
    gw: usize,
    gh: usize,
    w: usize,
    h: usize,
    fitted: &mut Option<Vec<u8>>,
    dst_nv12: &mut [u8],
) {
    unsafe {
        if (gw & !1) == w && (gh & !1) == h {
            bgra_to_nv12(px, stride, w, h, dst_nv12);
            return;
        }
        let buf = fitted.get_or_insert_with(|| vec![0u8; w * h * 4]);
        fit_into(px, stride, gw, gh, buf, w, h);
        bgra_to_nv12(buf.as_ptr(), w * 4, w, h, dst_nv12);
    }
}

fn open_sound(
    options: &RecordOptions,
    timeline: &Arc<AudioTimeline>,
    clock: &Arc<Mutex<Stopwatch>>,
    sounds: &Arc<Mutex<(Option<AudioInput>, Option<AudioInput>)>>,
    note: &mut Option<String>,
) {
    let make_clock = || -> Arc<dyn Fn() -> Option<f64> + Send + Sync> {
        let clk = Arc::clone(clock);
        Arc::new(move || {
            let g = clk.lock().unwrap();
            if g.is_running() {
                Some(g.elapsed().as_secs_f64())
            } else {
                None
            }
        })
    };

    let sys = if options.system_sound {
        match AudioInput::new(
            true,
            None,
            Arc::clone(timeline),
            make_clock(),
            options.system_gain,
            options.system_offset_ms,
            false,
        ) {
            Ok(a) => Some(a),
            Err(e) => {
                Log::write(format!("System sound: {e}"));
                *note = Some(
                    "PC sound could not be recorded. Check that a speaker or headset is connected."
                        .to_string(),
                );
                None
            }
        }
    } else {
        None
    };

    let mic = if options.microphone {
        match AudioInput::new(
            false,
            options.microphone_id.clone(),
            Arc::clone(timeline),
            make_clock(),
            options.mic_gain,
            options.mic_offset_ms,
            options.mic_dsp,
        ) {
            Ok(a) => Some(a),
            Err(e) => {
                Log::write(format!("Microphone: {e}"));
                *note = Some(
                    "The microphone could not be recorded. Check Windows Settings, Privacy, Microphone."
                        .to_string(),
                );
                None
            }
        }
    } else {
        None
    };

    *sounds.lock().unwrap() = (sys, mic);
}

fn close_sound(sounds: &Arc<Mutex<(Option<AudioInput>, Option<AudioInput>)>>) {
    let mut guard = sounds.lock().unwrap();
    guard.0 = None;
    guard.1 = None;
}
