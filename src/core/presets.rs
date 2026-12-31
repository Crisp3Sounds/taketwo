use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::formats::Format;

/// A saved command, e.g. `!rec` or `!live`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Preset {
    pub name: String,
    /// "record" or "live".
    pub kind: String,
    pub duration_secs: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<i32>,
    pub format: Option<String>,
    pub quality: Option<usize>,
    pub countdown: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub service: Option<String>,
}

impl Preset {
    pub fn is_live(&self) -> bool {
        self.kind == "live"
    }

    pub fn new(name: &str, live: bool) -> Self {
        Self {
            name: name.to_string(),
            kind: if live { "live" } else { "record" }.to_string(),
            ..Default::default()
        }
    }
}

/// Options that can be given after `!rec` / `!live` or stored in a preset.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BangArgs {
    pub duration_secs: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<i32>,
    pub format: Option<String>,
    pub quality: Option<usize>,
    pub countdown: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub service: Option<String>,
}

impl BangArgs {
    pub fn fill_from_preset(&mut self, p: &Preset) {
        macro_rules! fill {
            ($field:ident) => {
                if self.$field.is_none() {
                    self.$field = p.$field.clone();
                }
            };
        }
        fill!(duration_secs);
        fill!(width);
        fill!(height);
        fill!(fps);
        fill!(format);
        fill!(quality);
        fill!(countdown);
        fill!(bitrate_kbps);
        fill!(service);
    }

    pub fn to_preset(&self, name: &str, live: bool) -> Preset {
        Preset {
            name: name.to_string(),
            kind: if live { "live" } else { "record" }.to_string(),
            duration_secs: self.duration_secs,
            width: self.width,
            height: self.height,
            fps: self.fps,
            format: self.format.clone(),
            quality: self.quality,
            countdown: self.countdown,
            bitrate_kbps: self.bitrate_kbps,
            service: self.service.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BangCommand {
    Record(BangArgs),
    Live(BangArgs),
    /// Save a preset from an explicit definition, or from current settings when `preset` is None.
    Save {
        name: String,
        preset: Option<Preset>,
        kind: String,
    },
    SetKey(String),
    SetUrl(String),
    SetService(String),
    SetBitrate(u32),
}

pub const SERVICES: &[&str] = &["twitch", "kick", "rumble", "custom"];

pub fn service_label(service: &str) -> &'static str {
    match service {
        "twitch" => "Twitch",
        "kick" => "Kick",
        "rumble" => "Rumble",
        _ => "Custom URL",
    }
}

fn parse_duration(tok: &str) -> Option<u32> {
    let (num, mult) = if let Some(n) = tok.strip_suffix("ms") {
        return n.parse::<u32>().ok().map(|v| (v / 1000).max(1));
    } else if let Some(n) = tok.strip_suffix('s') {
        (n, 1u32)
    } else if let Some(n) = tok.strip_suffix('m') {
        (n, 60)
    } else if let Some(n) = tok.strip_suffix('h') {
        (n, 3600)
    } else {
        return None;
    };
    let v: u32 = num.parse().ok()?;
    if v == 0 {
        return None;
    }
    v.checked_mul(mult).filter(|&s| s <= 86_400 * 7)
}

fn parse_bitrate(tok: &str) -> Option<u32> {
    let lower = tok.to_ascii_lowercase();
    let lower = lower.strip_prefix("bitrate=").unwrap_or(&lower);
    let (num, mult) = if let Some(n) = lower.strip_suffix('k') {
        (n, 1u32)
    } else if let Some(n) = lower.strip_suffix('m') {
        (n, 1000u32)
    } else {
        return None;
    };
    let v: u32 = num.parse().ok()?;
    let kbps = v * mult;
    if (300..=60_000).contains(&kbps) {
        Some(kbps)
    } else {
        None
    }
}

fn parse_resolution(tok: &str) -> Option<(u32, u32)> {
    let lower = tok.to_ascii_lowercase();
    match lower.as_str() {
        "720p" => return Some((1280, 720)),
        "1080p" => return Some((1920, 1080)),
        "1440p" => return Some((2560, 1440)),
        "4k" | "2160p" => return Some((3840, 2160)),
        _ => {}
    }
    let (w, h) = lower.split_once('x')?;
    let w: u32 = w.parse().ok()?;
    let h: u32 = h.parse().ok()?;
    if (16..=7680).contains(&w) && (16..=4320).contains(&h) {
        Some((w & !1, h & !1))
    } else {
        None
    }
}

fn parse_args(tokens: &[&str], live: bool, mut args: BangArgs) -> Result<BangArgs, String> {
    for &raw in tokens {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if lower == "live" {
            continue;
        }
        if let Some(rest) = lower.strip_prefix("fps=") {
            let fps: i32 = rest
                .parse()
                .map_err(|_| format!("Invalid frame rate: {tok}"))?;
            if !(5..=360).contains(&fps) {
                return Err("Frame rate must be between 5 and 360.".to_string());
            }
            args.fps = Some(fps);
            continue;
        }
        if let Some(rest) = lower.strip_suffix("fps") {
            let fps: i32 = rest
                .parse()
                .map_err(|_| format!("Invalid frame rate: {tok}"))?;
            if !(5..=360).contains(&fps) {
                return Err("Frame rate must be between 5 and 360.".to_string());
            }
            args.fps = Some(fps);
            continue;
        }
        if let Some(rest) = lower
            .strip_prefix("cd=")
            .or_else(|| lower.strip_prefix("countdown="))
        {
            let secs: u32 = rest
                .trim_end_matches('s')
                .parse()
                .map_err(|_| format!("Invalid countdown: {tok}"))?;
            if secs > 60 {
                return Err("Countdown must be 60 seconds or less.".to_string());
            }
            args.countdown = Some(secs);
            continue;
        }
        if let Some(rest) = lower.strip_prefix("duration=") {
            let secs = parse_duration(rest).ok_or_else(|| format!("Invalid duration: {tok}"))?;
            args.duration_secs = Some(secs);
            continue;
        }
        // Bare `6000k` is a bitrate; bare `2m` stays a duration. Use bitrate=6m for mbit rates.
        if lower.starts_with("bitrate=") || (live && lower.ends_with('k')) {
            if let Some(b) = parse_bitrate(&lower) {
                if !live {
                    return Err("Bitrate only applies to !live.".to_string());
                }
                args.bitrate_kbps = Some(b);
                continue;
            }
            if lower.starts_with("bitrate=") {
                return Err("Bitrate must be between 300k and 60000k.".to_string());
            }
        }
        if let Some(secs) = parse_duration(&lower) {
            args.duration_secs = Some(secs);
            continue;
        }
        if let Some((w, h)) = parse_resolution(&lower) {
            args.width = Some(w);
            args.height = Some(h);
            continue;
        }
        if Format::ALL.iter().any(|f| f.id == lower) {
            if !live {
                args.format = Some(lower);
                continue;
            }
        }
        match lower.as_str() {
            "low" | "small" => {
                args.quality = Some(0);
                continue;
            }
            "medium" | "balanced" => {
                args.quality = Some(1);
                continue;
            }
            "high" | "best" => {
                args.quality = Some(2);
                continue;
            }
            _ => {}
        }
        if live && SERVICES.contains(&lower.as_str()) {
            args.service = Some(lower);
            continue;
        }
        if live && (lower == "local" || lower == "nolocal") {
            // handled by App as a convenience keyword later; ignore for parsing args.
            continue;
        }
        if lower == "now" {
            args.countdown = Some(0);
            continue;
        }
        return Err(format!("Unrecognised option: {tok}"));
    }
    Ok(args)
}

fn valid_preset_name(name: &str) -> bool {
    name.starts_with('!')
        && name.len() > 1
        && name.len() <= 32
        && name[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Parses a bang command like `!rec 30s 3440x1440 60fps`.
pub fn parse_bang(input: &str, presets: &[Preset]) -> Result<BangCommand, String> {
    let trimmed = input.trim();
    if !trimmed.starts_with('!') {
        return Err("Commands start with !, for example !rec 30s 60fps".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let mut parts = lower.split_whitespace();
    let head = parts.next().unwrap_or("");
    match head {
        "!save" => {
            // !save !name            -> save current settings as a record preset
            // !save live !name       -> save current stream settings as a live preset
            // !save !name = !rec ... -> save an explicit definition
            let (left, right) = match trimmed.split_once('=') {
                Some((l, r)) => (l.trim(), Some(r.trim())),
                None => (trimmed, None),
            };
            let tokens: Vec<&str> = left.split_whitespace().collect();
            let (name, kind) = match tokens.as_slice() {
                [_, name] => (*name, "record"),
                [_, "live", name] | [_, "live", name, ..] if name.starts_with('!') => {
                    (*name, "live")
                }
                _ => return Err("Use !save !name or !save !name = !rec 30s 60fps".to_string()),
            };
            if !valid_preset_name(name) {
                return Err(format!(
                    "Invalid preset name: {name}. Use letters, numbers, - and _."
                ));
            }
            let preset = match right {
                Some(rhs) => {
                    if !rhs.starts_with('!') || rhs.to_ascii_lowercase().starts_with("!save") {
                        return Err("After = give a recording or live command.".to_string());
                    }
                    match parse_bang(rhs, presets)? {
                        BangCommand::Record(a) => {
                            Some(a.to_preset(&name.to_ascii_lowercase(), false))
                        }
                        BangCommand::Live(a) => Some(a.to_preset(&name.to_ascii_lowercase(), true)),
                        _ => {
                            return Err("Only recording or live commands can be saved as presets."
                                .to_string());
                        }
                    }
                }
                None => None,
            };
            Ok(BangCommand::Save {
                name: name.to_ascii_lowercase(),
                preset,
                kind: kind.to_string(),
            })
        }
        "!key" => {
            let key = trimmed[4..].trim();
            if key.is_empty() {
                return Err("Usage: !key <your stream key>".to_string());
            }
            if key.chars().any(|c| c.is_whitespace()) {
                return Err("The stream key cannot contain spaces.".to_string());
            }
            Ok(BangCommand::SetKey(key.to_string()))
        }
        "!url" => {
            let url = trimmed[4..].trim();
            if url.is_empty() || url.contains(char::is_whitespace) {
                return Err("Usage: !url rtmp://server/app".to_string());
            }
            if !(url.starts_with("rtmp://") || url.starts_with("rtmps://")) {
                return Err("The stream URL must start with rtmp:// or rtmps://".to_string());
            }
            Ok(BangCommand::SetUrl(url.to_string()))
        }
        "!service" => {
            let name = parts.next().unwrap_or("");
            if !SERVICES.contains(&name) {
                return Err("Use !service twitch, kick, rumble or custom".to_string());
            }
            Ok(BangCommand::SetService(name.to_string()))
        }
        "!bitrate" => {
            let tok = parts.next().unwrap_or("");
            let bps = parse_bitrate(tok)
                .ok_or_else(|| "Usage: !bitrate 6000k (between 300k and 60000k)".to_string())?;
            Ok(BangCommand::SetBitrate(bps))
        }
        _ => {
            let saved = presets
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(head))
                .cloned();
            let (live, base) = if let Some(p) = &saved {
                (p.is_live(), BangArgs::default())
            } else if head == "!rec" || head == "!record" {
                (false, BangArgs::default())
            } else if head == "!live" || head == "!stream" {
                (true, BangArgs::default())
            } else {
                return Err(format!("Unknown command {head}. Try !rec, !live or !save"));
            };
            let rest: Vec<&str> = lower.split_whitespace().skip(1).collect();
            let mut args = parse_args(&rest, live, base)?;
            if let Some(p) = &saved {
                args.fill_from_preset(p);
                if args.service.is_none() {
                    args.service = p.service.clone();
                }
            }
            if live {
                Ok(BangCommand::Live(args))
            } else {
                Ok(BangCommand::Record(args))
            }
        }
    }
}

fn fmt_duration(secs: u32) -> String {
    if secs % 3600 == 0 && secs >= 3600 {
        format!("{}h", secs / 3600)
    } else if secs % 60 == 0 && secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// A short human summary shown in the command palette.
pub fn describe_bang(input: &str, presets: &[Preset]) -> Result<String, String> {
    let cmd = parse_bang(input, presets)?;
    let describe_args = |a: &BangArgs, live: bool| -> String {
        let mut bits: Vec<String> = Vec::new();
        if live {
            if let Some(s) = &a.service {
                bits.push(service_label(s).to_string());
            }
            if let Some(b) = a.bitrate_kbps {
                bits.push(format!("{b} kbps"));
            }
        } else if let Some(f) = &a.format {
            bits.push(Format::get(f).name.to_string());
        }
        if let (Some(w), Some(h)) = (a.width, a.height) {
            bits.push(format!("{w} × {h}"));
        }
        if let Some(fps) = a.fps {
            bits.push(format!("{fps} fps"));
        }
        if !live {
            if let Some(q) = a.quality {
                bits.push(["Small", "Balanced", "High"][q.min(2)].to_string());
            }
        }
        match a.duration_secs {
            Some(d) => bits.push(format!("for {}", fmt_duration(d))),
            None => bits.push("until stopped".to_string()),
        }
        if let Some(cd) = a.countdown {
            if cd > 0 {
                bits.push(format!("{cd}s countdown"));
            }
        }
        bits.join(" · ")
    };
    Ok(match cmd {
        BangCommand::Record(a) => format!("Record: {}", describe_args(&a, false)),
        BangCommand::Live(a) => format!("Go live: {}", describe_args(&a, true)),
        BangCommand::Save { name, preset, kind } => match preset {
            Some(p) => format!(
                "Save preset {name} = {}",
                describe_bang(&preset_to_bang(&p), presets).unwrap_or_default()
            ),
            None => format!(
                "Save current {} settings as preset {name}",
                if kind == "live" { "live" } else { "recording" }
            ),
        },
        BangCommand::SetKey(k) => format!(
            "Save stream key securely ({})",
            if k.is_empty() { "empty" } else { "hidden" }
        ),
        BangCommand::SetUrl(u) => format!("Set stream server URL to {u}"),
        BangCommand::SetService(s) => format!("Use stream service {}", service_label(&s)),
        BangCommand::SetBitrate(b) => format!("Set stream bitrate to {b} kbps"),
    })
}

/// Converts a preset back into a bang string, used for previews and editing.
pub fn preset_to_bang(p: &Preset) -> String {
    let mut s = if p.is_live() {
        "!live".to_string()
    } else {
        "!rec".to_string()
    };
    if let Some(b) = p.bitrate_kbps {
        s.push_str(&format!(" {b}k"));
    }
    if let Some(sv) = &p.service {
        s.push_str(&format!(" {sv}"));
    }
    if let Some(f) = &p.format {
        if !p.is_live() {
            s.push_str(&format!(" {f}"));
        }
    }
    if let (Some(w), Some(h)) = (p.width, p.height) {
        s.push_str(&format!(" {w}x{h}"));
    }
    if let Some(fps) = p.fps {
        s.push_str(&format!(" {fps}fps"));
    }
    if let Some(q) = p.quality {
        s.push_str(&format!(" {}", ["low", "balanced", "high"][q.min(2)]));
    }
    if let Some(d) = p.duration_secs {
        s.push_str(&format!(" {}", fmt_duration(d)));
    }
    if let Some(cd) = p.countdown {
        s.push_str(&format!(" cd={cd}"));
    }
    s
}

/// Loads presets and makes sure the built-in `!rec` and `!live` presets exist.
pub fn load_presets(path: &Path) -> Vec<Preset> {
    let mut list: Vec<Preset> = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    list.retain(|p| !p.name.trim().is_empty());
    if !list.iter().any(|p| p.name.eq_ignore_ascii_case("!rec")) {
        list.insert(0, Preset::new("!rec", false));
    }
    if !list.iter().any(|p| p.name.eq_ignore_ascii_case("!live")) {
        let pos = list.len().min(1);
        list.insert(pos, Preset::new("!live", true));
    }
    list
}

pub fn save_presets(path: &Path, presets: &[Preset]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(presets).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())
}

pub fn upsert_preset(presets: &mut Vec<Preset>, preset: Preset) {
    if let Some(existing) = presets
        .iter_mut()
        .find(|p| p.name.eq_ignore_ascii_case(&preset.name))
    {
        *existing = preset;
    } else {
        presets.push(preset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presets() -> Vec<Preset> {
        load_presets(Path::new("nonexistent-dir/presets.json"))
    }

    #[test]
    fn defaults_exist() {
        let list = presets();
        assert!(list.iter().any(|p| p.name == "!rec" && !p.is_live()));
        assert!(list.iter().any(|p| p.name == "!live" && p.is_live()));
    }

    #[test]
    fn parses_inline_record_arguments() {
        let cmd = parse_bang("!rec 30s 3440x1440 60fps mp4 high cd=3", &presets()).unwrap();
        let BangCommand::Record(a) = cmd else {
            panic!("not record")
        };
        assert_eq!(a.duration_secs, Some(30));
        assert_eq!((a.width, a.height), (Some(3440), Some(1440)));
        assert_eq!(a.fps, Some(60));
        assert_eq!(a.format.as_deref(), Some("mp4"));
        assert_eq!(a.quality, Some(2));
        assert_eq!(a.countdown, Some(3));
    }

    #[test]
    fn parses_shorthand_and_durations() {
        let BangCommand::Record(a) = parse_bang("!rec 2m 1080p 30fps low", &presets()).unwrap()
        else {
            panic!()
        };
        assert_eq!(a.duration_secs, Some(120));
        assert_eq!((a.width, a.height), (Some(1920), Some(1080)));
        assert_eq!(a.fps, Some(30));
        assert_eq!(a.quality, Some(0));
        let BangCommand::Live(l) =
            parse_bang("!live twitch 6000k 1440p 60fps 2h", &presets()).unwrap()
        else {
            panic!()
        };
        assert_eq!(l.service.as_deref(), Some("twitch"));
        assert_eq!(l.bitrate_kbps, Some(6000));
        assert_eq!((l.width, l.height), (Some(2560), Some(1440)));
        assert_eq!(l.duration_secs, Some(7200));
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse_bang("!rec 0s", &presets()).is_err());
        assert!(parse_bang("!rec 9999x10", &presets()).is_err());
        assert!(parse_bang("!rec 999999fps", &presets()).is_err());
        assert!(parse_bang("!rec warp", &presets()).is_err());
        assert!(parse_bang("!nope", &presets()).is_err());
        assert!(parse_bang("!bitrate 10k", &presets()).is_err());
        assert!(parse_bang("!url notaurl", &presets()).is_err());
        assert!(parse_bang("!service youtube", &presets()).is_err());
        assert!(parse_bang("!rec 5000k", &presets()).is_err());
    }

    #[test]
    fn saved_presets_fill_in_arguments() {
        let mut list = presets();
        let mut quick = Preset::new("!quick", false);
        quick.duration_secs = Some(30);
        quick.fps = Some(60);
        quick.width = Some(3440);
        quick.height = Some(1440);
        upsert_preset(&mut list, quick);
        let BangCommand::Record(a) = parse_bang("!quick high", &list).unwrap() else {
            panic!()
        };
        assert_eq!(a.duration_secs, Some(30));
        assert_eq!(a.fps, Some(60));
        assert_eq!((a.width, a.height), (Some(3440), Some(1440)));
        assert_eq!(a.quality, Some(2));
    }

    #[test]
    fn save_command_forms() {
        let list = presets();
        let BangCommand::Save { name, preset, kind } =
            parse_bang("!save !clip = !rec 30s 3440x1440 60fps", &list).unwrap()
        else {
            panic!()
        };
        assert_eq!(name, "!clip");
        assert_eq!(kind, "record");
        let p = preset.unwrap();
        assert_eq!(p.duration_secs, Some(30));
        assert_eq!(p.width, Some(3440));
        assert_eq!(p.fps, Some(60));

        let BangCommand::Save { name, preset, kind } = parse_bang("!save !mine", &list).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (name.as_str(), preset.is_none(), kind.as_str()),
            ("!mine", true, "record")
        );
        let BangCommand::Save { name, kind, .. } = parse_bang("!save live !mylive", &list).unwrap()
        else {
            panic!()
        };
        assert_eq!((name.as_str(), kind.as_str()), ("!mylive", "live"));
        assert!(parse_bang("!save bad name", &list).is_err());
    }

    #[test]
    fn key_material_is_not_shown_in_previews() {
        let list = presets();
        let desc = describe_bang("!key super-secret-stream-key", &list).unwrap();
        assert!(!desc.contains("super-secret"));
        let cmd = parse_bang("!key super-secret", &list).unwrap();
        assert_eq!(cmd, BangCommand::SetKey("super-secret".to_string()));
    }

    #[test]
    fn previews_describe_actions() {
        let list = presets();
        let desc = describe_bang("!rec 30s 3440x1440 60fps", &list).unwrap();
        assert!(desc.contains("30s") && desc.contains("3440 × 1440") && desc.contains("60 fps"));
        let desc = describe_bang("!live twitch 6000k 1080p 60fps", &list).unwrap();
        assert!(
            desc.contains("Twitch") && desc.contains("6000 kbps") && desc.contains("until stopped")
        );
        assert!(describe_bang("!unknown", &list).is_err());
    }

    #[test]
    fn presets_round_trip_through_json() {
        let p = Preset {
            name: "!x".into(),
            kind: "live".into(),
            duration_secs: Some(60),
            width: Some(1920),
            height: Some(1080),
            fps: Some(60),
            format: None,
            quality: None,
            countdown: Some(3),
            bitrate_kbps: Some(8000),
            service: Some("kick".into()),
        };
        let json = serde_json::to_string(&vec![p.clone()]).unwrap();
        let back: Vec<Preset> = serde_json::from_str(&json).unwrap();
        assert_eq!(back[0], p);
        let bang = preset_to_bang(&p);
        let BangCommand::Live(a) = parse_bang(&bang, &presets()).unwrap() else {
            panic!("{bang}")
        };
        assert_eq!(a.fps, Some(60));
        assert_eq!(a.duration_secs, Some(60));
        assert_eq!(a.countdown, Some(3));
        assert_eq!(a.bitrate_kbps, Some(8000));
        assert_eq!(a.service.as_deref(), Some("kick"));
    }
}
