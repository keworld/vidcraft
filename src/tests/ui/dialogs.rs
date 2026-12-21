//! Tests for `src/ui/dialogs`.
use super::*;

#[test]
fn shortcut_categories_and_search_follow_the_action_table() {
    let categories = shortcut_categories();
    assert_eq!(categories.first().copied(), Some("File"));
    for expected in ["Play", "Video", "Subtitle", "Playlist", "Tools", "Help"] {
        assert!(categories.contains(&expected), "missing {expected}");
    }
    // Unique and in table order.
    let mut unique = categories.to_vec();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), categories.len());

    let action = actions::metadata("playback.playPause").unwrap();
    assert!(action_matches(action, "Space", ""));
    assert!(action_matches(action, "Space", "play"));
    assert!(action_matches(action, "Space", "space"));
    assert!(!action_matches(action, "Space", "volume"));
}

#[test]
fn reset_all_removes_only_shortcut_overrides() {
    let mut settings = Settings::with_defaults();
    let before = settings.keys_with_prefix("shortcuts/").len();
    settings.set("shortcuts/playback.playPause", "P");
    settings.set("shortcuts/file.savePlaylist", "Ctrl+S");
    settings.set("playback/seekStep", 5);
    assert_eq!(reset_all_shortcuts(&mut settings), before + 2);
    assert!(settings.get("shortcuts/playback.playPause").is_none());
    assert_eq!(settings.get("playback/seekStep"), Some("5"));
}

#[test]
fn shortcut_overrides_validate_and_check_conflicts() {
    let mut settings = Settings::with_defaults();
    assert!(set_shortcut(&mut settings, "playback.playPause", "P").is_ok());
    assert_eq!(settings.get("shortcuts/playback.playPause"), Some("P"));
    // Ctrl+O is already taken by File > Open File.
    assert!(set_shortcut(&mut settings, "playback.playPause", "Ctrl+O").is_err());
    // Invalid specs are rejected.
    assert!(set_shortcut(&mut settings, "playback.playPause", "Ctrl+").is_err());
    // An empty spec removes the override.
    assert!(set_shortcut(&mut settings, "playback.playPause", "").is_ok());
    assert!(settings.get("shortcuts/playback.playPause").is_none());
}

#[test]
fn preferences_draft_reads_settings() {
    let mut settings = Settings::with_defaults();
    settings.set("playback/defaultSpeed", 1.5);
    settings.set("playback/seekStep", 5);
    settings.set("storyboard/threads", 4);
    settings.set("multiInstance", false);
    settings.set("fileDialog/showPreviews", false);
    let draft = PreferencesDraft::from_settings(&settings);
    assert_eq!(draft.default_speed, "1.50");
    assert_eq!(draft.seek_step, 5);
    assert_eq!(draft.storyboard_threads, 4);
    assert!(!draft.multi_instance);
    assert!(!draft.show_previews);
    assert!(draft.auto_scan);
    assert!(!draft.scan_recursive);
}

#[test]
fn reopening_a_dialog_renews_its_window_id() {
    // egui keeps a dragged position per window id: a reopen must use a
    // fresh id so the dialog starts centered again.
    let mut state = DialogsState::default();
    open_url(&mut state);
    let first = state.open_url_window;
    state.open_url_open = false;
    open_url(&mut state);
    assert_ne!(first, state.open_url_window);
    // Every dialog has its own generation (opening one never moves another).
    let shortcuts_before = state.shortcuts_window;
    open_shortcuts(&mut state);
    open_url(&mut state);
    assert_eq!(state.shortcuts_window, shortcuts_before + 1);
}

#[test]
fn dialogs_open_centered_and_stay_movable() {
    let ctx = egui::Context::default();
    let mut rect = egui::Rect::NOTHING;
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(800.0, 600.0),
            )),
            ..Default::default()
        },
        |ui| {
            if let Some(response) = centered(egui::Window::new("Preferences"), ui.ctx())
                .movable(true)
                .show(ui.ctx(), |ui| {
                    ui.label("content");
                })
            {
                rect = response.response.rect;
            }
        },
    );
    output.drop_without_applying_deltas();
    let center = ctx.content_rect().center();
    assert!(
        (rect.center() - center).length() < 1.0,
        "dialog at {:?}, expected centered on {center:?}",
        rect.center()
    );
}
