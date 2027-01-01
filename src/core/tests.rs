use super::audio_timeline::{AudioSource, AudioTimeline};
use super::formats::{FfmpegArgs, Format};
use super::mkv_writer::{MkvWriter, SAMPLE_RATE};
use super::pixels::{bgra_to_nv12, fit_into};

#[test]
fn format_list_is_consistent() {
    let mut ids: Vec<&str> = Format::ALL.iter().map(|f| f.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), Format::ALL.len(), "format ids must be unique");
    for f in Format::ALL {
        assert!(f.ext.starts_with('.'), "{} needs an extension", f.id);
        assert!(!f.name.is_empty() && !f.hint.is_empty());
        assert_eq!(Format::get(f.id).id, f.id);
    }
    assert_eq!(Format::get("not-a-format").id, "mp4");
}

#[test]
fn every_format_builds_export_commands() {
    for f in Format::ALL {
        let runs = FfmpegArgs::export("master.nut", "out", f.id, true, "palette.png")
            .unwrap_or_else(|e| panic!("{}: {e}", f.id));
        assert!(!runs.is_empty(), "{} produced no commands", f.id);
        for run in &runs {
            assert!(
                run.iter().any(|a| a == "master.nut"),
                "{} misses input",
                f.id
            );
            assert!(
                run.iter().any(|a| a == "-progress"),
                "{} should report progress",
                f.id
            );
        }
        let last = runs.last().unwrap();
        assert!(last.iter().any(|a| a == "out"), "{} misses output", f.id);
    }
    assert!(FfmpegArgs::export("master.nut", "out", "nope", false, "p").is_err());
}

#[test]
fn video_exports_drop_audio_when_recording_has_none() {
    for id in ["mp4", "mkv", "mov", "webm"] {
        let runs = FfmpegArgs::export("m.nut", "o", id, false, "p").unwrap();
        assert!(
            !runs[0].iter().any(|a| a == "0:a"),
            "{id} mapped audio for a silent recording"
        );
        let with_audio = FfmpegArgs::export("m.nut", "o", id, true, "p").unwrap();
        assert!(
            with_audio[0].iter().any(|a| a == "0:a"),
            "{id} did not map audio"
        );
    }
}

#[test]
#[ignore = "requires FFmpeg with libx264, set TAKETWO_TEST_FFMPEG"]
fn stream_preserves_color_in_decoded_video() {
    use std::process::Command;
    let ffmpeg = std::env::var_os("TAKETWO_TEST_FFMPEG").expect("set TAKETWO_TEST_FFMPEG");
    let dir = std::env::temp_dir().join(format!("taketwo-color-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(&ffmpeg)
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    run(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=1920x1080:rate=60",
        "-t",
        "1",
        "-c:v",
        "ffv1",
        "source.mkv",
    ]);
    for local in [None, Some("copy.mkv")] {
        let name = if local.is_some() {
            "tee.flv"
        } else {
            "direct.flv"
        };
        let args = FfmpegArgs::stream("source.mkv", name, 6000, 60, false, local);
        run(&args.iter().map(String::as_str).collect::<Vec<_>>());
        for file in [Some(name), local].into_iter().flatten() {
            let rgb = run(&[
                "-i",
                file,
                "-ss",
                "0.5",
                "-frames:v",
                "1",
                "-vf",
                "scale=64:36",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "pipe:1",
            ]);
            assert_eq!(rgb.len(), 64 * 36 * 3);
            let colorful = rgb
                .chunks_exact(3)
                .filter(|p| p[0].abs_diff(p[1]) > 80)
                .count();
            assert!(colorful > 500, "{file} lost the test pattern colors");
            std::fs::remove_file(dir.join(file)).unwrap();
        }
    }
    std::fs::remove_file(dir.join("source.mkv")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn stream_commands_target_rtmp_with_low_latency_cbr() {
    let plain = FfmpegArgs::stream(
        "inpipe",
        "rtmps://live.example/app/key",
        6000,
        60,
        true,
        None,
    );
    assert!(plain.windows(2).any(|w| w[0] == "-f" && w[1] == "flv"));
    assert!(plain.contains(&"rtmps://live.example/app/key".to_string()));
    assert!(plain.contains(&"zerolatency".to_string()));
    for flag in ["-b:v", "-minrate", "-maxrate"] {
        assert!(plain.windows(2).any(|w| w[0] == flag && w[1] == "6000k"));
    }
    assert!(
        plain
            .windows(2)
            .any(|w| w[0] == "-bufsize" && w[1] == "12000k")
    );
    assert!(plain.iter().any(|a| a.contains("nal-hrd=cbr")));
    assert!(
        plain
            .windows(2)
            .any(|w| w[0] == "-rtmp_live" && w[1] == "live")
    );
    assert!(
        plain
            .windows(2)
            .any(|w| w[0] == "-flvflags" && w[1] == "no_duration_filesize")
    );
    assert!(plain.windows(2).any(|w| w[0] == "-c:a" && w[1] == "aac"));
    assert!(plain.contains(&"matroska".to_string()));

    let both = FfmpegArgs::stream(
        "inpipe",
        "rtmp://srv/app/key",
        4000,
        30,
        false,
        Some("live-1.mkv"),
    );
    assert!(both.windows(2).any(|w| w[0] == "-f" && w[1] == "tee"));
    assert!(
        both.iter()
            .any(|a| a.contains("[f=flv]rtmp://srv/app/key|[f=matroska]live-1.mkv"))
    );
    assert!(!both.iter().any(|a| a.contains("onfail=ignore")));
    assert!(
        !both.iter().any(|a| a == "0:a"),
        "silent stream should not map audio"
    );
    for flag in ["-b:v", "-minrate", "-maxrate"] {
        assert!(both.windows(2).any(|w| w[0] == flag && w[1] == "4000k"));
    }
    assert!(
        both.windows(2)
            .any(|w| w[0] == "-bufsize" && w[1] == "8000k")
    );
}

#[test]
fn gif_export_needs_two_passes() {
    let runs = FfmpegArgs::export("m.nut", "o.gif", "gif", false, "palette.png").unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs[0].iter().any(|a| a.contains("palettegen")));
    assert!(runs[1].iter().any(|a| a.contains("paletteuse")));
}

#[test]
fn encoder_quality_changes_with_setting() {
    let low = FfmpegArgs::encoder("libx264", 0, 60);
    let high = FfmpegArgs::encoder("libx264", 2, 60);
    let crf = |args: &[String]| -> String {
        let at = args.iter().position(|a| a == "-crf").unwrap();
        args[at + 1].clone()
    };
    assert_ne!(crf(&low), crf(&high));
    let fast = FfmpegArgs::encoder("libx264", 1, 144);
    assert!(fast.contains(&"ultrafast".to_string()));
    let slow = FfmpegArgs::encoder("libx264", 1, 30);
    assert!(slow.contains(&"veryfast".to_string()));
}

#[test]
fn audio_timeline_mixes_sources_on_the_same_clock() {
    let timeline = AudioTimeline::new();
    let music = AudioSource::new();
    let mic = AudioSource::new();
    let frames = SAMPLE_RATE as usize; // one second

    let music_samples: Vec<f32> = vec![0.25; frames * 2];
    let mut mic_samples = vec![0.0f32; frames * 2];
    for i in 0..480 {
        mic_samples[i * 2] = 0.5;
        mic_samples[i * 2 + 1] = 0.5;
    }

    timeline.add(&music, frames as i64, &music_samples);
    timeline.add(&mic, frames as i64, &mic_samples);

    let mut out = vec![0f32; 512 * 2];
    timeline.read(&mut out);
    for i in 0..480 {
        assert!(
            (out[i * 2] - 0.75).abs() < 1e-5,
            "frame {i}: {}",
            out[i * 2]
        );
        assert!((out[i * 2 + 1] - 0.75).abs() < 1e-5);
    }
    for i in 480..512 {
        assert!(
            (out[i * 2] - 0.25).abs() < 1e-5,
            "frame {i}: {}",
            out[i * 2]
        );
    }
    assert_eq!(timeline.position(), 512);
    assert!(music.peak() >= 0.25);
}

#[test]
fn audio_timeline_clamps_when_sources_add_up() {
    let timeline = AudioTimeline::new();
    let a = AudioSource::new();
    let b = AudioSource::new();
    let one = vec![0.8f32; 32]; // 16 stereo frames
    timeline.add(&a, 16, &one);
    let mut first = vec![0f32; 32];
    timeline.read(&mut first);
    assert!(first.iter().all(|s| (*s - 0.8).abs() < 1e-5));

    timeline.add(&a, 32, &one);
    timeline.add(&b, 32, &one);
    let mut second = vec![0f32; 32];
    timeline.read(&mut second);
    assert!(
        second.iter().all(|s| *s == 1.0),
        "sum of two 0.8 sources should clamp to 1.0"
    );
}

#[test]
fn mkv_writer_emits_a_valid_live_matroska_stream() {
    let mut buf = Vec::new();
    {
        let mut writer = MkvWriter::new(&mut buf, 640, 360, true);
        writer.write_header().unwrap();
        let frame = vec![0x5Au8; 640 * 360 * 3 / 2];
        writer.write_block(1, 0, &frame).unwrap();
        writer.write_block(1, 33, &frame).unwrap();
        writer.write_block(2, 40, &[0u8; 16]).unwrap();
        writer.flush().unwrap();
    }
    assert_eq!(&buf[..4], &[0x1A, 0x45, 0xDF, 0xA3], "EBML header missing");
    let text = String::from_utf8_lossy(&buf);
    assert!(text.contains("matroska"));
    assert!(text.contains("V_UNCOMPRESSED"));
    assert!(text.contains("A_PCM/FLOAT/IEEE"));
    assert!(text.contains("NV12"));
    assert!(
        buf.windows(4).any(|w| w == [0x1F, 0x43, 0xB6, 0x75]),
        "cluster missing"
    );
    assert!(buf.len() > 640 * 360 * 3 / 2 * 2);
}

#[test]
fn nv12_conversion_matches_bt709_limited_range() {
    let mut dst = vec![0u8; 8 * 8 * 3 / 2];
    let black = vec![0u8; 8 * 8 * 4];
    unsafe {
        bgra_to_nv12(black.as_ptr(), 8 * 4, 8, 8, &mut dst);
    }
    assert!(
        dst[..64].iter().all(|&y| y == 16),
        "black luma should be 16"
    );
    assert!(
        dst[64..].iter().all(|&c| c == 128),
        "black chroma should be 128"
    );

    let white = vec![0xFFu8; 8 * 8 * 4];
    unsafe {
        bgra_to_nv12(white.as_ptr(), 8 * 4, 8, 8, &mut dst);
    }
    assert!(
        dst[..64].iter().all(|&y| y == 235),
        "white luma should be 235"
    );
    assert!(
        dst[64..].iter().all(|&c| c == 128),
        "white chroma should be 128"
    );

    // Pure red (B=0, G=0, R=255 in BGRA)
    let mut red = vec![0u8; 8 * 8 * 4];
    for px in red.chunks_exact_mut(4) {
        px[2] = 255;
        px[3] = 255;
    }
    unsafe {
        bgra_to_nv12(red.as_ptr(), 8 * 4, 8, 8, &mut dst);
    }
    // Y = (16*0 + 157*0 + 47*255 + 16*256 + 128) >> 8 = 63
    assert!(dst[..64].iter().all(|&y| y == 63));
    // U ~ 102, V ~ 240 for BT.709 limited red
    assert!(
        dst[64] < 110 && dst[65] > 230,
        "red chroma was {} {}",
        dst[64],
        dst[65]
    );
}

#[test]
fn fit_into_adds_letterbox_and_keeps_colour() {
    let mut src = vec![0u8; 100 * 50 * 4];
    for px in src.chunks_exact_mut(4) {
        px[0] = 255; // blue in BGRA
        px[3] = 255;
    }
    let mut dst = vec![0u8; 50 * 50 * 4];
    unsafe {
        fit_into(src.as_ptr(), 100 * 4, 100, 50, &mut dst, 50, 50);
    }
    // 100x50 in a 50x50 box becomes 50x25 centered vertically.
    assert!(
        dst[..12 * 50 * 4].iter().all(|&v| v == 0),
        "top bars should be black"
    );
    let mid = (12 * 50 + 25) * 4;
    assert_eq!(&dst[mid..mid + 4], &[255, 0, 0, 255], "blue pixel expected");
    let row13 = (13 * 50 + 10) * 4;
    assert_eq!(&dst[row13..row13 + 4], &[255, 0, 0, 255]);
    let last_row = (35 * 50 + 25) * 4;
    assert_eq!(&dst[last_row..last_row + 4], &[255, 0, 0, 255]);
    let bottom = (38 * 50 + 25) * 4;
    assert_eq!(
        &dst[bottom..bottom + 4],
        &[0, 0, 0, 0],
        "bottom bars should be black"
    );
}
