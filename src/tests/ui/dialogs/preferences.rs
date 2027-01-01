//! Tests for `src/ui/dialogs/preferences`.
use super::*;

#[test]
fn preferences_draft_reads_settings() {
    let mut settings = Settings::with_defaults();
    settings.set("playback/defaultSpeed", 1.5);
    settings.set("playback/seekStep", 5);
    settings.set("storyboard/threads", 4);
    settings.set("multiInstance", false);
    settings.set("fileDialog/showPreviews", false);
    settings.set("visualizer/style", "radial");
    settings.set("visualizer/bands", 32);
    settings.set("visualizer/effects", false);
    settings.set("playlist/smoothScroll", false);
    let draft = PreferencesDraft::from_settings(&settings);
    assert_eq!(draft.default_speed, "1.50");
    assert_eq!(draft.seek_step, 5);
    assert_eq!(draft.storyboard_threads, 4);
    assert!(!draft.multi_instance);
    assert!(!draft.show_previews);
    assert!(draft.auto_scan);
    assert!(!draft.scan_recursive);
    assert_eq!(draft.visualizer_style, "radial");
    assert_eq!(draft.visualizer_bands, 32);
    assert!(!draft.visualizer_effects);
    assert!(!draft.playlist_smooth_scroll);
    assert!(draft.auto_check_update);
    settings.set(keys::UPDATE_AUTO_CHECK, false);
    assert!(!PreferencesDraft::from_settings(&settings).auto_check_update);
}
