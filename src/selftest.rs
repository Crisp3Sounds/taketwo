//! `Taketwo.exe --self-test` records for a few seconds in different ways and writes down how it went.
//! It runs on GitHub's Windows machines for every change, and can be run by hand on a PC with problems.

use crate::win::{
    audio, ffmpeg,
    grab::{Grabber, Wgc},
    recorder::{Event, Options, Recorder, Take},
    targets::{self, Target},
};
use std::{fs, io::Write, path::PathBuf, sync::{atomic::AtomicBool, mpsc}, time::Duration};
use taketwo_core::formats::FORMATS;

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

pub fn run() -> i32 {
    let out = std::env::args().nth(2).map_or_else(|| ffmpeg::home().join("self-test"), PathBuf::from);
    let _ = fs::create_dir_all(&out);
    let Ok(file) = fs::File::create(out.join("report.txt")) else { return 100 };
    let mut r = Report { file, failures: 0 };
    let screens = targets::monitors();
    let windows = targets::windows();
    r.say(!screens.is_empty(), format_args!("screens: {screens:?}"));
    r.say(true, format_args!("windows: {windows:?}"));
    r.say(true, format_args!("microphones: {:?}", audio::microphones()));
    r.say(ffmpeg::path().is_ok(), "FFmpeg unpacks");
    r.say(true, format_args!("encoder: {}", ffmpeg::best_encoder()));

    let whole = Target::Monitors(screens);
    match Wgc::new(&whole, true, 60) {
        Ok(mut g) => {
            let mut got = 0;
            for _ in 0..100 {
                let mut bright = 0usize;
                if g.grab(&mut |p| bright = p.data.iter().map(|&b| usize::from(b)).sum()).unwrap_or(false) {
                    got += 1;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            r.say(got > 0, format_args!("graphics capture: {got} pictures in a second, {:?}", g.size()));
        }
        Err(e) => r.say(true, format_args!("graphics capture isn't available here: {e}")),
    }

    let mut last = None;
    let mut targets = vec![("screen", whole)];
    targets.extend(windows.first().map(|w| ("window", Target::Window(w.handle))));
    for (name, target) in targets {
        for fps in [60, 144] {
            match record(target.clone(), fps) {
                Ok(t) => {
                    let near = (t.seconds - 3.0).abs() < 0.5;
                    let measured = ffmpeg::measure(&t.master);
                    let whole = measured.is_some_and(|(s, _)| (s - t.seconds).abs() < 0.3);
                    r.say(near && whole, format_args!("{name} at {fps}: {t:?}, measured {measured:?}"));
                    last = Some(t);
                }
                Err(e) => r.say(false, format_args!("{name} at {fps}: {e}")),
            }
        }
    }
    if let Some(t) = last {
        for f in &FORMATS {
            let file = out.join(format!("test{}", f.ext));
            let _ = fs::remove_file(&file);
            let good = ffmpeg::export(&t.master, &file, f, t.has_audio, t.seconds, &|_| {}, &AtomicBool::new(false)).is_ok();
            r.say(good || (f.audio_only && !t.has_audio), format_args!("{}: {} bytes", f.name, fs::metadata(&file).map_or(0, |m| m.len())));
        }
        r.say(ffmpeg::still(&t.master).is_some(), "still picture");
    }
    r.failures
}

fn record(target: Target, fps: u32) -> Result<Take, String> {
    let (tell, events) = mpsc::channel();
    let options = Options { target, cursor: true, system_sound: true, microphone: false, microphone_id: None, fps, quality: 1 };
    let recorder = Recorder::start(options, move |e| _ = tell.send(e));
    let wait = Duration::from_secs(60);
    match events.recv_timeout(wait).map_err(|e| e.to_string())? {
        Event::Started => {}
        Event::Finished(done) => return done.map_err(|e| e.0),
    }
    std::thread::sleep(Duration::from_secs(1));
    // A pause must not end up in the video.
    recorder.toggle_pause();
    std::thread::sleep(Duration::from_millis(700));
    recorder.toggle_pause();
    std::thread::sleep(Duration::from_secs(2));
    recorder.stop();
    match events.recv_timeout(wait).map_err(|e| e.to_string())? {
        Event::Finished(done) => done.map_err(|e| e.0),
        Event::Started => Err("started twice".into()),
    }
}
