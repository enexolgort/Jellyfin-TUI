//! What the rest of the desktop sees of playback (MPRIS on Linux): a plain
//! snapshot built from the app state, and the commands that come back.

// Only the MPRIS server (Linux) builds and reads these.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use super::app::Repeat;

/// The playing item as other apps should show it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaTrack {
    pub item_id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_artists: Vec<String>,
    pub track_number: Option<i32>,
    /// Seconds.
    pub duration: Option<f64>,
    /// The item whose primary image is the cover (itself, its album or series).
    pub art_item_id: Option<String>,
}

/// Playback as seen from outside. `track` is `None` when nothing plays.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaState {
    pub track: Option<MediaTrack>,
    pub paused: bool,
    /// Seconds.
    pub position: f64,
    pub shuffle: bool,
    pub repeat: Repeat,
}

/// A command from outside the terminal: media keys, a status bar, `playerctl`.
#[derive(Debug, Clone, PartialEq)]
pub enum Remote {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// Relative seek, seconds.
    SeekBy(f64),
    /// Absolute seek within `item_id` (ignored if something else plays by now).
    SeekTo {
        item_id: String,
        seconds: f64,
    },
    Shuffle(bool),
    Repeat(Repeat),
}
