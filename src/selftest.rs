//! `Taketwo.exe --self-test` records for a few seconds in different ways and writes down how it went.
//! It runs on GitHub's Windows machines for every change, and can be run by hand on a PC with problems.

use crate::win::{
    Handle, audio, ffmpeg,
    grab::{Grabber, Wgc},
    recorder::{Event, Options, Recorder, Take},
    targets::{self, Target},
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, mpsc},
    time::Duration,
};
use taketwo_core::formats::{FORMATS, Hide};
use windows::{
    Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    core::w,
};

struct Report {
    file: fs::File,
    failures: i32,
}

impl Report {
    fn say(&mut self, ok: bool, text: impl std::fmt::Display) {
        self.failures += i32::from(!ok);
        let _ = writeln!(self.file, "{} {text}", if ok { "ok  " } else { "FAIL" });
    }
}

static NEVER: AtomicBool = AtomicBool::new(false);

/// A small window that never stands still, so there is always something new to record.
fn moving_window() -> Handle {
    let (tell, ready) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        let Ok(w) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("STATIC"), w!("0"), WS_POPUP | WS_VISIBLE | WS_BORDER, 200, 150, 320, 240, None, None, None, None) else { return };
        let _ = tell.send(Handle(w.0 as _));
        for n in 0u64.. {
            let _ = SetWindowTextW(w, &crate::win::wide(format!("{n}\n{}", "#".repeat(n as usize % 40))));
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    });
    ready.recv().unwrap_or_default()
}

pub fn run() -> i32 {
    let out = std::env::args().nth(2).map_or_else(|| ffmpeg::home().join("self-test"), PathBuf::from);
    let _ = fs::create_dir_all(&out);
    let Ok(file) = fs::File::create(out.join("report.txt")) else { return 100 };
    let mut r = Report { file, failures: 0 };
    let screens = targets::monitors();
    r.say(!screens.is_empty(), format_args!("screens: {screens:?}"));
    r.say(true, format_args!("windows: {:?}", targets::windows()));
    r.say(true, format_args!("microphones: {:?}", audio::microphones()));
    r.say(ffmpeg::path().is_ok(), "FFmpeg unpacks");
    r.say(true, format_args!("encoder: {}", ffmpeg::best_encoder()));
    let small = moving_window();
    std::thread::sleep(Duration::from_millis(500));

    let whole = Target::Monitors(screens);
    match Wgc::new(&whole, true, 60) {
        Ok(mut g) => {
            let mut got = 0;
            for _ in 0..100 {
                if g.grab(&mut |_| {}).unwrap_or(false) {
                    got += 1;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            r.say(got > 10, format_args!("graphics capture: {got} pictures in a second, {:?}", g.size()));
        }
        Err(e) => r.say(true, format_args!("graphics capture isn't available here: {e}")),
    }

    let mut last = None;
    for (name, target, fps, helpers) in [
        ("screen", whole.clone(), 60, false),
        ("screen", whole.clone(), 144, false),
        ("window", Target::Window(small), 60, false),
        ("tutorial window", Target::Window(small), 60, true),
        ("tutorial screen", whole.clone(), 60, true),
    ] {
        match record(target, fps, helpers) {
            Ok(t) => {
                let facts = ffmpeg::measure(&t.master);
                let good = (t.seconds - 3.0).abs() < 0.5 && facts.is_some_and(|f| (f.seconds - t.seconds).abs() < 0.06 && f.size == t.size && f.fps == t.fps && f.tracks == t.tracks);
                r.say(good, format_args!("{name} at {fps}: {t:?}, measured {facts:?}"));
                if helpers {
                    let _ = ffmpeg::export(&t.master, &out.join(format!("{name}.mp4")), &FORMATS[0], t.tracks, t.seconds, &|_| {}, &NEVER);
                }
                if let Some(old) = last.replace(t) {
                    let old: Take = old;
                    let _ = fs::remove_file(old.master);
                }
            }
            Err(e) => r.say(false, format_args!("{name} at {fps}: {e}")),
        }
    }
    match replay(whole) {
        Ok((t, left)) => {
            let facts = ffmpeg::measure(&t.master);
            let good = (4.0..6.6).contains(&t.seconds) && facts.is_some_and(|f| (f.seconds - t.seconds).abs() < 0.1);
            r.say(good && !left, format_args!("instant replay of 4 of 9 seconds: {t:?}, measured {facts:?}, pieces left behind: {left}"));
            let _ = fs::remove_file(&t.master);
        }
        Err(e) => r.say(false, format_args!("instant replay: {e}")),
    }
    if let Some(t) = last {
        saving(&mut r, &t, &out);
        let _ = fs::remove_file(&t.master);
    }
    r.failures
}

fn saving(r: &mut Report, t: &Take, out: &Path) {
    for f in &FORMATS {
        let file = out.join(format!("test{}", f.ext));
        let _ = fs::remove_file(&file);
        let good = ffmpeg::export(&t.master, &file, f, t.tracks, t.seconds, &|_| {}, &NEVER).is_ok();
        r.say(good, format_args!("{}: {} bytes", f.name, fs::metadata(&file).map_or(0, |m| m.len())));
    }
    r.say(ffmpeg::still(&t.master).is_some(), "still picture");
    let Some(facts) = ffmpeg::measure(&t.master) else { return };
    for bytes in [50_000, 10_000_000] {
        let file = out.join("fit.mp4");
        let _ = fs::remove_file(&file);
        let good = ffmpeg::fit(&t.master, &file, bytes, facts, &|_| {}, &NEVER).is_ok();
        let got = fs::metadata(&file).map_or(0, |m| m.len());
        r.say(good && got > 0 && got <= bytes, format_args!("made to fit {bytes} bytes: {got}"));
    }
    let edited = ffmpeg::session().join("self-test-edit.nut");
    let hide = |x, black| Hide { x, y: 0.3, width: 0.2, height: 0.3, from: 0.0, to: 1.0, black };
    let good = ffmpeg::edit(&t.master, &edited, (0.5, 1.5), &[hide(0.1, false), hide(0.6, true)], facts, &|_| {}, &NEVER).is_ok();
    let made = ffmpeg::measure(&edited);
    r.say(good && made.is_some_and(|f| (f.seconds - 1.5).abs() < 0.05 && f.tracks == t.tracks), format_args!("edited: {made:?}"));
    let _ = fs::remove_file(edited);
}

fn options(target: Target, fps: u32) -> Options {
    Options {
        target,
        cursor: true,
        system_sound: true,
        microphone: true,
        microphone_id: None,
        fps,
        quality: 1,
        separate: true,
        clicks: false,
        keys: false,
        zoom: false,
        ours: Vec::new(),
        replay: None,
    }
}

const WAIT: Duration = Duration::from_secs(60);

fn start(options: Options) -> Result<(Recorder, mpsc::Receiver<Event>), String> {
    let (tell, events) = mpsc::channel();
    let recorder = Recorder::start(options, move |e| _ = tell.send(e));
    match events.recv_timeout(WAIT).map_err(|e| e.to_string())? {
        Event::Started => Ok((recorder, events)),
        Event::Finished(Err(e)) => Err(e.0),
        Event::Finished(Ok(_)) => Err("finished before it started".into()),
    }
}

fn finish(recorder: &Recorder, events: &mpsc::Receiver<Event>) -> Result<Take, String> {
    recorder.stop();
    match events.recv_timeout(WAIT).map_err(|e| e.to_string())? {
        Event::Finished(done) => done.map_err(|e| e.0),
        Event::Started => Err("started twice".into()),
    }
}

fn record(target: Target, fps: u32, helpers: bool) -> Result<Take, String> {
    let mut o = options(target, fps);
    (o.clicks, o.keys, o.zoom) = (helpers, helpers, helpers);
    let (recorder, events) = start(o)?;
    if helpers {
        let _ = unsafe { SetCursorPos(330, 260) };
        std::thread::sleep(Duration::from_millis(500));
        // A click, a key and zooming in, spread over the second before the pause and the two after it.
        press(&[mouse(MOUSEEVENTF_LEFTDOWN)]);
        std::thread::sleep(Duration::from_millis(200));
        press(&[mouse(MOUSEEVENTF_LEFTUP)]);
        std::thread::sleep(Duration::from_millis(100));
        press(&[key(VK_CONTROL, false), key(VK_F8, false)]);
        std::thread::sleep(Duration::from_millis(100));
        press(&[key(VK_F8, true), key(VK_CONTROL, true)]);
        std::thread::sleep(Duration::from_millis(100));
        recorder.toggle_zoom();
    } else {
        std::thread::sleep(Duration::from_secs(1));
    }
    // A pause must not end up in the video.
    recorder.toggle_pause();
    std::thread::sleep(Duration::from_millis(700));
    recorder.toggle_pause();
    std::thread::sleep(Duration::from_secs(2));
    finish(&recorder, &events)
}

fn replay(target: Target) -> Result<(Take, bool), String> {
    let mut o = options(target, 30);
    o.replay = Some(4);
    let (recorder, events) = start(o)?;
    std::thread::sleep(Duration::from_secs(9));
    let made = recorder.save_replay(4.0).map_err(|e| e.0);
    let _ = finish(&recorder, &events);
    let left = fs::read_dir(ffmpeg::session().join("replay")).is_ok_and(|mut d| d.next().is_some());
    Ok((made?, left))
}

fn mouse(flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } } }
}

fn key(k: VIRTUAL_KEY, up: bool) -> INPUT {
    let flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: flags, ..Default::default() } } }
}

fn press(inputs: &[INPUT]) {
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
}
