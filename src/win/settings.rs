use super::{ffmpeg::home, log};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath}};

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
