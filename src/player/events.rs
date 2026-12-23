//! mpv event handling: file lifecycle and observed property updates.

use std::time::{Duration, Instant};

use super::core::{normalize_position, Player};
use super::mpv::{
    self, mpv_event, mpv_event_end_file, MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR,
    MPV_END_FILE_REASON_QUIT, MPV_END_FILE_REASON_STOP, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED,
    MPV_EVENT_GET_PROPERTY_REPLY, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE,
};
use super::types::{EndReason as EndReasonT, PlaybackState as PlaybackStateT};

impl Player {
    /// Apply one mpv event to the cached state.
    pub(super) fn handle_event(&mut self, ev: mpv_event) {
        match ev.event_id {
            MPV_EVENT_END_FILE => {
                if ev.data.is_null() {
                    return;
                }
                // A pending seek dies with the file; do not wait for a
                // playback restart that will never come.
                self.seeking = false;
                let end = unsafe { &*(ev.data as *const mpv_event_end_file) };
                let reason = match end.reason {
                    MPV_END_FILE_REASON_EOF => EndReasonT::Eof,
                    MPV_END_FILE_REASON_STOP => EndReasonT::Stop,
                    MPV_END_FILE_REASON_QUIT => EndReasonT::Quit,
                    MPV_END_FILE_REASON_ERROR => EndReasonT::Error,
                    _ => EndReasonT::Unknown,
                };
                self.last_end_reason = Some(reason);
                match reason {
                    EndReasonT::Stop => {
                        self.state = PlaybackStateT::Stopped;
                        self.idle = true;
                    }
                    _ => {
                        self.state = PlaybackStateT::Idle;
                        self.idle = true;
                    }
                }
                if reason == EndReasonT::Eof && self.duration > 0.0 {
                    // The file played to its end: the thumb belongs on the
                    // right edge, not at the last frame's timestamp.
                    self.position = self.duration;
                }
            }
            MPV_EVENT_FILE_LOADED => {
                self.position = 0.0;
                self.idle = false;
                self.state = PlaybackStateT::Playing;
                self.seeking = false;
                self.file_generation = self.file_generation.wrapping_add(1);
                // No property read here: while mpv loads a file the core
                // lock is held and a synchronous read blocked the UI thread
                // for ~195 ms. Observed properties (seekable included)
                // arrive as events carrying their values; the chapter list
                // is requested asynchronously and decoded on its reply.
                self.chapters.clear();
                self.chapters_revision = self.chapters_revision.wrapping_add(1);
                self.request_chapters();
            }
            MPV_EVENT_PROPERTY_CHANGE => {
                if ev.data.is_null() {
                    return;
                }
                let Some(name) = self.observed.get(&ev.reply_userdata).cloned() else {
                    return;
                };
                // The value travels inside the event: never call
                // mpv_get_property here (it blocks during file loading).
                let property = unsafe { &*(ev.data as *const mpv::mpv_event_property) };
                match name.as_str() {
                    "pause" => {
                        if let Some(flag) = flag_value(property) {
                            if !self.idle {
                                self.state = if flag != 0 {
                                    PlaybackStateT::Paused
                                } else {
                                    PlaybackStateT::Playing
                                };
                            }
                        }
                    }
                    "duration" => {
                        if let Some(value) = double_value(property) {
                            self.duration = value;
                        }
                    }
                    "time-pos" => {
                        // After the file ended the position is pinned to the
                        // end (the thumb must sit at max); a trailing event
                        // must not pull it back.
                        if self.idle {
                            return;
                        }
                        let now = Instant::now();
                        if now.duration_since(self.last_position_signal)
                            >= Duration::from_millis(250)
                        {
                            if let Some(value) = double_value(property) {
                                self.last_position_signal = now;
                                self.position = normalize_position(value);
                            }
                        }
                    }
                    "volume" => {
                        if let Some(value) = double_value(property) {
                            self.volume = value.round() as i32;
                        }
                    }
                    "mute" => {
                        if let Some(flag) = flag_value(property) {
                            self.mute = flag != 0;
                        }
                    }
                    "speed" => {
                        if let Some(value) = double_value(property) {
                            self.speed = value;
                        }
                    }
                    "media-title" => {
                        if let Some(title) = string_value(property) {
                            self.title = title;
                        }
                    }
                    "idle-active" => {
                        if let Some(flag) = flag_value(property) {
                            self.idle = flag != 0;
                            if self.idle {
                                self.state = PlaybackStateT::Idle;
                            }
                        }
                    }
                    "seekable" => {
                        // Keep the last file's value while nothing is loaded:
                        // after the video ends the bar must stay usable (a
                        // seek then reloads the entry).
                        if self.idle {
                            return;
                        }
                        if let Some(flag) = flag_value(property) {
                            self.seekable = flag != 0;
                        }
                    }
                    _ => {}
                }
            }
            MPV_EVENT_PLAYBACK_RESTART => {
                // The seek (or unpause) is complete: the new frame is ready.
                self.seeking = false;
            }
            MPV_EVENT_GET_PROPERTY_REPLY => {
                if ev.data.is_null() {
                    return;
                }
                let Some(generation) = super::chapters::chapter_reply_generation(ev.reply_userdata)
                else {
                    return;
                };
                // A reply for an older file must not replace the current
                // file's chapters.
                if generation != self.file_generation {
                    return;
                }
                let property = unsafe { &*(ev.data as *const mpv::mpv_event_property) };
                if property.format != mpv::MPV_FORMAT_NODE || property.data.is_null() {
                    return;
                }
                let node = property.data as *mut mpv::mpv_node;
                let parsed = super::chapters::chapters_from_node(unsafe { &*node });
                // The node contents are mpv-owned: free them once copied.
                mpv::free_node_contents(node);
                self.chapters = parsed;
                self.chapters_revision = self.chapters_revision.wrapping_add(1);
            }
            _ => {}
        }
    }
}

/// FLAG value carried by a property change (no mpv call).
fn flag_value(property: &mpv::mpv_event_property) -> Option<i32> {
    (property.format == mpv::MPV_FORMAT_FLAG && !property.data.is_null())
        .then(|| unsafe { *(property.data as *const i32) })
}

/// DOUBLE value carried by a property change (no mpv call).
fn double_value(property: &mpv::mpv_event_property) -> Option<f64> {
    (property.format == mpv::MPV_FORMAT_DOUBLE && !property.data.is_null())
        .then(|| unsafe { *(property.data as *const f64) })
}

/// STRING value carried by a property change (no mpv call): the data points
/// at a `char*` owned by mpv, valid during the event.
fn string_value(property: &mpv::mpv_event_property) -> Option<String> {
    if property.format != mpv::MPV_FORMAT_STRING || property.data.is_null() {
        return None;
    }
    let text = unsafe { *(property.data as *const *const std::os::raw::c_char) };
    if text.is_null() {
        return None;
    }
    Some(
        unsafe { std::ffi::CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(test)]
#[path = "../tests/player/events.rs"]
mod tests;
