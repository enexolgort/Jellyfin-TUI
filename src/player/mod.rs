//! Playback through mpv: process launch, JSON IPC, and the playback session
//! that keeps the server informed. Knows nothing about the UI.

// Parts of this API are consumed by the TUI, which wires playback separately.
#![allow(dead_code, unused_imports)]

pub mod ipc;
pub mod mpv;
pub mod session;
pub mod tracks;

pub use ipc::{EndReason, PlayerEvent};
pub use mpv::PlayerOptions;
pub use session::{
    PlayRequest, PlaybackEvent, PlaybackHandle, PlaybackOutcome, PlayerControl, play_item,
    run_playback, spawn_playback,
};
pub use tracks::{MpvTrack, TrackPlan};
