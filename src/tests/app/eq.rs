use crate::app::eq::{persist_state, state_from_settings, EqController};
use crate::player::Player;
use crate::playlist::Playlist;
use crate::settings::{keys, Settings};

#[test]
fn settings_roundtrip_defaults_and_presets() {
    let settings = Settings::with_defaults();
    let state = state_from_settings(&settings);
    assert_eq!(state.bands.len(), 10);
    assert!(!state.enabled);
    assert!(state.auto_preamp);
    assert_eq!(state.preamp_db, 0.0);
    assert!(state.bands.iter().all(|b| b.gain_db == 0.0));

    let mut settings = settings;
    settings.set(keys::EQ_ENABLED, true);
    settings.set(keys::EQ_AUTO_PREAMP, false);
    settings.set(keys::EQ_PREAMP_DB, -3.5);
    settings.set(keys::EQ_BANDS, 15);
    settings.set(keys::EQ_PRESET, "Rock");
    let state = state_from_settings(&settings);
    assert_eq!(state.bands.len(), 15);
    assert!(state.enabled);
    assert!(!state.auto_preamp);
    assert_eq!(state.preamp_db, -3.5);
    assert!(state.bands[0].gain_db > 2.0);

    let mut saved = Settings::default();
    persist_state(&state, &mut saved);
    assert!(saved.bool_setting(keys::EQ_ENABLED));
    assert_eq!(saved.int_setting(keys::EQ_BANDS), 15);
}

#[test]
fn controller_mutations_and_unavailable_reasons() {
    let mut settings = Settings::with_defaults();
    let player = Player::new();
    let mut playlist = Playlist::new();
    let mut ctrl = EqController::new(&settings, &player);
    assert_eq!(ctrl.state().bands.len(), 10);
    assert!(ctrl.unavailable_reason(&playlist, &player).is_some());

    ctrl.set_enabled(true, &mut settings);
    ctrl.set_band_count(5, &mut settings);
    assert_eq!(ctrl.state().bands.len(), 5);
    assert!(settings.bool_setting(keys::EQ_ENABLED));

    ctrl.preview_band(0, 4.0, &mut settings);
    assert_eq!(ctrl.state().bands[0].gain_db, 4.0);
    assert_eq!(settings.str_setting(keys::EQ_PRESET), "Custom");
    ctrl.commit_band(0, 5.0, &mut settings);
    assert_eq!(ctrl.state().bands[0].gain_db, 5.0);
    ctrl.reset_band(0, &mut settings);
    assert_eq!(ctrl.state().bands[0].gain_db, 0.0);

    assert!(ctrl.apply_preset("Jazz", &mut settings));
    assert_eq!(settings.str_setting(keys::EQ_PRESET), "Jazz");
    assert!(!ctrl.apply_preset("Không có", &mut settings));
    ctrl.reset(&mut settings);
    assert!(ctrl.state().bands.iter().all(|b| b.gain_db == 0.0));

    // URL/stream and passthrough disable the panel with a reason.
    playlist.append_item("https://example.com/live.m3u8", "stream", None);
    playlist.set_current_index(Some(0));
    assert_eq!(
        ctrl.unavailable_reason(&playlist, &player),
        Some("EQ không áp dụng cho URL/stream")
    );
    ctrl.passthrough = true;
    assert!(ctrl
        .unavailable_reason(&playlist, &player)
        .unwrap()
        .contains("Passthrough"));
    ctrl.shutdown();
}
