//! Tests for `src/ui/dialogs/shortcuts`.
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
