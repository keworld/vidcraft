//! Tests for `src/app/seek.rs`.
use super::*;

#[test]
fn drag_preview_target_only_when_storyboard_disabled_and_dragging() {
    assert_eq!(drag_preview_target(true, true, Some(12.0)), None);
    assert_eq!(drag_preview_target(false, false, Some(12.0)), None);
    assert_eq!(drag_preview_target(false, true, None), None);
    assert_eq!(drag_preview_target(false, true, Some(12.0)), Some(12.0));
}

#[test]
fn seek_handoff_waits_for_playback_restart_or_the_timeout() {
    let now = Instant::now();
    let handoff = SeekHandoff::new(now, true);
    // mpv is still seeking: keep the overlay even if time-pos moved.
    assert!(!handoff.ready(now, true));
    // Playback restarted: the new frame is on screen.
    assert!(handoff.ready(now + Duration::from_millis(100), false));
    // Or the safety timeout wins and the overlay must still go away.
    assert!(!handoff.ready(now + Duration::from_millis(100), true));
    assert!(handoff.ready(now + SeekHandoff::TIMEOUT, true));
}

#[test]
fn reload_target_only_applies_when_idle_and_something_is_playable() {
    assert_eq!(reload_target(false, Some(2), 5), None);
    assert_eq!(reload_target(true, Some(2), 5), Some(2));
    assert_eq!(reload_target(true, None, 5), Some(0));
    assert_eq!(reload_target(true, None, 0), None);
}

#[test]
fn pending_seek_is_painted_only_for_its_entry() {
    assert_eq!(pending_seek_target(Some((2, 42.0)), Some(2)), Some(42.0));
    assert_eq!(pending_seek_target(Some((2, 42.0)), Some(3)), None);
    assert_eq!(pending_seek_target(None, Some(2)), None);
}

#[test]
fn chapter_marks_rebuild_only_when_the_revision_changes() {
    let chapters = vec![
        crate::player::Chapter {
            time: 0.0,
            title: "Intro".to_string(),
        },
        crate::player::Chapter {
            time: 60.0,
            title: "Verse".to_string(),
        },
    ];
    let mut cached = 7;
    // Same revision: nothing to rebuild.
    assert_eq!(chapter_marks_if_stale(&mut cached, 7, &chapters), None);
    // A new revision (chapters arrived after FILE_LOADED): rebuild once.
    let marks = chapter_marks_if_stale(&mut cached, 8, &chapters).expect("rebuild");
    assert_eq!(cached, 8);
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[1].time, 60.0);
    assert_eq!(marks[1].title, "Verse");
    // And not again.
    assert_eq!(chapter_marks_if_stale(&mut cached, 8, &chapters), None);
}
