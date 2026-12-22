//! Player subtitle commands and track queries.

use crate::subtitle::{self, SubtitlePrefs, SubtitleSource, SubtitleTrack};

use super::mpv;
use super::types::Status as StatusT;
use super::core::Player;

impl Player {
    fn track_count(&self) -> i64 {
        mpv::get_property_string(self.handle, "track-list/count")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    }

    fn track_string(&self, index: i64, name: &str) -> Option<String> {
        mpv::get_property_string(self.handle, &format!("track-list/{index}/{name}"))
    }

    fn track_flag(&self, index: i64, name: &str) -> bool {
        let mut flag = 0;
        mpv::get_property_flag(self.handle, &format!("track-list/{index}/{name}"), &mut flag) >= 0
            && flag != 0
    }

    /// All subtitle tracks mpv knows about (embedded and external).
    pub fn subtitle_tracks(&self) -> Vec<SubtitleTrack> {
        if !self.initialized {
            return Vec::new();
        }
        let mut tracks = Vec::new();
        for index in 0..self.track_count() {
            if self.track_string(index, "type").as_deref() != Some("sub") {
                continue;
            }
            let Some(id) = self
                .track_string(index, "id")
                .and_then(|value| value.parse().ok())
            else {
                continue;
            };
            let path = self
                .track_string(index, "external-filename")
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from);
            let external = self.track_flag(index, "external") || path.is_some();
            let mut language = self
                .track_string(index, "lang")
                .filter(|value| !value.trim().is_empty());
            if language.is_none() {
                if let Some(path) = &path {
                    language = subtitle::language_from_filename(path);
                }
            }
            let (forced_name, sdh_name) = path
                .as_deref()
                .map(subtitle::flags_from_filename)
                .unwrap_or((false, false));
            tracks.push(SubtitleTrack {
                id,
                source: if external {
                    SubtitleSource::External
                } else {
                    SubtitleSource::Embedded
                },
                codec: self.track_string(index, "codec").unwrap_or_default(),
                language,
                title: self.track_string(index, "title").unwrap_or_default(),
                path,
                is_default: self.track_flag(index, "default"),
                is_forced: self.track_flag(index, "forced") || forced_name,
                is_sdh: self.track_flag(index, "hearing-impaired") || sdh_name,
            });
        }
        tracks
    }

    /// Language of the current (or first) audio track, for forced-subtitle
    /// decisions.
    pub fn audio_language(&self) -> Option<String> {
        if !self.initialized {
            return None;
        }
        let current = mpv::get_property_string(self.handle, "aid").and_then(|v| v.parse::<i64>().ok());
        let mut first = None;
        for index in 0..self.track_count() {
            if self.track_string(index, "type").as_deref() != Some("audio") {
                continue;
            }
            let language = self
                .track_string(index, "lang")
                .filter(|value| !value.trim().is_empty());
            let id = self.track_string(index, "id").and_then(|v| v.parse::<i64>().ok());
            if id == current {
                return language;
            }
            if first.is_none() {
                first = language;
            }
        }
        first
    }

    /// Current subtitle track id (`None` = off).
    pub fn subtitle_id(&self) -> Option<i64> {
        mpv::get_property_string(self.handle, "sid").and_then(|value| value.parse().ok())
    }

    pub fn subtitle_delay(&self) -> f64 {
        let mut value = 0.0;
        mpv::get_property_double(self.handle, "sub-delay", &mut value);
        value
    }

    pub fn subtitle_visible(&self) -> bool {
        let mut flag = 1;
        mpv::get_property_flag(self.handle, "sub-visibility", &mut flag);
        flag != 0
    }

    pub fn set_subtitle_visibility(&mut self, visible: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_flag("sub-visibility", visible)
    }

    pub fn set_subtitle_track(&mut self, id: Option<i64>) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let value = id.map_or_else(|| "no".to_string(), |id| id.to_string());
        self.set_string("sid", &value)
    }

    /// mpv's `cycle sub` (forward) / `cycle sub down` (backward).
    pub fn cycle_subtitle(&mut self, forward: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let args: &[&str] = if forward {
            &["cycle", "sub"]
        } else {
            &["cycle", "sub", "down"]
        };
        self.run_command(args)
    }

    pub fn set_subtitle_delay(&mut self, seconds: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_double("sub-delay", seconds)
    }

    /// Extra bottom margin (mpv 720p-scaled units) so subtitles clear the
    /// control panel while it is visible.
    pub fn set_subtitle_margin_offset(&mut self, offset: i64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_int("sub-margin-y-offset", offset)
    }


    pub fn set_subtitle_codepage(&mut self, codepage: &str) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_string("sub-codepage", codepage)
    }

    pub fn reload_subtitles(&mut self) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.run_command(&["sub-reload"])
    }

    /// Load an external subtitle file and select it.
    pub fn add_subtitle_file(
        &mut self,
        path: &str,
        title: Option<&str>,
        language: Option<&str>,
    ) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let mut args = vec!["sub-add", path, "select"];
        if let Some(title) = title {
            args.push(title);
            if let Some(language) = language {
                args.push(language);
            }
        }
        self.run_command(&args)
    }

    /// Set the subtitle search behavior once: exact same-name files plus the
    /// conventional `Subs/` and `Subtitles/` directories.
    pub fn configure_subtitle_defaults(&mut self) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_string("sub-auto", "fuzzy")?;
        for path in ["Subs", "Subtitles"] {
            self.run_command(&["change-list", "sub-file-paths", "append", path])?;
        }
        Ok(())
    }

    /// Push the global subtitle preferences to mpv. Track/visibility/delay are
    /// per-video and are handled separately.
    pub fn apply_subtitle_prefs(&mut self, prefs: &SubtitlePrefs) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let languages = prefs.preferred_languages().join(",");
        self.set_string("slang", &languages)?;
        if prefs.font.trim().is_empty() {
            self.set_string("sub-font", "sans-serif")?;
        } else {
            self.set_string("sub-font", prefs.font.trim())?;
        }
        self.set_double("sub-font-size", prefs.mpv_font_size())?;
        self.set_string("sub-color", &prefs.mpv_text_color())?;
        self.set_double("sub-outline-size", prefs.mpv_outline())?;
        self.set_string("sub-outline-color", &prefs.mpv_outline_color())?;
        self.set_string("sub-back-color", &prefs.mpv_back_color())?;
        self.set_int("sub-margin-y", prefs.mpv_margin_y())?;
        self.set_string("sub-ass-override", prefs.mpv_ass_override())
    }
}
