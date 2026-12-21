//! Subtitle controller: global style/language preferences, per-video track
//! state, selection rules, encoding, delay and the subtitle margin that keeps
//! text above the control panel.

use std::path::Path;

use crate::actions::CheckableState;
use crate::player::Player;
use crate::playlist::Playlist;
use crate::settings::Settings;
use crate::subtitle::{
    self, SavedChoice, SelectionInput, SubtitlePrefs, SubtitleTrack, VideoSubtitleState,
};

use super::notify_error;

/// Owns everything that describes the current subtitle selection.
pub(crate) struct SubtitleController {
    /// Global style/language preferences (shared by every video).
    pub(crate) prefs: SubtitlePrefs,
    pub(crate) tracks: Vec<SubtitleTrack>,
    /// Per-video key the saved track/delay/encoding belong to.
    pub(crate) video_key: Option<String>,
    pub(crate) state: VideoSubtitleState,
    /// mpv file generation the state was loaded for.
    pub(crate) generation: u64,
    pub(crate) refresh: bool,
    /// Mirror of the visibility last applied to mpv/checkables.
    pub(crate) applied_visible: bool,
    /// Last margin offset sent to mpv (720p-scaled units).
    pub(crate) margin_offset: i64,
}

impl SubtitleController {
    pub(crate) fn new(settings: &Settings, player: &mut Player) -> Self {
        // Subtitle style/language are global; track/delay/encoding are applied
        // per video once mpv reports FILE_LOADED.
        let prefs = SubtitlePrefs::load(settings);
        let _ = player.configure_subtitle_defaults();
        let _ = player.apply_subtitle_prefs(&prefs);
        Self {
            prefs,
            tracks: Vec::new(),
            video_key: None,
            state: VideoSubtitleState::default(),
            generation: 0,
            refresh: false,
            applied_visible: true,
            margin_offset: 0,
        }
    }

    fn current_video_stem(&self, playlist: &Playlist) -> String {
        playlist
            .current_item()
            .and_then(|item| {
                Path::new(&item.path)
                    .file_stem()
                    .map(|stem| stem.to_owned())
            })
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// A new video is ready in mpv: restore its per-video state and resolve
    /// the default subtitle track (spec §3.2).
    pub(crate) fn on_video_loaded(
        &mut self,
        player: &mut Player,
        settings: &Settings,
        checkables: &mut CheckableState,
        playlist: &Playlist,
    ) {
        self.video_key = playlist
            .current_item()
            .and_then(|item| subtitle::VideoKey::for_path(Path::new(&item.path)))
            .map(|key| key.id());
        self.state = self
            .video_key
            .as_deref()
            .map(|key| subtitle::load_video_state(settings, key))
            .unwrap_or_default();
        let _ = player.set_subtitle_delay(self.state.delay_ms as f64 / 1000.0);
        if self.state.encoding == "auto" {
            let _ = player.set_subtitle_codepage("auto");
        } else {
            let _ = player.set_subtitle_codepage(&self.state.encoding);
            let _ = player.reload_subtitles();
        }
        self.tracks = player.subtitle_tracks();
        self.apply_current_selection(player, checkables, playlist);
    }

    /// Apply the selection rules to the current track list.
    pub(crate) fn apply_current_selection(
        &mut self,
        player: &mut Player,
        checkables: &mut CheckableState,
        playlist: &Playlist,
    ) {
        let preferred = self.prefs.preferred_languages();
        let audio = player.audio_language();
        let video_stem = self.current_video_stem(playlist);
        let selected = {
            let input = SelectionInput {
                tracks: &self.tracks,
                preferred: &preferred,
                audio_language: audio.as_deref(),
                saved: &self.state,
                sdh: self.prefs.sdh,
                video_stem: &video_stem,
            };
            subtitle::select_track(&input).map(|track| track.id)
        };
        let _ = player.set_subtitle_track(selected);
        let _ = player.set_subtitle_visibility(selected.is_some());
        checkables.subtitle_visible = selected.is_some();
        self.applied_visible = selected.is_some();
        self.refresh_ui(player, checkables);
    }

    pub(crate) fn refresh_ui(&mut self, player: &Player, checkables: &mut CheckableState) {
        checkables.subtitle_tracks = self
            .tracks
            .iter()
            .map(|track| (track.id, track.label()))
            .collect();
        let visible = player.subtitle_visible();
        checkables.subtitle_sid = if visible { player.subtitle_id() } else { None };
        checkables.subtitle_delay_ms = (player.subtitle_delay() * 1000.0).round() as i64;
        checkables.subtitle_encoding = self.state.encoding.clone();
        checkables.subtitle_visible = visible;
    }

    /// Redraw the checkable mirror when a deferred change asked for it.
    pub(crate) fn pump(&mut self, player: &Player, checkables: &mut CheckableState) {
        if self.refresh {
            self.refresh = false;
            self.refresh_ui(player, checkables);
        }
    }

    pub(crate) fn persist(&mut self, settings: &mut Settings) {
        let Some(key) = self.video_key.clone() else {
            return;
        };
        subtitle::save_video_state(settings, &key, &self.state);
        let _ = settings.save();
    }

    /// User picked a track (or off): remember it for this video.
    pub(crate) fn select_track(
        &mut self,
        sid: Option<i64>,
        player: &mut Player,
        checkables: &mut CheckableState,
        settings: &mut Settings,
    ) {
        let _ = player.set_subtitle_track(sid);
        let visible = sid.is_some();
        let _ = player.set_subtitle_visibility(visible);
        checkables.subtitle_visible = visible;
        self.applied_visible = visible;
        match sid {
            Some(sid) => {
                let key = self
                    .tracks
                    .iter()
                    .find(|track| track.id == sid)
                    .map(SubtitleTrack::key)
                    .unwrap_or_else(|| format!("embedded:{sid}"));
                self.state.choice = SavedChoice::Track;
                self.state.track_key = key;
            }
            None => {
                self.state.choice = SavedChoice::Off;
                self.state.track_key.clear();
            }
        }
        self.persist(settings);
        self.refresh = true;
    }

    pub(crate) fn adjust_delay(
        &mut self,
        delta_ms: i64,
        player: &mut Player,
        settings: &mut Settings,
    ) {
        let current = (player.subtitle_delay() * 1000.0).round() as i64;
        let next = current + delta_ms;
        let _ = player.set_subtitle_delay(next as f64 / 1000.0);
        self.state.delay_ms = next;
        self.persist(settings);
        self.refresh = true;
    }

    pub(crate) fn change_font_size(
        &mut self,
        delta: f32,
        player: &mut Player,
        settings: &mut Settings,
    ) {
        self.prefs.font_size_percent = (self.prefs.font_size_percent + delta).clamp(2.0, 12.0);
        self.prefs.save(settings);
        let _ = settings.save();
        let _ = player.apply_subtitle_prefs(&self.prefs);
    }

    pub(crate) fn set_encoding(
        &mut self,
        encoding: &str,
        player: &mut Player,
        settings: &mut Settings,
        checkables: &mut CheckableState,
        playlist: &Playlist,
    ) {
        self.state.encoding = encoding.to_string();
        let _ = player.set_subtitle_codepage(encoding);
        let _ = player.reload_subtitles();
        self.persist(settings);
        self.tracks = player.subtitle_tracks();
        self.apply_current_selection(player, checkables, playlist);
    }

    /// Load a subtitle file picked by the user or dropped on the window.
    pub(crate) fn add_external(
        &mut self,
        path: &Path,
        player: &mut Player,
        checkables: &mut CheckableState,
        settings: &mut Settings,
    ) {
        if let Ok(metadata) = std::fs::metadata(path) {
            if metadata.len() > subtitle::MAX_TEXT_SUBTITLE_BYTES {
                notify_error("Subtitle file is too large (limit 20 MB)");
                return;
            }
        }
        let encoding = if self.state.encoding == "auto" {
            subtitle::detect_encoding(path, &self.prefs.fallback_encoding)
        } else {
            self.state.encoding.clone()
        };
        let _ = player.set_subtitle_codepage(&encoding);
        let text = path.to_string_lossy().into_owned();
        let language = subtitle::language_from_filename(path);
        let title = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        match player.add_subtitle_file(&text, title.as_deref(), language.as_deref()) {
            Ok(()) => {
                let _ = player.set_subtitle_visibility(true);
                self.tracks = player.subtitle_tracks();
                if let Some(track) = self
                    .tracks
                    .iter()
                    .find(|track| track.path.as_deref() == Some(path))
                {
                    self.state.choice = SavedChoice::Track;
                    self.state.track_key = track.key();
                }
                self.state.encoding = encoding;
                checkables.subtitle_visible = true;
                self.applied_visible = true;
                self.persist(settings);
                self.refresh = true;
            }
            Err(status) => notify_error(status.message()),
        }
    }

    /// Preferences were applied: reload the global prefs and re-resolve the
    /// track when the user had no explicit choice.
    pub(crate) fn reload_prefs(
        &mut self,
        settings: &Settings,
        player: &mut Player,
        checkables: &mut CheckableState,
        playlist: &Playlist,
    ) {
        self.prefs = SubtitlePrefs::load(settings);
        let _ = player.apply_subtitle_prefs(&self.prefs);
        if self.state.choice == SavedChoice::None {
            self.apply_current_selection(player, checkables, playlist);
        }
    }

    /// Keep mpv's visibility and the saved choice in sync with the toggle.
    pub(crate) fn sync_visibility(
        &mut self,
        checkables: &mut CheckableState,
        player: &mut Player,
        settings: &mut Settings,
    ) {
        if checkables.subtitle_visible == self.applied_visible {
            return;
        }
        self.applied_visible = checkables.subtitle_visible;
        let visible = checkables.subtitle_visible;
        let _ = player.set_subtitle_visibility(visible);
        if visible && player.subtitle_id().is_none() {
            let _ = player.cycle_subtitle(true);
        }
        if visible {
            if let Some(sid) = player.subtitle_id() {
                let key = self
                    .tracks
                    .iter()
                    .find(|track| track.id == sid)
                    .map(SubtitleTrack::key)
                    .unwrap_or_else(|| format!("embedded:{sid}"));
                self.state.choice = SavedChoice::Track;
                self.state.track_key = key;
            } else {
                self.state.choice = SavedChoice::None;
                self.state.track_key.clear();
            }
        } else {
            self.state.choice = SavedChoice::Off;
            self.state.track_key.clear();
        }
        self.persist(settings);
        self.refresh = true;
    }

    /// Keep subtitles above the control panel while it is visible. mpv's
    /// margin is in 720p-scaled units: scale = video_height / 720.
    pub(crate) fn update_margin(
        &mut self,
        player: &mut Player,
        panel_height: f32,
        video_height: f32,
    ) {
        let offset = subtitle::margin_offset_for_panel(panel_height, video_height);
        if offset != self.margin_offset {
            self.margin_offset = offset;
            let _ = player.set_subtitle_margin_offset(offset);
        }
    }
}
