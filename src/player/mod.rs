//! Player facade: commands/queries/state; drains mpv events.
//!
//! This is the single composition point over the mpv FFI bindings. All mpv
//! API calls happen on this (UI) thread; the wakeup callback only flips an
//! atomic flag (event_loop.rs) and events are drained via
//! event_loop::drain.

pub mod backend_options;
pub mod event_loop;
pub mod mpv;
pub mod renderer;
pub mod types;

mod commands;
mod events;
mod subtitles;

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use crate::player::mpv::{
    MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_PROPERTY_CHANGE, MPV_FORMAT_DOUBLE,
};
use crate::player::types::{
    EndReason as EndReasonT, PlaybackState as PlaybackStateT, Status as StatusT,
};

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
    handle: *mut c_void,
    initialized: bool,
    state: PlaybackStateT,
    duration: f64,
    position: f64,
    volume: i32,
    mute: bool,
    speed: f64,
    title: String,
    idle: bool,
    seekable: bool,
    chapters: Vec<Chapter>,
    observed: HashMap<u64, String>,
    next_userdata: u64,
    last_position_signal: Instant,
    last_end_reason: Option<EndReasonT>,
    file_generation: u64,
    /// A seek command was issued and mpv has not reported playback restart.
    seeking: bool,
}

impl Player {
    pub fn new() -> Self {
        Self {
            handle: std::ptr::null_mut(),
            initialized: false,
            state: PlaybackStateT::Idle,
            duration: 0.0,
            position: 0.0,
            volume: 100,
            mute: false,
            speed: 1.0,
            title: String::new(),
            idle: true,
            seekable: true,
            chapters: Vec::new(),
            observed: HashMap::new(),
            next_userdata: 1,
            last_position_signal: Instant::now(),
            last_end_reason: None,
            file_generation: 0,
            seeking: false,
        }
    }


    pub fn raw_handle(&self) -> *mut c_void {
        self.handle
    }

    pub(super) fn ensure_initialized(&self) -> Result<(), StatusT> {
        if self.initialized {
            Ok(())
        } else {
            Err(StatusT::error(
                "backend not initialized",
            ))
        }
    }

    /// One-time initialization: create the handle, apply the option set
    /// (headless adds vo=null/ao=null), initialize the player, observe
    /// properties, request events and register the C-safe wakeup callback.
    pub fn initialize(&mut self, headless: bool) -> Result<(), StatusT> {
        if self.initialized {
            return Ok(());
        }
        let handle = mpv::create();
        if handle.is_null() {
            return Err(StatusT::error("mpv handle not initialized"));
        }
        // Options must be set before mpv_initialize.
        for (name, value) in backend_options::options_for(headless) {
            if mpv::set_option_string(handle, name, value) < 0 {
                mpv::destroy(handle);
                return Err(StatusT::error(
                    format!("setting mpv option '{name}' failed"),
                ));
            }
        }
        // Opt-in mpv diagnostics (PV_MPV_LOG), no cost when off.
        if std::env::var_os("PV_MPV_LOG").is_some() {
            let _ = mpv::set_option_string(handle, "log-file", "/tmp/pv-mpv.log");
            let _ = mpv::set_option_string(handle, "msg-level", "all=v");
        }
        // Opt-in JSON IPC for read-only measurement probes (Phase 3b frame-drop
        // counters). Must be set before mpv_initialize; no effect when unset.
        if let Ok(path) = std::env::var("PV_MPV_IPC") {
            let _ = mpv::set_option_string(handle, "input-ipc-server", &path);
        }
        let rc = mpv::initialize(handle);
        if rc < 0 {
            mpv::destroy(handle);
            let message = mpv::error_string(rc).unwrap_or_else(|| "unknown".to_string());
            return Err(StatusT::error(
                format!("mpv_initialize failed: {message}"),
            ));
        }
        // Observe properties.
        let props = [
            "pause",
            "duration",
            "time-pos",
            "volume",
            "mute",
            "speed",
            "media-title",
            "idle-active",
            "seekable",
        ];
        for name in props {
            let format = if name == "time-pos" {
                MPV_FORMAT_DOUBLE
            } else {
                mpv::MPV_FORMAT_NONE
            };
            if mpv::observe_property(handle, self.next_userdata, name, format) < 0 {
                mpv::destroy(handle);
                return Err(StatusT::error(
                    format!("observing mpv property '{name}' failed"),
                ));
            }
            self.observed.insert(self.next_userdata, name.to_string());
            self.next_userdata += 1;
        }
        // Request events.
        for event in [MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_PROPERTY_CHANGE] {
            if mpv::request_event(handle, event, 1) < 0 {
                mpv::destroy(handle);
                return Err(StatusT::error(
                    "requesting mpv event failed",
                ));
            }
        }
        // C4-safe wakeup callback.
        event_loop::set_wakeup_callback(handle);

        self.handle = handle;
        self.initialized = true;
        // Initialize caches from mpv (not 0/false guesses).
        self.refresh_cached_values();
        Ok(())
    }

    fn refresh_cached_values(&mut self) {
        let mut v = 0.0;
        if mpv::get_property_double(self.handle, "duration", &mut v) >= 0 {
            self.duration = v;
        }
        let mut v = 0.0;
        if mpv::get_property_double(self.handle, "volume", &mut v) >= 0 {
            self.volume = v.round() as i32;
        }
        let mut flag = 0;
        if mpv::get_property_flag(self.handle, "mute", &mut flag) >= 0 {
            self.mute = flag != 0;
        }
        let mut v = 1.0;
        if mpv::get_property_double(self.handle, "speed", &mut v) >= 0 {
            self.speed = v;
        }
        if let Some(title) = mpv::get_property_string(self.handle, "media-title") {
            self.title = title;
        }
        let mut flag = 1;
        if mpv::get_property_flag(self.handle, "idle-active", &mut flag) >= 0 {
            self.idle = flag != 0;
        }
        let mut flag = 1;
        if mpv::get_property_flag(self.handle, "seekable", &mut flag) >= 0 {
            self.seekable = flag != 0;
        }
        if self.idle {
            self.state = PlaybackStateT::Idle;
        } else {
            self.state = PlaybackStateT::Playing;
        }
    }

    /// Read the chapter list through the per-index property paths
    /// (`chapter-list/count`, `chapter-list/N/time|title`), which the mpv
    /// property system exposes without node parsing.
    pub(super) fn read_chapters(&self) -> Vec<Chapter> {
        let mut count: i64 = 0;
        if mpv::get_property_int64(self.handle, "chapter-list/count", &mut count) < 0 || count <= 0 {
            return Vec::new();
        }
        let mut chapters = Vec::new();
        for index in 0..count.min(2000) {
            let mut time = 0.0;
            if mpv::get_property_double(
                self.handle,
                &format!("chapter-list/{index}/time"),
                &mut time,
            ) < 0
            {
                continue;
            }
            let title = mpv::get_property_string(
                self.handle,
                &format!("chapter-list/{index}/title"),
            )
            .unwrap_or_default();
            chapters.push(Chapter {
                time: normalize_position(time),
                title,
            });
        }
        chapters
    }

    // ----- subtitles ---------------------------------------------------------

    /// Counter incremented on every `FILE_LOADED`; the app applies per-video
    /// subtitle state when it changes.
    pub fn file_generation(&self) -> u64 {
        self.file_generation
    }

    /// A seek was issued and mpv has not reported `PLAYBACK_RESTART` yet: the
    /// new frame is not necessarily on screen.
    pub fn is_seeking(&self) -> bool {
        self.seeking
    }

    /// Exact picture rect mpv uses inside the render surface (`osd-dimensions`),
    /// in physical pixels. Read on demand: cheap, and it follows window resizes.
    pub fn video_picture(&self) -> Option<VideoPicture> {
        if self.handle.is_null() || !self.initialized {
            return None;
        }
        let read = |name: &str| -> Option<i64> {
            let mut value = 0i64;
            (mpv::get_property_int64(self.handle, name, &mut value) >= 0).then_some(value)
        };
        Some(VideoPicture {
            surface_width: read("osd-dimensions/w")?,
            surface_height: read("osd-dimensions/h")?,
            margin_top: read("osd-dimensions/mt")?,
            margin_bottom: read("osd-dimensions/mb")?,
            margin_left: read("osd-dimensions/ml")?,
            margin_right: read("osd-dimensions/mr")?,
        })
    }

    // ----- queries -----------------------------------------------------------

    pub fn state(&self) -> PlaybackStateT {
        self.state
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Whether the loaded file can be seeked (mpv `seekable`).
    pub fn is_seekable(&self) -> bool {
        self.seekable
    }

    /// Chapters of the loaded file, in playback order.
    pub fn chapters(&self) -> &[Chapter] {
        &self.chapters
    }

    pub fn volume(&self) -> i32 {
        self.volume
    }


    pub fn speed(&self) -> f64 {
        self.speed
    }


    pub fn idle_active(&self) -> bool {
        self.idle
    }

    /// Take the reason of the last ended file, if one ended since the last
    /// call (the playlist sequencer uses it to advance on end-of-file).
    pub fn take_end_reason(&mut self) -> Option<EndReasonT> {
        self.last_end_reason.take()
    }

    /// Drain pending mpv events on the UI thread (port of drainEvents).
    /// Returns whether any event was processed, so the caller can repaint.
    pub fn process_events(&mut self) -> bool {
        if self.handle.is_null() || !self.initialized {
            return false;
        }
        event_loop::take_wakeup_pending();
        let mut events = Vec::new();
        event_loop::drain(self.handle, |event| events.push(event));
        let processed = !events.is_empty();
        for event in events {
            self.handle_event(event);
        }
        processed
    }

    // ----- event handling ------------------------------------------------------

}

impl Drop for Player {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            mpv::destroy(self.handle);
        }
    }
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "../tests/player/mod.rs"]
mod tests;
