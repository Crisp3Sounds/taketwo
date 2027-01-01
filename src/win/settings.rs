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
    /// Show a live thumbnail of the source in the main window while idle.
    pub live_preview: bool,
    /// Scene switch transition: "fade" or "cut".
    pub scene_transition: String,
    pub scene_fade_ms: u32,
    pub folder: String,
    /// Live streaming settings. "twitch", "kick", "rumble" or "custom".
    pub stream_service: String,
    /// Ingest server used for Rumble and custom services, e.g. rtmp://server/app.
    pub stream_url: String,
    pub stream_bitrate: u32,
    /// 0 x 0 means stream at the source resolution.
    pub stream_width: u32,
    pub stream_height: u32,
    /// Stream key encrypted with Windows DPAPI (hex).
    pub stream_key_enc: String,
    /// Keep a local MKV copy while streaming.
    pub stream_copy_local: bool,
    /// Mixer strip gains for PC sound and microphone (1.0 = 100%, 0..=4).
    pub system_gain: f32,
    pub mic_gain: f32,
    /// Sync offsets in milliseconds for the two mixer strips.
    pub system_offset_ms: i32,
    pub mic_offset_ms: i32,
    /// High-pass + noise gate on the microphone.
    pub mic_dsp: bool,
    /// OpenSubsonic music server connection.
    pub subsonic_url: String,
    pub subsonic_user: String,
    /// Password encrypted with Windows DPAPI (hex).
    pub subsonic_pass_enc: String,
    /// Discord/Fluxer Rich Presence application id (empty = off).
    pub presence_client_id: String,
    /// Optional custom IPC pipe path for Fluxer or other compatible clients.
    pub presence_pipe: String,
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
            live_preview: true,
            scene_transition: "fade".to_string(),
            scene_fade_ms: 220,
            folder: my_videos_dir()
                .join("Taketwo")
                .to_string_lossy()
                .into_owned(),
            stream_service: "twitch".to_string(),
            stream_url: String::new(),
            stream_bitrate: 6000,
            stream_width: 0,
            stream_height: 0,
            stream_key_enc: String::new(),
            stream_copy_local: true,
            system_gain: 1.0,
            mic_gain: 1.0,
            system_offset_ms: 0,
            mic_offset_ms: 0,
            mic_dsp: true,
            subsonic_url: String::new(),
            subsonic_user: String::new(),
            subsonic_pass_enc: String::new(),
            presence_client_id: String::new(),
            presence_pipe: String::new(),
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
        if !["twitch", "kick", "rumble", "custom"].contains(&s.stream_service.as_str()) {
            s.stream_service = "twitch".to_string();
        }
        s.system_gain = s.system_gain.clamp(0.0, 4.0);
        s.mic_gain = s.mic_gain.clamp(0.0, 4.0);
        s.system_offset_ms = s.system_offset_ms.clamp(-2000, 2000);
        s.mic_offset_ms = s.mic_offset_ms.clamp(-2000, 2000);
        if !["cut", "fade"].contains(&s.scene_transition.as_str()) {
            s.scene_transition = "fade".to_string();
        }
        s.scene_fade_ms = s.scene_fade_ms.clamp(50, 2000);
        s.stream_bitrate = s.stream_bitrate.clamp(300, 60_000);
        let valid_dims = (s.stream_width == 0 && s.stream_height == 0)
            || ((320..=7680).contains(&s.stream_width) && (180..=4320).contains(&s.stream_height));
        if !valid_dims {
            s.stream_width = 0;
            s.stream_height = 0;
        } else {
            s.stream_width &= !1;
            s.stream_height &= !1;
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
