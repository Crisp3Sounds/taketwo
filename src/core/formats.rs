#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub id: &'static str,
    pub name: &'static str,
    pub ext: &'static str,
    pub hint: &'static str,
    pub audio_only: bool,
}

impl Format {
    pub const ALL: &'static [Format] = &[
        Format {
            id: "mp4",
            name: "MP4",
            ext: ".mp4",
            hint: "Plays everywhere. Saves instantly.",
            audio_only: false,
        },
        Format {
            id: "mkv",
            name: "MKV",
            ext: ".mkv",
            hint: "Good for editing and archiving. Saves instantly.",
            audio_only: false,
        },
        Format {
            id: "mov",
            name: "MOV",
            ext: ".mov",
            hint: "For Mac and Final Cut. Saves instantly.",
            audio_only: false,
        },
        Format {
            id: "webm",
            name: "WebM",
            ext: ".webm",
            hint: "For websites. Takes a while to convert.",
            audio_only: false,
        },
        Format {
            id: "avi",
            name: "AVI",
            ext: ".avi",
            hint: "For older software.",
            audio_only: false,
        },
        Format {
            id: "wmv",
            name: "WMV",
            ext: ".wmv",
            hint: "For older Windows software and PowerPoint.",
            audio_only: false,
        },
        Format {
            id: "gif",
            name: "GIF",
            ext: ".gif",
            hint: "Loops, no sound. Best under 30 seconds.",
            audio_only: false,
        },
        Format {
            id: "webp",
            name: "Animated WebP",
            ext: ".webp",
            hint: "Like GIF, but smaller and sharper.",
            audio_only: false,
        },
        Format {
            id: "mp3",
            name: "MP3",
            ext: ".mp3",
            hint: "Sound only.",
            audio_only: true,
        },
        Format {
            id: "m4a",
            name: "M4A",
            ext: ".m4a",
            hint: "Sound only.",
            audio_only: true,
        },
        Format {
            id: "wav",
            name: "WAV",
            ext: ".wav",
            hint: "Sound only, uncompressed.",
            audio_only: true,
        },
    ];

    pub fn get(id: &str) -> Format {
        Self::ALL
            .iter()
            .copied()
            .find(|f| f.id == id)
            .unwrap_or(Self::ALL[0])
    }
}

pub struct FfmpegArgs;

impl FfmpegArgs {
    const QUIET: &'static [&'static str] =
        &["-hide_banner", "-loglevel", "error", "-nostdin", "-y"];

    /// `quality`: 0 small, 1 balanced, 2 high.
    pub fn encoder(name: &str, quality: usize, fps: i32) -> Vec<String> {
        let q = ["28", "23", "18"][quality.min(2)];
        let gop = (fps * 2).to_string();

        let mut args = vec!["-c:v".to_string(), name.to_string()];
        let extra: Vec<&str> = match name {
            "h264_nvenc" => vec![
                "-preset",
                if fps > 60 { "p2" } else { "p4" },
                "-rc",
                "vbr",
                "-cq",
                q,
                "-b:v",
                "0",
            ],
            "h264_amf" => vec![
                "-quality",
                if fps > 60 { "speed" } else { "balanced" },
                "-rc",
                "cqp",
                "-qp_i",
                q,
                "-qp_p",
                q,
            ],
            "h264_qsv" => vec![
                "-preset",
                if fps > 60 { "veryfast" } else { "faster" },
                "-global_quality",
                q,
            ],
            _ => vec![
                "-preset",
                if fps > 120 {
                    "ultrafast"
                } else if fps > 60 {
                    "superfast"
                } else {
                    "veryfast"
                },
                "-crf",
                q,
            ],
        };
        args.extend(extra.into_iter().map(String::from));
        args.push("-g".to_string());
        args.push(gop);
        args
    }

    pub fn record(
        input: &str,
        output: &str,
        encoder: &str,
        quality: usize,
        fps: i32,
        audio: bool,
    ) -> Vec<String> {
        let mut args: Vec<String> = Self::QUIET.iter().map(|s| (*s).to_string()).collect();
        args.extend(
            [
                "-probesize",
                "100M",
                "-analyzeduration",
                "0",
                "-f",
                "matroska",
                "-i",
                input,
                "-map",
                "0:v",
            ]
            .into_iter()
            .map(String::from),
        );
        if audio {
            args.push("-map".to_string());
            args.push("0:a".to_string());
        }
        args.extend(
            ["-fps_mode", "cfr", "-r", &fps.to_string()]
                .into_iter()
                .map(String::from),
        );
        args.extend(Self::encoder(encoder, quality, fps));
        if audio {
            args.push("-c:a".to_string());
            args.push("pcm_s16le".to_string());
        }
        args.extend(
            [
                "-max_muxing_queue_size",
                "4096",
                "-flush_packets",
                "1",
                "-f",
                "nut",
                output,
            ]
            .into_iter()
            .map(String::from),
        );
        args
    }

    /// Streams the live capture pipe to an RTMP(S) server, optionally saving a local MKV copy at the same time.
    pub fn stream(
        input: &str,
        url: &str,
        bitrate_kbps: u32,
        fps: i32,
        audio: bool,
        local_file: Option<&str>,
    ) -> Vec<String> {
        let mut args: Vec<String> = Self::QUIET.iter().map(|s| (*s).to_string()).collect();
        args.extend(
            [
                "-probesize",
                "100M",
                "-analyzeduration",
                "0",
                "-f",
                "matroska",
                "-i",
                input,
                "-map",
                "0:v",
            ]
            .into_iter()
            .map(String::from),
        );
        if audio {
            args.push("-map".to_string());
            args.push("0:a".to_string());
        }
        args.extend(
            ["-fps_mode", "cfr", "-r", &fps.to_string()]
                .into_iter()
                .map(String::from),
        );
        let rate = bitrate_kbps.max(300);
        // FFmpeg defaults to bits, while the UI and presets use kilobits.
        let b = format!("{rate}k");
        let buf = format!("{}k", u64::from(rate) * 2);
        let gop = (fps * 2).to_string();
        args.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-tune",
                "zerolatency",
                "-pix_fmt",
                "yuv420p",
                "-b:v",
                &b,
                "-minrate",
                &b,
                "-maxrate",
                &b,
                "-bufsize",
                &buf,
                "-x264-params",
                "nal-hrd=cbr:force-cfr=1",
                "-g",
                &gop,
                "-keyint_min",
                &gop,
                "-sc_threshold",
                "0",
            ]
            .into_iter()
            .map(String::from),
        );
        if audio {
            args.extend(
                ["-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-ac", "2"]
                    .into_iter()
                    .map(String::from),
            );
        }
        args.extend(
            ["-max_muxing_queue_size", "4096"]
                .into_iter()
                .map(String::from),
        );
        // Low-latency RTMP output: live mode, no duration/filesize rewrite wait at the end.
        args.extend(
            ["-rtmp_live", "live", "-flvflags", "no_duration_filesize"]
                .into_iter()
                .map(String::from),
        );
        match local_file {
            Some(name) => {
                args.push("-f".to_string());
                args.push("tee".to_string());
                args.push("-flags".to_string());
                args.push("+global_header".to_string());
                // No onfail=ignore: if the stream slave fails, fail the whole run so the app reports it.
                args.push(format!("[f=flv]{url}|[f=matroska]{name}"));
            }
            None => {
                args.push("-f".to_string());
                args.push("flv".to_string());
                args.push(url.to_string());
            }
        }
        args
    }

    /// Saves the last `seconds` of an existing media file without re-encoding.
    pub fn clip(input: &str, output: &str, seconds: f64) -> Vec<String> {
        let secs = seconds.max(0.5);
        [
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-y",
            "-sseof",
            &format!("-{secs:.3}"),
            "-i",
            input,
            "-map",
            "0",
            "-c",
            "copy",
            "-avoid_negative_ts",
            "make_zero",
            "-movflags",
            "+faststart",
            output,
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }

    /// One or more FFmpeg runs that turn the master recording into the requested format.
    pub fn export(
        master: &str,
        output: &str,
        format: &str,
        audio: bool,
        scratch: &str,
    ) -> Result<Vec<Vec<String>>, String> {
        let base_input = || -> Vec<String> {
            let mut v: Vec<String> = Self::QUIET.iter().map(|s| (*s).to_string()).collect();
            v.extend(
                ["-progress", "pipe:1", "-i", master]
                    .into_iter()
                    .map(String::from),
            );
            v
        };
        let sound = |codec: &[&str]| -> Vec<String> {
            if audio {
                let mut v = vec!["-map".to_string(), "0:a".to_string()];
                v.extend(codec.iter().map(|s| (*s).to_string()));
                v
            } else {
                Vec::new()
            }
        };
        const SMALL: &str = "scale='min(960,iw)':-2:flags=lanczos";
        let s =
            |items: &[&str]| -> Vec<String> { items.iter().map(|x| (*x).to_string()).collect() };

        match format {
            "mp4" => {
                let mut a = base_input();
                a.extend(s(&["-map", "0:v"]));
                a.extend(sound(&["-c:a", "aac", "-b:a", "192k"]));
                a.extend(s(&["-c:v", "copy", "-movflags", "+faststart", output]));
                Ok(vec![a])
            }
            "mkv" => {
                let mut a = base_input();
                a.extend(s(&["-map", "0:v"]));
                a.extend(sound(&["-c:a", "aac", "-b:a", "192k"]));
                a.extend(s(&["-c:v", "copy", output]));
                Ok(vec![a])
            }
            "mov" => {
                let mut a = base_input();
                a.extend(s(&["-map", "0:v"]));
                a.extend(sound(&["-c:a", "aac", "-b:a", "192k"]));
                a.extend(s(&["-c:v", "copy", "-movflags", "+faststart", output]));
                Ok(vec![a])
            }
            "webm" => {
                let mut a = base_input();
                a.extend(s(&["-map", "0:v"]));
                a.extend(sound(&["-c:a", "libopus", "-b:a", "160k"]));
                a.extend(s(&[
                    "-c:v",
                    "libvpx-vp9",
                    "-crf",
                    "32",
                    "-b:v",
                    "0",
                    "-deadline",
                    "realtime",
                    "-cpu-used",
                    "6",
                    "-row-mt",
                    "1",
                    "-tile-columns",
                    "2",
                    output,
                ]));
                Ok(vec![a])
            }
            "avi" => {
                let mut a = base_input();
                a.extend(s(&["-map", "0:v"]));
                a.extend(sound(&["-c:a", "libmp3lame", "-b:a", "192k"]));
                a.extend(s(&["-c:v", "mpeg4", "-vtag", "xvid", "-q:v", "3", output]));
                Ok(vec![a])
            }
            "wmv" => {
                let mut a = base_input();
                a.extend(s(&["-map", "0:v"]));
                a.extend(sound(&["-c:a", "wmav2", "-b:a", "192k"]));
                a.extend(s(&["-c:v", "wmv2", "-q:v", "3", output]));
                Ok(vec![a])
            }
            "gif" => {
                let mut pass1 = base_input();
                let vf1 = format!("fps=15,{SMALL},palettegen=stats_mode=diff");
                pass1.extend(s(&["-vf", &vf1, "-update", "1", "-frames:v", "1", scratch]));

                let mut pass2 = base_input();
                let vf2 = format!(
                    "fps=15,{SMALL}[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle"
                );
                pass2.extend(s(&["-i", scratch, "-lavfi", &vf2, "-an", output]));
                Ok(vec![pass1, pass2])
            }
            "webp" => {
                let mut a = base_input();
                let vf = format!("fps=20,{SMALL}");
                a.extend(s(&[
                    "-an",
                    "-vf",
                    &vf,
                    "-c:v",
                    "libwebp_anim",
                    "-quality",
                    "75",
                    "-compression_level",
                    "3",
                    "-loop",
                    "0",
                    output,
                ]));
                Ok(vec![a])
            }
            "mp3" => {
                let mut a = base_input();
                a.extend(sound(&["-c:a", "libmp3lame", "-q:a", "2"]));
                a.push(output.to_string());
                Ok(vec![a])
            }
            "m4a" => {
                let mut a = base_input();
                a.extend(sound(&["-c:a", "aac", "-b:a", "192k"]));
                a.push(output.to_string());
                Ok(vec![a])
            }
            "wav" => {
                let mut a = base_input();
                a.extend(sound(&["-c:a", "pcm_s16le"]));
                a.push(output.to_string());
                Ok(vec![a])
            }
            other => Err(format!("Unsupported format: {other}")),
        }
    }
}
