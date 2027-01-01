use super::formats::Format;

pub const HELP: &str = "\
Taketwo - screen recorder and live streamer

USAGE
  Taketwo.exe [command] [options]

  Run without arguments to open the Taketwo window. If Taketwo is already
  running, commands are sent to it through a local control pipe; otherwise
  Taketwo starts hidden in the tray, runs the command and stays available.

RECORDING
  start | stop | toggle        Start or stop recording the current source
  pause | resume               Pause or resume the current recording/stream
  record [options]             Start recording with optional overrides:
      [duration]               e.g. 30s, 2m, 1h
      [WxH | 720p|1080p|1440p|4k]
      [fps]                    e.g. 60fps
      [format]                 mp4, mkv, mov, webm, avi, wmv, gif, webp, mp3, m4a, wav
      [low|balanced|high]      quality
      cd=3                     countdown in seconds
    or flags: --duration 30s --size 3440x1440 --fps 60 --format mp4
              --quality high --countdown 3

  live [options]               Start a live stream (Twitch/Kick/Rumble/custom):
      [bitrate]                e.g. 6000k
      [WxH | 1080p | 1440p]
      [fps]                    e.g. 60fps
      [twitch|kick|rumble|custom]
      [duration]               stop the stream after this long
    or flags: --bitrate 6000k --size 1920x1080 --fps 60 --service twitch
              --duration 2h

CAPTURE
  screenshot [--area]          Screenshot the current source or pick an area
  area                         Pick an area to record

PRESETS AND CONFIG
  bang \"!rec 30s 1080p\"       Run any palette bang or saved preset
  bang \"!save !clip = !rec 30s 3440x1440 60fps\"
  bang \"!key <stream key>\"    Save a stream key (encrypted with Windows DPAPI)
  bang \"!url rtmp://...\"      Set the Rumble/custom ingest URL
  bang \"!service kick\"        Choose twitch, kick, rumble or custom
  bang \"!bitrate 6000k\"       Set the stream bitrate
  presets                      List saved presets

APP
  status                       Print JSON state (state, elapsed, source, ...)
  open | show                  Show the Taketwo window
  quit | exit                  Quit Taketwo completely
  --background                 Start Taketwo hidden in the tray
  --version                    Print the version
  --help                       Show this help

BANG SYNTAX (command palette and CLI)
  !rec 30s 3440x1440 60fps mp4 high cd=3
  !save !clip = !rec 30s 3440x1440 60fps
  !live twitch 6000k 1080p 60fps 2h

EXAMPLES
  Taketwo.exe status
  Taketwo.exe record 30s 3440x1440 60fps
  Taketwo.exe record --duration 2m --size 1080p --format mkv
  Taketwo.exe screenshot --area
  Taketwo.exe live --service twitch --bitrate 6000k
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    /// Open the normal window.
    Gui,
    /// Start hidden in the tray.
    Hidden,
    Help,
    Version,
    /// Control line to send to the running instance.
    Send(String),
}

fn next_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("Missing value for {flag}"))
}

fn normalize_options(args: &[String], live: bool) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        let low = a.to_ascii_lowercase();
        match low.as_str() {
            "-d" | "--duration" | "--time" => {
                let v = next_value(args, &mut i, a)?;
                out.push(if v.chars().all(|c| c.is_ascii_digit()) {
                    format!("{v}s")
                } else {
                    v
                });
            }
            "--size" | "--resolution" | "--res" | "-s" => {
                out.push(next_value(args, &mut i, a)?);
            }
            "--fps" | "--rate" => {
                let v = next_value(args, &mut i, a)?;
                if v.to_ascii_lowercase().ends_with("fps") {
                    out.push(v);
                } else {
                    out.push(format!("{v}fps"));
                }
            }
            "--format" | "-f" if !live => {
                out.push(next_value(args, &mut i, a)?.to_ascii_lowercase());
            }
            "--format" | "-f" => {
                return Err(
                    "--format is for recordings; streams always send H.264/AAC.".to_string()
                );
            }
            "--quality" | "-q" if !live => {
                out.push(next_value(args, &mut i, a)?.to_ascii_lowercase());
            }
            "--countdown" | "--cd" if !live => {
                let v = next_value(args, &mut i, a)?;
                let digits = v.trim_end_matches('s');
                out.push(format!("cd={digits}"));
            }
            "--bitrate" | "-b" if live => {
                let v = next_value(args, &mut i, a)?;
                out.push(if v.chars().all(|c| c.is_ascii_digit()) {
                    format!("{v}k")
                } else {
                    v
                });
            }
            "--service" if live => {
                out.push(next_value(args, &mut i, a)?.to_ascii_lowercase());
            }
            "-h" | "--help" => return Err(HELP.to_string()),
            _ if low.starts_with('-') && low.len() > 1 => {
                return Err(format!(
                    "Unknown option {a}. Run Taketwo.exe --help for usage."
                ));
            }
            _ => out.push(a.clone()),
        }
        i += 1;
    }
    Ok(out)
}

pub fn parse(args: &[String]) -> Result<Cli, String> {
    if args.is_empty() {
        return Ok(Cli::Gui);
    }
    let first = args[0].as_str();
    let rest = &args[1..];
    let rest_lower: Vec<String> = rest.iter().map(|s| s.to_ascii_lowercase()).collect();
    match first.to_ascii_lowercase().as_str() {
        "-h" | "--help" | "help" => Ok(Cli::Help),
        "-v" | "-V" | "--version" | "version" => Ok(Cli::Version),
        "--background" | "--hidden" | "--tray" | "--minimized" => Ok(Cli::Hidden),
        "status" => Ok(Cli::Send("status".to_string())),
        "start" => Ok(Cli::Send("start".to_string())),
        "stop" => Ok(Cli::Send("stop".to_string())),
        "toggle" => Ok(Cli::Send("toggle".to_string())),
        "pause" => Ok(Cli::Send("pause".to_string())),
        "resume" => Ok(Cli::Send("resume".to_string())),
        "screenshot" | "shot" | "snap" => {
            if rest_lower.iter().any(|a| a == "--area" || a == "area") {
                Ok(Cli::Send("screenshot area".to_string()))
            } else {
                Ok(Cli::Send("screenshot".to_string()))
            }
        }
        "area" => Ok(Cli::Send("area".to_string())),
        "replay" => {
            let line = if rest.is_empty() {
                "!replay".to_string()
            } else {
                format!("!replay {}", rest.join(" "))
            };
            Ok(Cli::Send(line))
        }
        "ocr" => {
            if rest.is_empty() {
                Err("Usage: taketwo-cli.exe ocr <image path>".to_string())
            } else {
                Ok(Cli::Send(format!("ocr {}", rest.join(" "))))
            }
        }
        "open" | "show" => Ok(Cli::Send("open".to_string())),
        "quit" | "exit" => Ok(Cli::Send("quit".to_string())),
        "presets" => Ok(Cli::Send("presets".to_string())),
        "record" | "rec" => {
            let opts = normalize_options(rest, false)?;
            let line = if opts.is_empty() {
                "!rec".to_string()
            } else {
                format!("!rec {}", opts.join(" "))
            };
            Ok(Cli::Send(line))
        }
        "live" | "stream" => {
            let opts = normalize_options(rest, true)?;
            let line = if opts.is_empty() {
                "!live".to_string()
            } else {
                format!("!live {}", opts.join(" "))
            };
            Ok(Cli::Send(line))
        }
        "bang" => {
            let line = rest.join(" ");
            if line.trim().is_empty() {
                return Err("Usage: Taketwo.exe bang \"!rec 30s 1080p\"".to_string());
            }
            Ok(Cli::Send(line.trim().to_string()))
        }
        _ => Err(format!(
            "Unknown command: {first}. Run Taketwo.exe --help for usage."
        )),
    }
}

#[cfg(test)]
fn parse_bang_line(line: &str) -> Result<String, String> {
    // Use the presets parser to validate option syntax for the help examples.
    let presets = crate::core::presets::load_presets(std::path::Path::new("nonexistent"));
    crate::core::presets::describe_bang(line, &presets)
}

/// Extra documentation helper used by tests to keep format names in sync with help text.
pub fn format_ids() -> Vec<&'static str> {
    Format::ALL.iter().map(|f| f.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_basic_commands() {
        assert_eq!(parse(&args(&[])), Ok(Cli::Gui));
        assert_eq!(parse(&args(&["--help"])), Ok(Cli::Help));
        assert_eq!(parse(&args(&["-V"])), Ok(Cli::Version));
        assert_eq!(parse(&args(&["--background"])), Ok(Cli::Hidden));
        assert_eq!(parse(&args(&["status"])), Ok(Cli::Send("status".into())));
        assert_eq!(parse(&args(&["show"])), Ok(Cli::Send("open".into())));
        assert_eq!(
            parse(&args(&["screenshot", "--area"])),
            Ok(Cli::Send("screenshot area".into()))
        );
        assert_eq!(
            parse(&args(&["screenshot"])),
            Ok(Cli::Send("screenshot".into()))
        );
    }

    #[test]
    fn parses_record_bang_and_flags() {
        assert_eq!(
            parse(&args(&["record", "30s", "3440x1440", "60fps"])),
            Ok(Cli::Send("!rec 30s 3440x1440 60fps".into()))
        );
        assert_eq!(
            parse(&args(&[
                "record",
                "--duration",
                "30",
                "--size",
                "3440x1440",
                "--fps",
                "60",
                "--format",
                "MP4",
                "--quality",
                "high",
                "--countdown",
                "3"
            ])),
            Ok(Cli::Send("!rec 30s 3440x1440 60fps mp4 high cd=3".into()))
        );
        assert_eq!(parse(&args(&["rec"])), Ok(Cli::Send("!rec".into())));
    }

    #[test]
    fn parses_live_and_bang() {
        assert_eq!(
            parse(&args(&[
                "live",
                "--service",
                "twitch",
                "--bitrate",
                "6000",
                "--fps",
                "60"
            ])),
            Ok(Cli::Send("!live twitch 6000k 60fps".into()))
        );
        assert_eq!(
            parse(&args(&["bang", "!save", "!clip", "=", "!rec", "30s"])),
            Ok(Cli::Send("!save !clip = !rec 30s".into()))
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&args(&["explode"])).is_err());
        assert!(parse(&args(&["record", "--size"])).is_err());
        assert!(parse(&args(&["record", "--bitrate", "6000k"])).is_err());
        assert!(parse(&args(&["live", "--format", "mp4"])).is_err());
        assert!(parse(&args(&["bang"])).is_err());
    }

    #[test]
    fn cli_bangs_validate_with_presets_parser() {
        let line = match parse(&args(&[
            "record",
            "--duration",
            "30",
            "--size",
            "3440x1440",
            "--fps",
            "60",
            "--format",
            "mp4",
        ]))
        .unwrap()
        {
            Cli::Send(l) => l,
            other => panic!("unexpected {other:?}"),
        };
        let desc = parse_bang_line(&line).unwrap();
        assert!(desc.contains("30s") && desc.contains("3440 × 1440") && desc.contains("60 fps"));
        let live = match parse(&args(&["live", "--service", "kick", "--bitrate", "6000"])).unwrap()
        {
            Cli::Send(l) => l,
            other => panic!("unexpected {other:?}"),
        };
        assert!(parse_bang_line(&live).unwrap().contains("Kick"));
        for id in format_ids() {
            assert!(HELP.contains(id), "help text should mention {id}");
        }
    }
}
