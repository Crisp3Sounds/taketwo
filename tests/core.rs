use std::process::{Command, Stdio};
use taketwo_core::{SAMPLE_RATE, formats, mkv::*, pixels::*, resample::Resampler, timeline::*};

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

#[test]
fn records_and_exports_every_format() {
    let dir = std::env::temp_dir().join("taketwo-test");
    std::fs::create_dir_all(&dir).unwrap();
    let file = |n: &str| dir.join(n).to_str().unwrap().to_owned();
    let (w, h) = (640, 360);
    for fps in [60u32, 240] {
        let master = file(&format!("m{fps}.nut"));
        let args: Vec<_> = formats::record("pipe:0", &master, "libx264", 1, fps, true).into_iter().filter(|a| a != "-nostdin").collect();
        let mut p = Command::new("ffmpeg").args(args).stdin(Stdio::piped()).spawn().expect("ffmpeg");
        let mut m = MkvWriter::new(p.stdin.take().unwrap());
        m.write_header(w, h, true).unwrap();
        let (mut nv, mut sound) = (vec![0; w * h * 3 / 2], 0u64);
        for n in 0..u64::from(fps) * 3 {
            if n > u64::from(fps) && n < u64::from(fps) * 2 && n % u64::from(fps / 5) != 0 {
                continue; // an unchanged screen is only sent now and then
            }
            let px: Vec<u32> = (0..w * h).map(|i| if (i % w).abs_diff((n * 4) as usize % w) < 20 { 0xFFFFFF00 } else { 0xFF336699 }).collect();
            bgra_to_nv12(Bgra { data: &picture(&px, w), stride: w * 4, width: w, height: h }, w, h, &mut nv);
            m.write_block(VIDEO, n * 1000 / u64::from(fps), &nv).unwrap();
            while sound * 10 + 300 <= n * 1000 / u64::from(fps) {
                m.write_block(AUDIO, sound * 10, &[0; 480 * 8]).unwrap();
                sound += 1;
            }
        }
        drop(m);
        assert!(p.wait().unwrap().success());
        for f in &formats::FORMATS {
            let out = file(&format!("x{}", f.ext));
            for a in formats::export(&master, &out, f.id, true, &file("pal.png")) {
                ffmpeg(&a);
            }
            if f.id == "mp4" {
                assert_eq!(probe(&out, "stream=r_frame_rate,nb_read_packets"), format!("{fps}/1|{}", fps * 3));
            }
        }
    }
}
