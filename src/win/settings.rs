use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::log::{Log, home_dir};
use super::native::my_videos_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    /// Last chosen area: left, top, width, height in screen pixels.
    pub area: Option<Vec<i32>>,
    pub tray_hint_shown: bool,
    /// Put each finished recording on the clipboard, ready to paste into a chat.
    pub copy_when_done: bool,
    pub mode: String,
    pub cursor: bool,
    pub system_sound: bool,
    pub microphone: bool,
    pub microphone_id: Option<String>,
    pub format: String,
    pub quality: usize,
    pub fps: i32,
    /// Seconds to wait before a recording starts (0, 3 or 5).
    pub countdown: u32,
    pub folder: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            area: None,
            tray_hint_shown: false,
            copy_when_done: true,
            mode: "full".to_string(),
            cursor: true,
            system_sound: true,
            microphone: false,
            microphone_id: None,
            format: "mp4".to_string(),
            quality: 1,
            fps: 60,
            countdown: 0,
            folder: my_videos_dir()
                .join("Taketwo")
                .to_string_lossy()
                .into_owned(),
        }
    }
}

impl Settings {
    pub const RATES: &'static [i32] = &[30, 60, 90, 120, 144, 165, 240];
    pub const COUNTDOWNS: &'static [u32] = &[0, 3, 5];

    fn file_path() -> PathBuf {
        home_dir().join("settings.json")
    }

    /// The app was first called Screentake. Bring its settings, and any unsaved recording, along.
    pub fn move_from_old_name() {
        let home = home_dir();
        let Some(parent) = home.parent() else {
            return;
        };
        let old = parent.join("Screentake");
        if !old.exists() || home.exists() {
            return;
        }
        if let Err(e) = fs::rename(&old, home) {
            Log::write(format!("Moving old settings: {e}"));
            return;
        }
        let mut s = Self::load();
        let videos = my_videos_dir();
        let old_folder = videos.join("Screentake").to_string_lossy().into_owned();
        if s.folder == old_folder {
            s.folder = videos.join("Taketwo").to_string_lossy().into_owned();
            s.save();
        }
    }

    pub fn load() -> Self {
        let path = Self::file_path();
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(mut s) = serde_json::from_str::<Self>(&raw) else {
            return Self::default();
        };
        s.quality = s.quality.min(2);
        if s.area.as_ref().is_some_and(|a| a.len() != 4) {
            s.area = None;
        }
        if !Self::RATES.contains(&s.fps) {
            s.fps = 60;
        }
        if !Self::COUNTDOWNS.contains(&s.countdown) {
            s.countdown = 0;
        }
        s
    }

    pub fn save(&self) {
        let home = home_dir();
        if let Err(e) = fs::create_dir_all(home) {
            Log::write(e.to_string());
            return;
        }
        match serde_json::to_string(self) {
            Ok(json) => {
                if let Err(e) = fs::write(Self::file_path(), json) {
                    Log::write(e.to_string());
                }
            }
            Err(e) => Log::write(e.to_string()),
        }
    }
}
