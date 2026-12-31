//! Music playback through the Windows MediaPlayer (WinRT). Audio goes to the default
//! output device, so PC-sound capture and live streams pick it up automatically.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Foundation::{TypedEventHandler, Uri};
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlaybackState, MediaPlayer};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{HSTRING, IInspectable};

#[derive(Debug, Clone)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub url: String,
}

pub struct Player {
    player: MediaPlayer,
    pub queue: Vec<Track>,
    pub index: usize,
    pub current: Option<Track>,
    volume: f64,
    ended: Arc<AtomicBool>,
}

impl Player {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            let player = MediaPlayer::new().map_err(|e| format!("MediaPlayer unavailable: {e}"))?;
            let _ = player.SetAutoPlay(true);
            let _ = player.SetVolume(0.8);
            let ended = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&ended);
            let _ = player.MediaEnded(&TypedEventHandler::<MediaPlayer, IInspectable>::new(
                move |_sender, _args| {
                    flag.store(true, Ordering::Relaxed);
                    Ok(())
                },
            ));
            Ok(Self {
                player,
                queue: Vec::new(),
                index: 0,
                current: None,
                volume: 0.8,
                ended,
            })
        }
    }

    pub fn play_index(&mut self, index: usize) -> Result<(), String> {
        let Some(track) = self.queue.get(index).cloned() else {
            return Err("Nothing queued to play.".to_string());
        };
        self.index = index;
        self.ended.store(false, Ordering::Relaxed);
        let uri = Uri::CreateUri(&HSTRING::from(track.url.as_str()))
            .map_err(|e| format!("Invalid stream URL: {e}"))?;
        let source =
            MediaSource::CreateFromUri(&uri).map_err(|e| format!("Could not open stream: {e}"))?;
        self.player
            .SetSource(&source)
            .map_err(|e| format!("Could not open stream: {e}"))?;
        self.player
            .Play()
            .map_err(|e| format!("Could not start playback: {e}"))?;
        self.current = Some(track);
        Ok(())
    }

    /// Returns true once when the current track reached its natural end.
    pub fn take_ended(&self) -> bool {
        self.ended.swap(false, Ordering::Relaxed)
    }

    /// Moves to the next queued track after one finishes; returns false at the end of the queue.
    pub fn advance_after_end(&mut self) -> bool {
        if self.index + 1 < self.queue.len() {
            self.play_index(self.index + 1).is_ok()
        } else {
            self.current = None;
            false
        }
    }

    pub fn next(&mut self) -> Result<(), String> {
        if self.queue.is_empty() {
            return Err("Playback queue is empty.".to_string());
        }
        let n = (self.index + 1) % self.queue.len();
        self.play_index(n)
    }

    pub fn prev(&mut self) -> Result<(), String> {
        if self.queue.is_empty() {
            return Err("Playback queue is empty.".to_string());
        }
        let n = (self.index + self.queue.len() - 1) % self.queue.len();
        self.play_index(n)
    }

    pub fn pause(&self) -> Result<(), String> {
        self.player.Pause().map_err(|e| e.to_string())
    }

    pub fn resume(&self) -> Result<(), String> {
        self.player.Play().map_err(|e| e.to_string())
    }

    pub fn set_volume(&mut self, percent: f64) {
        self.volume = (percent / 100.0).clamp(0.0, 1.0);
        let _ = self.player.SetVolume(self.volume);
    }

    pub fn state_label(&self) -> &'static str {
        let state = self
            .player
            .PlaybackSession()
            .and_then(|s| s.PlaybackState());
        match state {
            Ok(MediaPlaybackState::Playing) => "Playing",
            Ok(MediaPlaybackState::Paused) => "Paused",
            Ok(MediaPlaybackState::Opening) => "Opening",
            Ok(MediaPlaybackState::Buffering) => "Buffering",
            _ => "Stopped",
        }
    }

    pub fn now_playing(&self) -> String {
        match &self.current {
            Some(t) => {
                if t.artist.is_empty() {
                    format!("{} — {}", self.state_label(), t.title)
                } else {
                    format!("{} — {} · {}", self.state_label(), t.title, t.artist)
                }
            }
            None => "Nothing playing".to_string(),
        }
    }
}
