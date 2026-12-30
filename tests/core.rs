use std::process::{Command, Stdio};
use taketwo_core::{SAMPLE_RATE, formats::{self, Output}, helpers::Helpers, mkv::*, pixels::*, resample::Resampler, timeline::*};

fn picture(px: &[u32], w: usize) -> Vec<u8> {
    assert!(px.len() % w == 0);
    px.iter().flat_map(|p| p.to_le_bytes()).collect()
}

#[test]
fn colors_match_the_bt709_formula() {
    let (w, h) = (70, 4);
    for c in [0xFFFF0000u32, 0xFF00FF00, 0xFF0000FF, 0xFFFFFFFF, 0xFF000000, 0xFF808080, 0xFF336699] {
        let data = picture(&vec![c; w * h], w);
        let mut nv = vec![0; w * h * 3 / 2];
        bgra_to_nv12(Bgra { data: &data, stride: w * 4, width: w, height: h }, w, h, &mut nv);
        let [b, g, r, _] = c.to_le_bytes().map(f64::from);
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let near = |got: u8, want: f64| assert!((f64::from(got) - want).abs() <= 1.0, "{c:x}: {got} {want}");
        for y in &nv[..w * h] {
            near(*y, 16.0 + l * 219.0 / 255.0);
        }
        for uv in nv[w * h..].chunks(2) {
            near(uv[0], 128.0 + (b - l) / 1.8556 * 224.0 / 255.0);
            near(uv[1], 128.0 + (r - l) / 1.5748 * 224.0 / 255.0);
        }
    }
}

#[test]
fn rows_land_where_they_belong_with_a_wide_stride() {
    let (w, h, stride) = (64, 640, 64 * 4 + 32);
    let mut data = vec![0; stride * h];
    for y in 0..h {
        for x in 0..w {
            data[y * stride + x * 4..][..3].fill((y % 200) as u8);
        }
    }
    let mut nv = vec![0; w * h * 3 / 2];
    bgra_to_nv12(Bgra { data: &data, stride, width: w, height: h }, w, h, &mut nv);
    for y in 0..h {
        assert!((f64::from(nv[y * w + 9]) - (16.0 + (y % 200) as f64 * 220.0 / 256.0)).abs() < 1.5, "row {y}");
    }
}

#[test]
fn a_resized_window_keeps_its_shape() {
    let data = vec![255; 100 * 50 * 4];
    let mut out = vec![9; 200 * 200 * 4];
    fit_into(Bgra { data: &data, stride: 400, width: 100, height: 50 }, &mut out, 200, 200);
    let at = |x: usize, y: usize| out[(y * 200 + x) * 4];
    assert_eq!([at(0, 0), at(100, 100), at(0, 50), at(0, 49), at(0, 149), at(0, 150)], [0, 255, 255, 0, 255, 0]);
}

#[test]
fn jittery_sound_has_no_gaps_and_silence_is_kept() {
    let (t, mut a) = (Timeline::default(), Source::default());
    let one = [[0.5; 2]; 960];
    for i in 1..=50i64 {
        t.add(&mut a, i * 960 + (i * 7919) % 2000, &one);
    }
    t.add(&mut a, 48_000 * 3, &one);
    let mut out = vec![[0.0; 2]; 48_000 * 3];
    t.read(&mut out);
    let first = out.iter().position(|v| v[0] != 0.0).unwrap();
    assert!(out[first..first + 47_000].iter().all(|v| v[0] == 0.5), "a gap after {first}");
    assert_eq!(out.last().unwrap()[0], 0.5);
    assert_eq!(out[48_000 * 2][0], 0.0);
}

#[test]
fn resampling_keeps_pitch_length_and_loudness() {
    for rate in [44_100, 96_000, 16_000, 48_000] {
        let mut r = Resampler::new(rate);
        let tone: Vec<[f32; 2]> = (0..rate * 2).map(|i| [(i as f32 * 1000.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5; 2]).collect();
        let mut out = Vec::new();
        for part in tone.chunks(rate / 100 + 3) {
            r.push(part, &mut out);
        }
        assert!((out.len() as i64 - SAMPLE_RATE as i64 * 2).abs() < 64, "{rate}: {}", out.len());
        // Compare against the best matching pure tone; what is left over is noise.
        let mid = &out[10_000..80_000];
        let (mut s, mut c) = (0.0f64, 0.0f64);
        let wave = |i: usize| (i as f64 * 1000.0 * std::f64::consts::TAU / SAMPLE_RATE as f64).sin_cos();
        for (i, v) in mid.iter().enumerate() {
            let (a, b) = wave(i);
            s += a * f64::from(v[0]);
            c += b * f64::from(v[0]);
        }
        let (s, c) = (s * 2.0 / mid.len() as f64, c * 2.0 / mid.len() as f64);
        let left: f64 = mid.iter().enumerate().map(|(i, v)| (f64::from(v[0]) - s * wave(i).0 - c * wave(i).1).powi(2)).sum::<f64>() / mid.len() as f64;
        assert!((s.hypot(c) - 0.5).abs() < 0.002, "{rate}: loudness {}", s.hypot(c));
        assert!(left.sqrt() < 0.0005, "{rate}: noise {}", left.sqrt());
    }
}

fn ffmpeg(args: &[String]) {
    let out = Command::new("ffmpeg").args(args).output().expect("ffmpeg");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && !text.to_lowercase().contains("error"), "{args:?}\n{text}");
}

fn probe(file: &str, what: &str) -> String {
    let a = ["-v", "error", "-count_packets", "-select_streams", "v", "-show_entries", what, "-of", "compact=nk=1:p=0", file];
    String::from_utf8(Command::new("ffprobe").args(a).output().unwrap().stdout).unwrap().trim().replace('\n', "|")
}

fn folder() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("taketwo-test");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Records a bar sliding over blue. Track 2 has a 440 Hz tone, track 3 is silent, and track 1 has both.
fn sample(name: &str, out: &Output, (w, h): (usize, usize), fps: u32, seconds: u64, tracks: usize) {
    let args: Vec<_> = formats::record("pipe:0", out, "libx264", 1, fps, tracks).into_iter().filter(|a| a != "-nostdin").collect();
    let mut p = Command::new("ffmpeg").args(args).stdin(Stdio::piped()).spawn().expect("ffmpeg");
    let mut m = MkvWriter::new(p.stdin.take().unwrap());
    m.write_header(w, h, tracks).unwrap();
    let (mut nv, mut sound) = (vec![0; w * h * 3 / 2], 0u64);
    for n in 0..u64::from(fps) * seconds {
        if n > u64::from(fps) && n < u64::from(fps) * 2 && n % u64::from(fps / 5) != 0 {
            continue; // an unchanged screen is only sent now and then
        }
        let px: Vec<u32> = (0..w * h).map(|i| if (i % w).abs_diff((n * 4) as usize % w) < 20 { 0xFFFFFF00 } else { 0xFF336699 }).collect();
        bgra_to_nv12(Bgra { data: &picture(&px, w), stride: w * 4, width: w, height: h }, w, h, &mut nv);
        m.write_block(VIDEO, n * 1000 / u64::from(fps), &nv).unwrap();
        while tracks > 0 && sound * 10 + 300 <= n * 1000 / u64::from(fps) {
            let tone: Vec<u8> = (0..480).flat_map(|i| [((sound * 480 + i) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3; 2]).flat_map(f32::to_le_bytes).collect();
            for t in 0..tracks as u8 {
                m.write_block(AUDIO + t, sound * 10, if t == 2 { &[0; 480 * 8] } else { &tone }).unwrap();
            }
            sound += 1;
        }
    }
    drop(m);
    assert!(p.wait().unwrap().success(), "{name}");
}

fn info(file: &str, stream: &str, what: &str) -> String {
    let a = ["-v", "error", "-select_streams", stream, "-show_entries", what, "-of", "compact=nk=1:p=0", file];
    String::from_utf8(Command::new("ffprobe").args(a).output().unwrap().stdout).unwrap().trim().replace('\n', "|")
}

#[test]
fn records_and_exports_every_format() {
    let dir = folder();
    let file = |n: &str| dir.join(n).to_str().unwrap().to_owned();
    for (fps, tracks) in [(60u32, 1), (240, 3)] {
        let master = file(&format!("m{fps}.nut"));
        sample("every format", &Output::File(&master), (640, 360), fps, 3, tracks);
        for f in &formats::FORMATS {
            let out = file(&format!("x{fps}{}", f.ext));
            for a in formats::export(&master, &out, f.id, tracks, &file("pal.png")) {
                ffmpeg(&a);
            }
            if f.id == "mp4" {
                assert_eq!(probe(&out, "stream=r_frame_rate,nb_read_packets"), format!("{fps}/1|{}", fps * 3));
            }
            let sounds = info(&out, "a", "stream=index").lines().flat_map(|l| l.split('|')).filter(|l| !l.is_empty()).count();
            let want = match f.id {
                "gif" | "webp" => 0,
                "mp4" | "mkv" | "mov" => tracks,
                _ => 1,
            };
            assert_eq!(sounds, want, "{}", f.id);
        }
        if tracks == 3 {
            assert_eq!(info(&file("x240.mkv"), "a", "stream_tags=title:stream_disposition=default"), "1|Everything|0|PC sound|0|Microphone");
        }
    }
}

#[test]
fn replay_pieces_join_without_a_seam() {
    let dir = folder();
    let file = |n: &str| dir.join(n).to_str().unwrap().to_owned();
    sample("pieces", &Output::Pieces(&file("p%06d.nut"), &file("p.csv")), (640, 360), 60, 9, 1);
    let list = std::fs::read_to_string(file("p.csv")).unwrap();
    let rows: Vec<Vec<&str>> = list.lines().map(|l| l.split(',').collect()).collect();
    assert!(rows.len() >= 8, "{list}");
    let text = formats::pieces(rows[3..7].iter().map(|r| (dir.join(r[0]).to_string_lossy().into_owned(), r[2].parse::<f64>().unwrap() - r[1].parse::<f64>().unwrap())));
    std::fs::write(file("join.txt"), text).unwrap();
    ffmpeg(&formats::join(&file("join.txt"), &file("joined.nut")));
    let out = file("joined.mp4");
    for a in formats::export(&file("joined.nut"), &out, "mp4", 1, "") {
        ffmpeg(&a);
    }
    let long: f64 = rows[6][2].parse::<f64>().unwrap() - rows[3][1].parse::<f64>().unwrap();
    assert_eq!(probe(&out, "stream=nb_read_packets"), format!("{}", (long * 60.0).round()));
    // A gap or overlap in the tone would show up as a click, so look for jumps between samples.
    let raw = Command::new("ffmpeg").args(["-v", "error", "-i", &file("joined.nut"), "-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]).output().unwrap().stdout;
    let s: Vec<i32> = raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).into()).collect();
    assert!((s.len() as f64 / 48_000.0 - long).abs() < 0.1, "{} {long}", s.len());
    let most = s.windows(2).map(|w| (w[1] - w[0]).abs()).max().unwrap();
    assert!(most < 700, "a jump of {most}");
}

#[test]
fn fits_a_size() {
    let dir = folder();
    let file = |n: &str| dir.join(n).to_str().unwrap().to_owned();
    ffmpeg(&["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=60:d=12,noise=alls=30:allf=t", "-f", "lavfi", "-i", "anoisesrc=d=12", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "pcm_s16le", &file("noisy.nut")].map(String::from));
    for mb in [1.0, 4.0] {
        let bytes = (mb * 1_000_000.0) as u64;
        let f = formats::plan(bytes, 12.0, (1280, 720), 60.0, true).unwrap();
        for a in formats::fit(&file("noisy.nut"), &file("fit.mp4"), &f, &file("fit-notes")) {
            ffmpeg(&a);
        }
        let got = std::fs::metadata(file("fit.mp4")).unwrap().len();
        assert!(got <= bytes && got > bytes * 7 / 10, "{mb} MB: {got} with {f:?}");
    }
    assert!(formats::plan(1_000_000, 3600.0, (1920, 1080), 60.0, true).is_none());
    // Plenty of room changes nothing.
    let f = formats::plan(100_000_000, 10.0, (1920, 1080), 60.0, true).unwrap();
    assert_eq!((f.width, f.height, f.fps), (1920, 1080, 60.0));
    let f = formats::plan(10_000_000, 120.0, (2560, 1440), 144.0, true).unwrap();
    assert!(f.height <= 720 && f.fps == 30.0, "{f:?}");
}

#[test]
fn hiding_covers_only_its_place_and_time() {
    let dir = folder();
    let file = |n: &str| dir.join(n).to_str().unwrap().to_owned();
    ffmpeg(&["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=4", "-c:v", "libx264", "-qp", "0", &file("plain.nut")].map(String::from));
    let one = |black, x| formats::Hide { x, y: 0.5, width: 0.2, height: 0.25, from: 1.5, to: 2.5, black };
    ffmpeg(&formats::edit(&file("plain.nut"), &file("hidden.nut"), 1.0, 2.0, &[one(true, 0.1), one(false, 0.6)], (640, 360), 30.0, "libx264", 0));
    assert_eq!(probe(&file("hidden.nut"), "stream=nb_read_packets"), "60");
    let frame = |f: &str, t: &str| Command::new("ffmpeg").args(["-v", "error", "-ss", t, "-i", &file(f), "-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", "-"]).output().unwrap().stdout;
    let differ = |a: &[u8], b: &[u8], x: usize, y: usize| {
        let mut sum = 0;
        for j in 0..60 {
            for i in 0..100 {
                sum += i32::from(a[(y + j) * 640 + x + i]).abs_diff(b[(y + j) * 640 + x + i].into());
            }
        }
        sum / 6000
    };
    let (before, during) = (frame("hidden.nut", "0.2"), frame("hidden.nut", "1.0"));
    let (was_before, was_during) = (frame("plain.nut", "1.2"), frame("plain.nut", "2.0"));
    assert!(differ(&before, &was_before, 80, 200) < 8 && differ(&before, &was_before, 400, 200) < 8);
    assert!(differ(&during, &was_during, 80, 200) > 30 && differ(&during, &was_during, 400, 200) > 15);
    assert!(differ(&during, &was_during, 250, 200) < 8, "outside stays as it was");
    assert!(during[210 * 640 + 100] < 20, "black");
}

#[test]
fn helpers_draw_and_settle() {
    let size = (1920, 1080);
    let mut h = Helpers::default();
    assert!(!h.step(0.1, (500.0, 400.0), None, size) && h.view(size).is_none());
    h.click(500.0, 400.0, true);
    assert!(h.step(0.2, (500.0, 400.0), Some(true), size));
    let mut nv = vec![16; 1920 * 1080 * 3 / 2];
    h.paint(&mut Nv12::new(&mut nv, 1920, 1080), size);
    assert!(nv[400 * 1920 + 500] > 60 && nv[400 * 1920 + 700] == 16);
    assert!(h.step(1.0, (500.0, 400.0), None, size), "one more to wipe it away");
    assert!(!h.step(1.1, (510.0, 400.0), None, size));
    h.toggle_zoom();
    for i in 0..200 {
        h.step(1.2 + f64::from(i) / 60.0, (1900.0, 1070.0), None, size);
    }
    let [x, y, w, t] = h.view(size).unwrap();
    assert!((w - 960.0).abs() < 0.1 && (t - 540.0).abs() < 0.1 && x + w <= 1920.0 && y + t <= 1080.0 && x > 900.0);
    assert!(!h.step(4.6, (1900.0, 1070.0), None, size), "still zoomed, nothing moves");
    h.toggle_zoom();
    for i in 0..60 {
        h.step(4.7 + f64::from(i) / 60.0, (1900.0, 1070.0), None, size);
    }
    assert!(h.view(size).is_none());
}
