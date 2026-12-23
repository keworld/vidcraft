//! Core player state and the small value types it exposes.

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use super::types::{EndReason as EndReasonT, PlaybackState as PlaybackStateT};

/// One chapter of the current file (mpv `chapter-list`).
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub time: f64,
    pub title: String,
}

/// Video picture geometry inside the render surface, in physical pixels,
/// exactly as mpv computed it. Margins are integers and can differ by one
/// pixel per side; an independent float fit cannot reproduce that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoPicture {
    pub surface_width: i64,
    pub surface_height: i64,
    pub margin_top: i64,
    pub margin_bottom: i64,
    pub margin_left: i64,
    pub margin_right: i64,
}

/// Player: facade over the libmpv handle.
pub struct Player {
    pub(super) handle: *mut c_void,
    pub(super) initialized: bool,
    pub(super) state: PlaybackStateT,
    pub(super) duration: f64,
    pub(super) position: f64,
    pub(super) volume: i32,
    pub(super) mute: bool,
    pub(super) speed: f64,
    pub(super) title: String,
    pub(super) idle: bool,
    pub(super) seekable: bool,
    pub(super) chapters: Vec<Chapter>,
    /// Bumped whenever the chapter list changes (UI caches key on it).
    pub(super) chapters_revision: u64,
    pub(super) observed: HashMap<u64, String>,
    pub(super) next_userdata: u64,
    pub(super) last_position_signal: Instant,
    pub(super) last_end_reason: Option<EndReasonT>,
    pub(super) file_generation: u64,
    /// A seek command was issued and mpv has not reported playback restart.
    pub(super) seeking: bool,
}

/// Normalize an engine timestamp for display and mapping: non-finite or
/// negative values become 0, everything else is kept. mpv already reports
/// file-relative times starting at 0, so nothing is subtracted here.
pub(super) fn normalize_position(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.max(0.0)
    } else {
        0.0
    }
}
