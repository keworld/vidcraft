//! Tests for `src/ui_state`.
use super::*;

#[test]
fn defaults_load_when_keys_are_missing() {
    let state = UiState::load(&Settings::empty());
    assert!(state.bool(TOOLBARS_VISIBLE));
    assert!(!state.bool(MINIMAL_MODE));
    assert_eq!(state.int(VOLUME), 100);
    assert_eq!(state.text(CONTROL_PANEL_PLACEMENT), "auto");
    assert_eq!(state.point(PANEL_POSITION), (-1, -1));
    assert_eq!(state.double(SPEED), 1.0);
}

#[test]
fn stored_values_win_and_invalid_ones_fall_back() {
    let mut settings = Settings::empty();
    settings.set("ui/playlistVisible", "false");
    settings.set("volume", "40");
    settings.set("controls/overlayPos", "12,34");
    settings.set("ui/minimalMode", "not-a-bool");
    let state = UiState::load(&settings);
    assert!(!state.bool(PLAYLIST_VISIBLE));
    assert_eq!(state.int(VOLUME), 40);
    assert_eq!(state.point(PANEL_POSITION), (12, 34));
    assert!(!state.bool(MINIMAL_MODE));
}

#[test]
fn set_converts_to_the_item_type() {
    let mut state = UiState::load(&Settings::empty());
    assert!(state.set(VOLUME, UiValue::Double(42.7)));
    assert_eq!(state.int(VOLUME), 42);
    assert!(!state.set(VOLUME, UiValue::Int(42)));
    assert!(!state.set("unknown.id", UiValue::Bool(true)));
}

#[test]
fn save_writes_only_changed_keys() {
    let mut settings = Settings::with_defaults();
    let mut state = UiState::load(&settings);
    // The first save writes the registry keys the store does not have yet.
    let _ = state.save(&mut settings);
    assert!(!state.save(&mut settings));
    state.set(PLAYLIST_VISIBLE, UiValue::Bool(false));
    assert!(state.save(&mut settings));
    assert_eq!(settings.get_bool("ui/playlistVisible"), Some(false));
}

#[test]
fn reset_ui_only_touches_registry_values() {
    let mut settings = Settings::with_defaults();
    settings.set("ui/playlistVisible", "false");
    settings.set("shortcuts/playback.playPause", "P");
    settings.set("volume", "10");
    let mut state = UiState::load(&settings);
    assert!(state.reset_ui());
    assert!(state.bool(PLAYLIST_VISIBLE));
    assert_eq!(state.int(VOLUME), 100);
    state.save(&mut settings);
    assert_eq!(settings.get_bool("ui/playlistVisible"), Some(true));
    assert_eq!(settings.get_int("volume"), Some(100));
    // Non-registry settings survive --reset-ui.
    assert_eq!(settings.get("shortcuts/playback.playPause"), Some("P"));
}

#[test]
fn chrome_is_hidden_in_minimal_mode_and_fullscreen() {
    let mut state = UiState::load(&Settings::empty());
    assert!(state.effective_visible(TOOLBARS_VISIBLE));
    state.set(MINIMAL_MODE, UiValue::Bool(true));
    assert!(!state.effective_visible(TOOLBARS_VISIBLE));
    state.set(MINIMAL_MODE, UiValue::Bool(false));
    state.set(FULLSCREEN, UiValue::Bool(true));
    assert!(!state.effective_visible(PLAYLIST_VISIBLE));
    assert!(!state.effective_visible(MENU_BAR_VISIBLE));
}

#[test]
fn toolbar_preferences_default_to_visible() {
    let mut settings = Settings::empty();
    let state = UiState::load(&settings);
    assert!(toolbar_preference(&settings, "Playback"));
    assert!(effective_toolbar_visible(&state, &settings, "Playback"));
    set_toolbar_preference(&mut settings, "Playback", false);
    assert!(!effective_toolbar_visible(&state, &settings, "Playback"));
}

impl UiState {
    fn point(&self, id: &str) -> (i32, i32) {
        self.values.get(id).map_or((-1, -1), UiValue::as_point)
    }
}

/// Effective toolbar visibility: master switch && per-toolbar preference &&
/// not minimal && not fullscreen.
fn effective_toolbar_visible(state: &UiState, settings: &Settings, toolbar_id: &str) -> bool {
    state.effective_visible(TOOLBARS_VISIBLE) && toolbar_preference(settings, toolbar_id)
}
