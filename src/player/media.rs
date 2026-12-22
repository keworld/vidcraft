//! Media facts the visualizer derives from the mpv track list and audio
//! clock.
//!
//! Album art is a video track too: only a real video track disables the
//! visualizer, and mpv is told not to draw the cover (`audio-display=no`).

use super::core::Player;
use super::mpv;

/// Facts about the loaded media.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaInfo {
    /// At least one video track that is not album art.
    pub has_video: bool,
    /// Selected audio track ff-index (`-map 0:N`), when mpv reports one.
    pub audio_ff_index: Option<i64>,
    /// External audio file of the selected track, when there is one.
    pub external_audio: Option<String>,
}

/// Whether one track makes the file a video (album art does not count).
pub fn track_is_video(kind: &str, albumart: bool) -> bool {
    kind == "video" && !albumart
}

/// ff-index normalization: negative means "no stream".
pub fn normalize_ff_index(raw: i64) -> Option<i64> {
    (raw >= 0).then_some(raw)
}

/// Audio clock normalization: only a finite, non-negative timestamp is one.
pub fn normalize_audio_pts(raw: f64) -> Option<f64> {
    (raw.is_finite() && raw >= 0.0).then_some(raw)
}

impl Player {
    /// Read the current track list into [`MediaInfo`].
    pub fn media_info(&self) -> MediaInfo {
        if self.handle.is_null() || !self.initialized {
            return MediaInfo::default();
        }
        let mut info = MediaInfo::default();
        let mut count: i64 = 0;
        if mpv::get_property_int64(self.handle, "track-list/count", &mut count) >= 0 {
            for index in 0..count.max(0) {
                let Some(kind) =
                    mpv::get_property_string(self.handle, &format!("track-list/{index}/type"))
                else {
                    continue;
                };
                let mut albumart = 0;
                let has_albumart = mpv::get_property_flag(
                    self.handle,
                    &format!("track-list/{index}/albumart"),
                    &mut albumart,
                ) >= 0
                    && albumart != 0;
                if track_is_video(&kind, has_albumart) {
                    info.has_video = true;
                }
            }
        }
        let mut ff_index: i64 = -1;
        if mpv::get_property_int64(self.handle, "current-tracks/audio/ff-index", &mut ff_index) >= 0
        {
            info.audio_ff_index = normalize_ff_index(ff_index);
        }
        if let Some(name) =
            mpv::get_property_string(self.handle, "current-tracks/audio/external-filename")
        {
            if !name.is_empty() {
                info.external_audio = Some(name);
            }
        }
        info
    }

    /// The audio clock in media seconds: the visualizer's sync source
    /// (`time-pos` is the fallback, handled by the caller).
    pub fn audio_pts(&self) -> Option<f64> {
        if self.handle.is_null() || !self.initialized {
            return None;
        }
        let mut pts = 0.0;
        if mpv::get_property_double(self.handle, "audio-pts", &mut pts) >= 0 {
            normalize_audio_pts(pts)
        } else {
            None
        }
    }
}

#[cfg(test)]
#[path = "../tests/player/media.rs"]
mod tests;
