//! mpv event handling: file lifecycle and observed property updates.

use std::time::{Duration, Instant};

use super::mpv::{
    self, mpv_event, mpv_event_end_file, MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR,
    MPV_END_FILE_REASON_QUIT, MPV_END_FILE_REASON_STOP, MPV_EVENT_END_FILE,
    MPV_EVENT_FILE_LOADED, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE,
};
use super::types::{EndReason as EndReasonT, PlaybackState as PlaybackStateT};
use super::core::{normalize_position, Player};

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
                let mut flag = 1;
                if mpv::get_property_flag(self.handle, "seekable", &mut flag) >= 0 {
                    self.seekable = flag != 0;
                }
                self.chapters = self.read_chapters();
            }
            MPV_EVENT_PROPERTY_CHANGE => {
                if ev.data.is_null() {
                    return;
                }
                let Some(name) = self.observed.get(&ev.reply_userdata).cloned() else {
                    return;
                };
                match name.as_str() {
                    "pause" => {
                        let mut flag = 0;
                        if mpv::get_property_flag(self.handle, "pause", &mut flag) >= 0 {
                            let paused = flag != 0;
                            if !self.idle {
                                self.state = if paused {
                                    PlaybackStateT::Paused
                                } else {
                                    PlaybackStateT::Playing
                                };
                            }
                        }
                    }
                    "duration" => {
                        let mut v = 0.0;
                        if mpv::get_property_double(self.handle, "duration", &mut v) >= 0 {
                            self.duration = v;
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
                        if now.duration_since(self.last_position_signal) >= Duration::from_millis(250) {
                            let mut v = 0.0;
                            if mpv::get_property_double(self.handle, "time-pos", &mut v) >= 0 {
                                self.last_position_signal = now;
                                self.position = normalize_position(v);
                            }
                        }
                    }
                    "volume" => {
                        let mut v = 0.0;
                        if mpv::get_property_double(self.handle, "volume", &mut v) >= 0 {
                            self.volume = v.round() as i32;
                        }
                    }
                    "mute" => {
                        let mut flag = 0;
                        if mpv::get_property_flag(self.handle, "mute", &mut flag) >= 0 {
                            self.mute = flag != 0;
                        }
                    }
                    "speed" => {
                        let mut v = 0.0;
                        if mpv::get_property_double(self.handle, "speed", &mut v) >= 0 {
                            self.speed = v;
                        }
                    }
                    "media-title" => {
                        if let Some(title) = mpv::get_property_string(self.handle, "media-title") {
                            self.title = title;
                        }
                    }
                    "idle-active" => {
                        let mut flag = 1;
                        if mpv::get_property_flag(self.handle, "idle-active", &mut flag) >= 0 {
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
                        let mut flag = 1;
                        if mpv::get_property_flag(self.handle, "seekable", &mut flag) >= 0 {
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
            _ => {}
        }
    }
}
