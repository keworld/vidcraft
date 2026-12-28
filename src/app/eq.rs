//! App-side equalizer controller: reads media facts from the player, owns the
//! EQ worker and exposes narrow mutation methods for the egui panel.

// Phased rollout: panel/actions land in Phase 3.
#![allow(dead_code)]

use std::time::{Duration, Instant};

use crate::eq::model::{
    clamp_preamp, EqState, DEFAULT_BANDS, MAX_BANDS, MIN_BANDS,
};
use crate::eq::worker::{EqEvent, EqMsg, Worker};
use crate::player::Player;
use crate::playlist::Playlist;
use crate::settings::{keys, Settings};

/// How often worker syncs sample rate / passthrough from mpv.
pub const SYNC_INTERVAL: Duration = Duration::from_millis(250);

/// EQ must not touch URL/stream playback (spec §5.1 / NOTES N174).
fn is_network_media(path: &str) -> bool {
    match path.split_once("://") {
        Some((scheme, _)) => !scheme.eq_ignore_ascii_case("file"),
        None => false,
    }
}

/// Reconstruct the EQ state from the flat settings store.
pub fn state_from_settings(settings: &Settings) -> EqState {
    let count = settings
        .int_setting(keys::EQ_BANDS)
        .clamp(MIN_BANDS as i64, MAX_BANDS as i64) as usize;
    let count = if count == 0 { DEFAULT_BANDS } else { count };
    let mut state = EqState::flat(count);
    state.enabled = settings.bool_setting(keys::EQ_ENABLED);
    state.auto_preamp = settings.bool_setting(keys::EQ_AUTO_PREAMP);
    state.preamp_db = clamp_preamp(settings.f64_setting(keys::EQ_PREAMP_DB) as f32);
    let preset = settings.str_setting(keys::EQ_PRESET);
    if preset != "Flat" && !preset.is_empty() && preset != "Custom" {
        state.apply_preset(preset);
    }
    state
}

/// Persist the EQ fields in the flat settings store.
pub fn persist_state(state: &EqState, settings: &mut Settings) {
    settings.set(keys::EQ_ENABLED, state.enabled);
    settings.set(keys::EQ_AUTO_PREAMP, state.auto_preamp);
    settings.set(keys::EQ_PREAMP_DB, state.preamp_db);
    settings.set(keys::EQ_BANDS, state.bands.len());
}

/// App-side owner of the EQ worker. Declared before `Player` in
/// `VidCraftApp` so its Drop joins the worker before mpv is destroyed.
pub(crate) struct EqController {
    state: EqState,
    worker: Option<Worker>,
    generation: u64,
    was_seeking: bool,
    last_sync: Option<Instant>,
    error: Option<String>,
    passthrough: bool,
    settings_enabled: bool,
    settings_auto_preamp: bool,
    settings_bands: usize,
    state_dirty_at: Option<Instant>,
    preset_name: String,
}

impl EqController {
    pub(crate) fn new(settings: &Settings, player: &Player) -> Self {
        let mut state = state_from_settings(settings);
        // Full session state (including per-band gains) lives in eq-state.json.
        if !cfg!(test) {
            let file = crate::eq::store::load_state();
            if file.format == crate::eq::store::FORMAT && crate::eq::store::state_path().exists() {
                let mut candidate = state.clone();
                candidate.replace_from_bands(file.bands.clone());
                candidate.auto_preamp = file.auto_preamp;
                candidate.preamp_db = clamp_preamp(file.preamp_db);
                if let Some(enabled) = file.enabled {
                    candidate.enabled = enabled;
                }
                if candidate.validate().is_ok() {
                    state = candidate;
                }
            }
        }
        let preset_name = settings.str_setting(keys::EQ_PRESET);
        let preset_name = if preset_name.is_empty() {
            "Flat".to_string()
        } else {
            preset_name.to_string()
        };
        let worker = (!player.raw_handle().is_null()).then(|| Worker::spawn(player.raw_handle()));
        if let Some(worker) = &worker {
            worker.send(EqMsg::Commit(state.clone()));
            worker.send(EqMsg::Sync);
        }
        Self {
            settings_enabled: state.enabled,
            settings_auto_preamp: state.auto_preamp,
            settings_bands: state.bands.len(),
            state,
            worker,
            generation: player.file_generation(),
            was_seeking: player.is_seeking(),
            last_sync: None,
            error: None,
            passthrough: false,
            state_dirty_at: None,
            preset_name,
        }
    }

    /// One update per frame: drain worker events, sync mpv facts and re-apply
    /// the filter when the playback graph is rebuilt.
    pub(crate) fn update(
        &mut self,
        ctx: &egui::Context,
        player: &Player,
        playlist: &Playlist,
        settings: &mut Settings,
        now: Instant,
    ) {
        if let Some(worker) = &mut self.worker {
            for event in worker.drain_events() {
                match event {
                    EqEvent::Applied => self.error = None,
                    EqEvent::Error(message) => {
                        self.error = Some(message);
                        ctx.request_repaint();
                    }
                    EqEvent::Passthrough(active) => {
                        self.passthrough = active;
                        ctx.request_repaint();
                    }
                }
            }
        }
        // Preferences dialog or another writer changed the EQ settings.
        let from_settings = state_from_settings(settings);
        if from_settings.enabled != self.settings_enabled
            || from_settings.auto_preamp != self.settings_auto_preamp
            || from_settings.bands.len() != self.settings_bands
        {
            self.state = from_settings;
            self.settings_enabled = self.state.enabled;
            self.settings_auto_preamp = self.state.auto_preamp;
            self.settings_bands = self.state.bands.len();
            self.commit();
        }

        let generation = player.file_generation();
        let seeking = player.is_seeking();
        let media_changed = generation != self.generation;
        let seek_done = self.was_seeking && !seeking;
        self.generation = generation;
        self.was_seeking = seeking;

        let due = self
            .last_sync
            .is_none_or(|at| now.saturating_duration_since(at) >= SYNC_INTERVAL);
        if media_changed || seek_done || due {
            self.last_sync = Some(now);
            if media_changed {
                // File load rebuilds mpv's filter graph: re-commit the full
                // configuration so values survive. Do NOT re-commit on seek:
                // mpv keeps the filter graph across seeks, and re-adding the
                // EQ filter resets audio playback position (causes mp3 seeks
                // to jump audio back to start).
                self.commit();
            }
            if self.eq_applies(playlist, player) {
                self.send(EqMsg::Sync);
            }
        }
        if let Some(at) = self.state_dirty_at {
            if now.saturating_duration_since(at) >= Duration::from_millis(500) {
                self.flush_state();
            }
        }
    }

    fn is_network_item(playlist: &Playlist) -> bool {
        playlist.current_item().is_some_and(|item| {
            is_network_media(&item.path) || is_network_media(&item.audio_url)
        })
    }

    fn eq_applies(&self, playlist: &Playlist, player: &Player) -> bool {
        !(self.passthrough || Self::is_network_item(playlist) || player.idle_active())
    }

    fn send(&self, msg: EqMsg) {
        if let Some(worker) = &self.worker {
            worker.send(msg);
        }
    }

    pub(crate) fn state(&self) -> &EqState {
        &self.state
    }

    pub(crate) fn preset_name(&self) -> &str {
        &self.preset_name
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn passthrough(&self) -> bool {
        self.passthrough
    }

    /// Whether EQ can currently affect audio (false = panel disabled + reason).
    pub(crate) fn available(&self, playlist: &Playlist, player: &Player) -> bool {
        self.eq_applies(playlist, player)
    }

    /// Reason shown when the panel is disabled.
    pub(crate) fn unavailable_reason(&self, playlist: &Playlist, player: &Player) -> Option<&'static str> {
        if self.passthrough {
            return Some("Passthrough (audio-spdif) đang bật — EQ bị vô hiệu");
        }
        if Self::is_network_item(playlist) {
            return Some("EQ không áp dụng cho URL/stream");
        }
        if player.idle_active() {
            return Some("Không có media đang phát");
        }
        None
    }

    pub(crate) fn commit(&mut self) {
        self.send(EqMsg::Commit(self.state.clone()));
        self.mark_state_dirty();
    }

    fn mark_state_dirty(&mut self) {
        self.state_dirty_at = Some(Instant::now());
    }

    fn flush_state(&mut self) {
        if !cfg!(test) {
            let file = crate::eq::store::EqFile::from_state("Session", &self.state);
            let _ = crate::eq::store::save_state(&file);
        }
        self.state_dirty_at = None;
    }

    /// Slider drag: preview live, update the source curve and mark Custom.
    pub(crate) fn preview_band(&mut self, index: usize, gain_db: f32, settings: &mut Settings) {
        if let Some(gain) = self.state.set_band_gain(index, gain_db) {
            self.preset_name = "Custom".to_string();
            settings.set(keys::EQ_PRESET, "Custom");
            persist_state(&self.state, settings);
            self.mark_state_dirty();
            self.send(EqMsg::Preview { band: index, gain_db: gain });
        }
    }

    /// Slider release / keyboard change: full commit.
    pub(crate) fn commit_band(&mut self, index: usize, gain_db: f32, settings: &mut Settings) {
        if self.state.set_band_gain(index, gain_db).is_some() {
            self.preset_name = "Custom".to_string();
            settings.set(keys::EQ_PRESET, "Custom");
            persist_state(&self.state, settings);
            self.commit();
        }
    }

    pub(crate) fn reset_band(&mut self, index: usize, settings: &mut Settings) {
        self.commit_band(index, 0.0, settings);
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool, settings: &mut Settings) {
        self.state.enabled = enabled;
        self.settings_enabled = enabled;
        settings.set(keys::EQ_ENABLED, enabled);
        persist_state(&self.state, settings);
        self.commit();
    }

    pub(crate) fn set_band_count(&mut self, count: usize, settings: &mut Settings) {
        self.state.set_band_count(count);
        self.settings_bands = self.state.bands.len();
        persist_state(&self.state, settings);
        self.commit();
    }

    pub(crate) fn set_auto_preamp(&mut self, auto: bool, settings: &mut Settings) {
        self.state.auto_preamp = auto;
        self.settings_auto_preamp = auto;
        persist_state(&self.state, settings);
        self.commit();
    }

    pub(crate) fn set_preamp_db(&mut self, db: f32, settings: &mut Settings) {
        self.state.preamp_db = clamp_preamp(db);
        persist_state(&self.state, settings);
        self.commit();
    }

    pub(crate) fn apply_preset(&mut self, name: &str, settings: &mut Settings) -> bool {
        if !self.state.apply_preset(name) {
            return false;
        }
        self.preset_name = name.to_string();
        settings.set(keys::EQ_PRESET, name);
        persist_state(&self.state, settings);
        self.commit();
        true
    }

    pub(crate) fn reset(&mut self, settings: &mut Settings) {
        self.state.apply_preset("Flat");
        self.preset_name = "Flat".to_string();
        settings.set(keys::EQ_PRESET, "Flat");
        persist_state(&self.state, settings);
        self.commit();
    }

    /// Apply a loaded EQ file (state or user preset).
    pub(crate) fn apply_loaded(
        &mut self,
        enabled: Option<bool>,
        auto_preamp: bool,
        preamp_db: f32,
        bands: Vec<crate::eq::model::Band>,
        name: Option<&str>,
        settings: &mut Settings,
    ) -> Result<(), String> {
        let mut candidate = self.state.clone();
        candidate.replace_from_bands(bands);
        candidate.auto_preamp = auto_preamp;
        candidate.preamp_db = clamp_preamp(preamp_db);
        if let Some(enabled) = enabled {
            candidate.enabled = enabled;
        }
        candidate.validate()?;
        self.state = candidate;
        self.settings_enabled = self.state.enabled;
        self.settings_auto_preamp = self.state.auto_preamp;
        self.settings_bands = self.state.bands.len();
        if let Some(name) = name {
            self.preset_name = name.to_string();
            settings.set(keys::EQ_PRESET, name);
        }
        persist_state(&self.state, settings);
        self.commit();
        Ok(())
    }

    pub(crate) fn shutdown(&mut self) {
        self.flush_state();
        self.send(EqMsg::Shutdown);
        if let Some(worker) = &mut self.worker {
            worker.shutdown();
        }
        self.worker = None;
    }
}

#[cfg(test)]
#[path = "../tests/app/eq.rs"]
mod tests;
