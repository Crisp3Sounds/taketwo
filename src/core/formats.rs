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

/// Where a recording goes: one file, or many short pieces that instant replay can throw away again.
pub enum Output<'a> {
    File(&'a str),
    /// The pattern for the pieces' names, and a list of the finished ones.
    Pieces(&'a str, &'a str),
}

/// `tracks`: how many sound tracks there are. The first always has everything.
pub fn record(input: &str, output: &Output, encoder_name: &str, quality: usize, fps: u32, tracks: usize) -> Args {
    let mut a = quiet();
    a.extend(strings(["-probesize", "100M", "-analyzeduration", "0", "-f", "matroska", "-i", input, "-map", "0:v"]));
    if tracks > 0 {
        a.extend(strings(["-map", "0:a"]));
    }
    a.extend(strings(["-fps_mode", "cfr", "-r", &fps.to_string()]));
    a.extend(encoder(encoder_name, quality, fps));
    if tracks > 0 {
        a.extend(strings(["-c:a", "pcm_s16le"]));
    }
    a.extend(strings(["-max_muxing_queue_size", "4096", "-flush_packets", "1"]));
    match output {
        Output::File(file) => a.extend(strings(["-f", "nut", file])),
        Output::Pieces(pattern, list) => a.extend(strings([
            // One piece a second, each starting with a complete picture.
            "-g", &fps.to_string(), "-f", "segment", "-segment_time", "0.9", "-segment_format", "nut", "-reset_timestamps", "1",
            "-segment_list", list, "-segment_list_type", "csv", "-segment_list_size", "0", pattern,
        ])),
    }
    a
}

/// The list FFmpeg needs to join pieces, given as file and length in seconds.
pub fn pieces(all: impl IntoIterator<Item = (String, f64)>) -> String {
    let mut text = "ffconcat version 1.0\n".to_owned();
    for (file, seconds) in all {
        text += &format!("file '{}'\nduration {seconds:.6}\n", file.replace('\\', "/").replace('\'', "'\\''"));
    }
    text
}

/// Joins pieces back into one recording.
pub fn join(list: &str, output: &str) -> Args {
    let mut a = quiet();
    a.extend(strings(["-f", "concat", "-safe", "0", "-i", list, "-map", "0", "-c", "copy", "-f", "nut", output]));
    a
}

/// What the tracks are called in players and editors.
const TRACKS: [&str; 3] = ["Everything", "PC sound", "Microphone"];

/// How a recording is squeezed into a file of a certain size.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Fit {
    pub width: usize,
    pub height: usize,
    pub fps: f64,
    /// Bits per second.
    pub video: u64,
    pub sound: u64,
}

/// Picks a picture size and frame rate that still look good at the bitrate that fits, or None when even the smallest won't do.
pub fn plan(bytes: u64, seconds: f64, (w, h): (usize, usize), fps: f64, sound: bool) -> Option<Fit> {
    // A little is kept back for the file's own bookkeeping.
    let total = (bytes as f64 * 8.0 * 0.97 - 40_000.0) / seconds.max(0.1);
    let sound = if !sound { 0.0 } else if total > 1_200_000.0 { 160_000.0 } else if total > 400_000.0 { 96_000.0 } else { 48_000.0 };
    let video = total - sound;
    if video < 60_000.0 {
        return None;
    }
    let mut best = None;
    for rate in [fps, fps.min(60.0), fps.min(30.0)] {
        for side in [usize::MAX, 1440, 1080, 900, 720, 540, 432, 360] {
            let k = (side as f64 / w.min(h) as f64).min(1.0);
            let even = |v: usize| ((v as f64 * k / 2.0).round() as usize * 2).max(2);
            let f = Fit { width: even(w), height: even(h), fps: rate, video: video.min(60e6) as u64, sound: sound as u64 };
            best = Some(f);
            // Keep the full frame rate only as long as the picture doesn't have to shrink below 720 lines for it.
            if rate > 30.0 && side < 720 {
                break;
            }
            if video / (f.width as f64 * f.height as f64 * rate) >= 0.04 {
                return best;
            }
        }
    }
    best
}

/// Two passes: the first looks where the video needs the most detail, the second spends the bytes there.
pub fn fit(master: &str, output: &str, f: &Fit, notes: &str) -> Vec<Args> {
    let rate = format!("{:.3}", f.fps);
    let (video, most, buffer) = (f.video.to_string(), (f.video * 2).to_string(), (f.video * 4).to_string());
    let shape = format!("scale={}:{}:flags=lanczos,setsar=1,format=yuv420p", f.width, f.height);
    ["1", "2"].map(|pass| {
        let mut a = quiet();
        a.extend(strings(["-progress", "pipe:1", "-i", master, "-map", "0:v:0"]));
        if pass == "2" && f.sound > 0 {
            a.extend(strings(["-map", "0:a:0", "-c:a", "aac", "-b:a", &f.sound.to_string()]));
        }
        a.extend(strings(["-vf", &shape, "-fps_mode", "cfr", "-r", &rate, "-c:v", "libx264", "-preset", "medium"]));
        a.extend(strings(["-b:v", &video, "-maxrate", &most, "-bufsize", &buffer, "-pass", pass, "-passlogfile", notes]));
        a.extend(if pass == "1" { strings(["-an", "-f", "null", "-"]) } else { strings(["-movflags", "+faststart", output]) });
        a
    })
    .to_vec()
}

/// A part of the picture to make unreadable, for a stretch of time. Position and size are fractions of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hide {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub from: f64,
    pub to: f64,
    /// Solid black instead of blurred.
    pub black: bool,
}

/// The picture filters for hiding things, for a video that starts at `start` in the original's time.
pub fn hiding(hides: &[Hide], (w, h): (usize, usize), start: f64) -> String {
    let mut f = "[0:v:0]scale=trunc(iw/2)*2:trunc(ih/2)*2,setsar=1,format=yuv420p[v0]".to_owned();
    let (w, h) = (w & !1, h & !1);
    for (i, p) in hides.iter().enumerate() {
        // Outwards to even positions, so nothing peeks out at the edges.
        let low = |v: f64, of: usize| ((v.clamp(0.0, 1.0) * of as f64 / 2.0).floor() as usize * 2).min(of - 2);
        let high = |v: f64, of: usize| ((v.clamp(0.0, 1.0) * of as f64 / 2.0).ceil() as usize * 2).min(of);
        let (x, y) = (low(p.x, w), low(p.y, h));
        let (bw, bh) = (high(p.x + p.width, w).max(x + 2) - x, high(p.y + p.height, h).max(y + 2) - y);
        let when = format!("between(t,{:.3},{:.3})", (p.from - start - 0.001).max(0.0), p.to - start + 0.001);
        let n = i + 1;
        if p.black {
            f += &format!(";[v{i}]drawbox=x={x}:y={y}:w={bw}:h={bh}:color=black:t=fill:enable='{when}'[v{n}]");
        } else {
            // Down to a handful of blocks first: what was written there is really gone, not only smeared.
            let block = (bw.max(bh) as f64 / 10.0).max(bw.min(bh) as f64 / 3.0).max(24.0);
            let few = |v: usize| ((v as f64 / block).round() as usize).max(1);
            f += &format!(
                ";[v{i}]split[a{n}][b{n}];[b{n}]crop={bw}:{bh}:{x}:{y},scale={}:{}:flags=area,scale={bw}:{bh}:flags=bicubic[c{n}];[a{n}][c{n}]overlay={x}:{y}:enable='{when}'[v{n}]",
                few(bw), few(bh)
            );
        }
    }
    f
}

/// A cut and hidden copy of a recording, as a new master.
#[allow(clippy::too_many_arguments)]
pub fn edit(master: &str, output: &str, from: f64, length: f64, hides: &[Hide], size: (usize, usize), fps: f64, encoder_name: &str, tracks: usize) -> Args {
    let mut a = quiet();
    a.extend(strings(["-progress", "pipe:1", "-ss", &format!("{from:.6}"), "-i", master, "-t", &format!("{length:.6}")]));
    a.extend(strings(["-filter_complex", &hiding(hides, size, from), "-map", &format!("[v{}]", hides.len())]));
    if tracks > 0 {
        a.extend(strings(["-map", "0:a", "-c:a", "pcm_s16le"]));
    }
    a.extend(strings(["-fps_mode", "cfr", "-r", &format!("{fps:.6}")]));
    a.extend(encoder(encoder_name, 2, fps.ceil() as u32));
    a.extend(strings(["-map_metadata", "-1", "-f", "nut", output]));
    a
}

/// One or more FFmpeg runs that turn the master recording into the requested format.
pub fn export(master: &str, output: &str, format: &str, tracks: usize, scratch: &str) -> Vec<Args> {
    const SMALL: &str = "scale='min(960,iw)':-2:flags=lanczos";
    let run = |parts: &[&[&str]]| {
        let mut a = quiet();
        a.extend(strings(["-progress", "pipe:1", "-i", master]));
        a.extend(parts.iter().copied().flatten().map(|s| s.to_string()));
        a
    };
    let with = |codec: &'static [&'static str]| -> Vec<&str> { if tracks > 0 { [&["-map", "0:a:0"], codec].concat() } else { Vec::new() } };
    // Formats that editors open keep every track. The rest get the one with everything.
    let mut all = with(&["-c:a", "aac", "-b:a", "192k"]);
    let names: Vec<String> = (0..tracks.min(TRACKS.len())).flat_map(|i| [format!("-metadata:s:a:{i}"), format!("title={}", TRACKS[i]), format!("-metadata:s:a:{i}"), format!("handler_name={}", TRACKS[i])]).collect();
    if tracks > 1 {
        all[1] = "0:a";
        all.extend(names.iter().map(String::as_str));
        all.extend(["-disposition:a", "0", "-disposition:a:0", "default"]);
    }
    let (aac, v, out) = (with(&["-c:a", "aac", "-b:a", "192k"]), ["-map", "0:v"], [output]);
    match format {
        "mkv" => vec![run(&[&v, &all, &["-c:v", "copy"], &out])],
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
        _ => vec![run(&[&v, &all, &["-c:v", "copy", "-movflags", "+faststart"], &out])], // mp4 and mov
    }
}
