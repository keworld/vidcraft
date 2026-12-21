//! Tests for `src/actions`.
use super::*;

#[test]
fn ids_are_unique_and_metadata_exhaustive() {
    let mut ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
    let total = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), total);
    for action in ACTIONS {
        assert!(metadata(action.id).is_some());
        assert!(!action.label.is_empty());
    }
}

#[test]
fn menus_built_from_metadata() {
    assert!(menu_actions("File").iter().any(|a| a.id == "file.openFile"));
    assert!(menu_actions("Play/Seek")
        .iter()
        .any(|a| a.id == "playback.seekMinus10"));
    assert!(menu_actions("Video/Zoom")
        .iter()
        .any(|a| a.id == "video.zoomIn"));
    assert!(menu_actions("Nonexistent").is_empty());
    // Ordered by (group, order).
    let file = menu_actions("File");
    assert_eq!(file[0].id, "file.openFile");
}

#[test]
fn toolbars_built_from_metadata() {
    assert!(toolbar_actions("Playback")
        .iter()
        .any(|a| a.id == "playback.playPause"));
    assert!(toolbar_actions("File")
        .iter()
        .any(|a| a.id == "file.openFile"));
}

#[test]
fn checkable_state_and_dispatch() {
    let mut state = CheckableState::new();
    assert_eq!(state.get("video.fullscreen"), Some(false));
    dispatch("video.fullscreen", &mut state, true);
    assert_eq!(state.get("video.fullscreen"), Some(true));
    dispatch("video.panscan", &mut state, true);
    assert_eq!(state.get("video.panscan"), Some(true));
    dispatch("playback.shuffle", &mut state, true);
    assert_eq!(state.get("playback.shuffle"), Some(true));
    assert!(state.get("playback.playPause").is_none());
}

#[test]
fn commands_queue_only_non_checkable_actions() {
    let mut state = CheckableState::new();
    dispatch("playback.playPause", &mut state, true);
    dispatch("video.fullscreen", &mut state, true);
    assert_eq!(state.take_commands(), ["playback.playPause"]);
    assert!(state.take_commands().is_empty());
    assert!(state.fullscreen);
}

#[test]
fn repeat_group_is_exclusive() {
    let mut state = CheckableState::new();
    dispatch("playback.repeatAll", &mut state, true);
    assert_eq!(state.repeat, RepeatMode::All);
    assert_eq!(state.get("playback.repeatOff"), Some(false));
    dispatch("playback.repeatOne", &mut state, true);
    assert_eq!(state.repeat, RepeatMode::One);
    assert_eq!(state.get("playback.repeatAll"), Some(false));
}
