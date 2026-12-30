use super::{ffmpeg::home, log};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use windows::{
    Win32::{
        System::{
            Com::CoTaskMemFree,
            Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW},
        },
        UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::{PCWSTR, w},
};

/// Seconds of the past that instant replay can keep.
pub const REPLAYS: [(u32, &str); 6] = [(15, "15 seconds"), (30, "30 seconds"), (60, "1 minute"), (120, "2 minutes"), (300, "5 minutes"), (600, "10 minutes")];
pub const LIMITS: [u32; 7] = [0, 8, 10, 25, 50, 100, 500];
pub const RATES: [u32; 7] = [30, 60, 90, 120, 144, 165, 240];

/// Kept in the same file, under the same names, as Taketwo 1 used.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    pub area: Option<Vec<i32>>,
    pub tray_hint_shown: bool,
    pub copy_when_done: bool,
    pub mode: String,
    pub cursor: bool,
    pub system_sound: bool,
    pub microphone: bool,
    pub microphone_id: Option<String>,
    pub format: String,
    pub quality: usize,
    pub fps: u32,
    pub folder: PathBuf,
    /// Megabytes that saved videos should stay under, or 0.
    pub size_limit: u32,
    pub separate_tracks: bool,
    pub replay: bool,
    pub replay_seconds: u32,
    /// Which monitor, counted from the left, or 0 for the main one.
    pub replay_monitor: usize,
    pub show_clicks: bool,
    pub show_keys: bool,
    pub zoom: bool,
    /// Empty for none.
    pub record_key: String,
    pub pause_key: String,
    pub replay_key: String,
    pub zoom_key: String,
    /// Anything a different version wrote is kept for it.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            area: None,
            tray_hint_shown: false,
            copy_when_done: true,
            mode: "full".into(),
            cursor: true,
            system_sound: true,
            microphone: false,
            microphone_id: None,
            format: "mp4".into(),
            quality: 1,
            fps: 60,
            folder: videos().join("Taketwo"),
            size_limit: 0,
            separate_tracks: false,
            replay: false,
            replay_seconds: 30,
            replay_monitor: 0,
            show_clicks: false,
            show_keys: false,
            zoom: false,
            record_key: "Ctrl+Shift+F9".into(),
            pause_key: "Ctrl+Shift+F10".into(),
            replay_key: "Ctrl+Shift+F7".into(),
            zoom_key: "Ctrl+Shift+F6".into(),
            other: Default::default(),
        }
    }
}

fn videos() -> PathBuf {
    unsafe {
        let found = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as _));
            s
        });
        found.map_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Videos"), PathBuf::from)
    }
}

impl Settings {
    pub fn load() -> Self {
        let mut s: Self = fs::read_to_string(home().join("settings.json")).ok().and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()).unwrap_or_default();
        s.quality = s.quality.min(2);
        if !RATES.contains(&s.fps) {
            s.fps = 60;
        }
        if !REPLAYS.iter().any(|r| r.0 == s.replay_seconds) {
            s.replay_seconds = 30;
        }
        if !LIMITS.contains(&s.size_limit) {
            s.size_limit = 0;
        }
        s
    }

    pub fn save(&self) {
        let _ = fs::create_dir_all(home());
        // Written beside the old file first, so a power cut can't leave half of one.
        let (file, part) = (home().join("settings.json"), home().join("settings.json.new"));
        let text = serde_json::to_string(self).unwrap_or_default();
        if let Err(e) = fs::write(&part, text).and_then(|()| fs::rename(&part, &file)) {
            log::write(format_args!("Settings: {e}"));
        }
    }
}

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

/// Whether Windows opens Taketwo when you sign in.
pub fn starts_with_windows() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("Taketwo"), RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

pub fn start_with_windows(on: bool) -> bool {
    unsafe {
        if !on {
            return RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Taketwo")).is_ok();
        }
        let Ok(exe) = std::env::current_exe() else { return false };
        let line: Vec<u16> = format!("\"{}\" --background\0", exe.display()).encode_utf16().collect();
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("Taketwo"), REG_SZ.0, Some(line.as_ptr().cast()), size_of_val(&line[..]) as u32).is_ok()
    }
}
