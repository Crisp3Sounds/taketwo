//! The formats Taketwo saves in, and what to ask FFmpeg for.

pub struct Format {
    pub id: &'static str,
    pub name: &'static str,
    pub ext: &'static str,
    pub hint: &'static str,
    pub audio_only: bool,
}

const fn video(id: &'static str, name: &'static str, ext: &'static str, hint: &'static str) -> Format {
    Format { id, name, ext, hint, audio_only: false }
}

const fn sound(id: &'static str, name: &'static str, ext: &'static str, hint: &'static str) -> Format {
    Format { id, name, ext, hint, audio_only: true }
}

pub static FORMATS: [Format; 11] = [
    video("mp4", "MP4", ".mp4", "Plays everywhere. Saves instantly."),
    video("mkv", "MKV", ".mkv", "Good for editing and archiving. Saves instantly."),
    video("mov", "MOV", ".mov", "For Mac and Final Cut. Saves instantly."),
    video("webm", "WebM", ".webm", "For websites. Takes a while to convert."),
    video("avi", "AVI", ".avi", "For older software."),
    video("wmv", "WMV", ".wmv", "For older Windows software and PowerPoint."),
    video("gif", "GIF", ".gif", "Loops, no sound. Best under 30 seconds."),
    video("webp", "Animated WebP", ".webp", "Like GIF, but smaller and sharper."),
    sound("mp3", "MP3", ".mp3", "Sound only."),
    sound("m4a", "M4A", ".m4a", "Sound only."),
    sound("wav", "WAV", ".wav", "Sound only, uncompressed."),
];

pub fn format(id: &str) -> &'static Format {
    FORMATS.iter().find(|f| f.id == id).unwrap_or(&FORMATS[0])
}

type Args = Vec<String>;

fn strings<const N: usize>(a: [&str; N]) -> Args {
    a.map(String::from).to_vec()
}

fn quiet() -> Args {
    strings(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
}

/// `quality`: 0 small, 1 balanced, 2 high.
pub fn encoder(name: &str, quality: usize, fps: u32) -> Args {
    let q = ["28", "23", "18"][quality.min(2)];
    let mut a = strings(["-c:v", name]);
    a.extend(match name {
        "h264_nvenc" => strings(["-preset", if fps > 60 { "p2" } else { "p4" }, "-rc", "vbr", "-cq", q, "-b:v", "0"]),
        "h264_amf" => strings(["-quality", if fps > 60 { "speed" } else { "balanced" }, "-rc", "cqp", "-qp_i", q, "-qp_p", q]),
        "h264_qsv" => strings(["-preset", if fps > 60 { "veryfast" } else { "faster" }, "-global_quality", q]),
        _ => strings(["-preset", if fps > 120 { "ultrafast" } else if fps > 60 { "superfast" } else { "veryfast" }, "-crf", q]),
    });
    a.extend(["-g".into(), (fps * 2).to_string()]);
    a
}

pub fn record(input: &str, output: &str, encoder_name: &str, quality: usize, fps: u32, audio: bool) -> Args {
    let mut a = quiet();
    a.extend(strings(["-probesize", "100M", "-analyzeduration", "0", "-f", "matroska", "-i", input, "-map", "0:v"]));
    if audio {
        a.extend(strings(["-map", "0:a"]));
    }
    a.extend(strings(["-fps_mode", "cfr", "-r", &fps.to_string()]));
    a.extend(encoder(encoder_name, quality, fps));
    if audio {
        a.extend(strings(["-c:a", "pcm_s16le"]));
    }
    a.extend(strings(["-max_muxing_queue_size", "4096", "-flush_packets", "1", "-f", "nut", output]));
    a
}

/// One or more FFmpeg runs that turn the master recording into the requested format.
pub fn export(master: &str, output: &str, format: &str, audio: bool, scratch: &str) -> Vec<Args> {
    const SMALL: &str = "scale='min(960,iw)':-2:flags=lanczos";
    let run = |parts: &[&[&str]]| {
        let mut a = quiet();
        a.extend(strings(["-progress", "pipe:1", "-i", master]));
        a.extend(parts.iter().copied().flatten().map(|s| s.to_string()));
        a
    };
    let with = |codec: &'static [&'static str]| -> Vec<&str> { if audio { [&["-map", "0:a"], codec].concat() } else { Vec::new() } };
    let (aac, v, out) = (with(&["-c:a", "aac", "-b:a", "192k"]), ["-map", "0:v"], [output]);
    match format {
        "mkv" => vec![run(&[&v, &aac, &["-c:v", "copy"], &out])],
        "webm" => vec![run(&[
            &v,
            &with(&["-c:a", "libopus", "-b:a", "160k"]),
            &["-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0", "-deadline", "realtime", "-cpu-used", "6", "-row-mt", "1", "-tile-columns", "2"],
            &out,
        ])],
        "avi" => vec![run(&[&v, &with(&["-c:a", "libmp3lame", "-b:a", "192k"]), &["-c:v", "mpeg4", "-vtag", "xvid", "-q:v", "3"], &out])],
        "wmv" => vec![run(&[&v, &with(&["-c:a", "wmav2", "-b:a", "192k"]), &["-c:v", "wmv2", "-q:v", "3"], &out])],
        "gif" => {
            let palette = format!("fps=15,{SMALL},palettegen=stats_mode=diff");
            let paint = format!("fps=15,{SMALL}[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle");
            vec![
                run(&[&["-vf", &palette, "-update", "1", "-frames:v", "1", scratch]]),
                run(&[&["-i", scratch, "-lavfi", &paint, "-an"], &out]),
            ]
        }
        "webp" => {
            let smaller = format!("fps=20,{SMALL}");
            vec![run(&[&["-an", "-vf", &smaller, "-c:v", "libwebp_anim", "-quality", "75", "-compression_level", "3", "-loop", "0"], &out])]
        }
        "mp3" => vec![run(&[&with(&["-c:a", "libmp3lame", "-q:a", "2"]), &out])],
        "m4a" => vec![run(&[&aac, &out])],
        "wav" => vec![run(&[&with(&["-c:a", "pcm_s16le"]), &out])],
        _ => vec![run(&[&v, &aac, &["-c:v", "copy", "-movflags", "+faststart"], &out])], // mp4 and mov
    }
}
