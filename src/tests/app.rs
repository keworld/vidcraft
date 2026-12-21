//! Tests for `src/app`.
use super::*;
use std::path::Path;

#[test]
fn fullscreen_cursor_hides_after_three_seconds_and_returns_on_move() {
    let base = Instant::now();
    let mut state = chrome::CursorAutohide::default();
    let pos = egui::pos2(100.0, 100.0);
    // First frame: no change, a repaint is scheduled for the hide.
    let (change, repaint) = state.update(base, Some(pos), true);
    assert_eq!(change, None);
    assert_eq!(repaint, Some(chrome::CursorAutohide::IDLE));
    // Still for 2 s: still visible.
    let (change, _) = state.update(base + Duration::from_secs(2), Some(pos), true);
    assert_eq!(change, None);
    // 3 s without movement: hide.
    let (change, _) = state.update(base + Duration::from_secs(3), Some(pos), true);
    assert_eq!(change, Some(false));
    // Anything later stays hidden until a move.
    let (change, _) = state.update(base + Duration::from_secs(9), Some(pos), true);
    assert_eq!(change, None);
    // A move shows it again and restarts the timer.
    let (change, repaint) = state.update(
        base + Duration::from_secs(10),
        Some(pos + egui::vec2(5.0, 0.0)),
        true,
    );
    assert_eq!(change, Some(true));
    assert_eq!(repaint, Some(chrome::CursorAutohide::IDLE));
    let (change, _) = state.update(
        base + Duration::from_secs(13),
        Some(pos + egui::vec2(5.0, 0.0)),
        true,
    );
    assert_eq!(change, Some(false));
}

#[test]
fn leaving_fullscreen_restores_the_cursor() {
    let base = Instant::now();
    let mut state = chrome::CursorAutohide::default();
    let pos = egui::pos2(10.0, 10.0);
    let _ = state.update(base, Some(pos), true);
    let _ = state.update(base + Duration::from_secs(4), Some(pos), true);
    // Hidden while fullscreen...
    assert!(state.hidden);
    // ...shown again as soon as fullscreen ends.
    let (change, repaint) = state.update(base + Duration::from_secs(5), Some(pos), false);
    assert_eq!(change, Some(true));
    assert_eq!(repaint, None);
    assert!(!state.hidden);
}

#[test]
fn drag_preview_target_only_when_storyboard_disabled_and_dragging() {
    assert_eq!(seek::drag_preview_target(true, true, Some(12.0)), None);
    assert_eq!(seek::drag_preview_target(false, false, Some(12.0)), None);
    assert_eq!(seek::drag_preview_target(false, true, None), None);
    assert_eq!(seek::drag_preview_target(false, true, Some(12.0)), Some(12.0));
}

#[test]
fn parse_geometry_accepts_stored_rects() {
    assert_eq!(
        chrome::parse_geometry("10,20,800,600"),
        Some((egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0)))
    );
    assert_eq!(chrome::parse_geometry(""), None);
    assert_eq!(chrome::parse_geometry("1,2,3"), None);
    assert_eq!(chrome::parse_geometry("1,2,0,4"), None);
    assert_eq!(chrome::parse_geometry("a,b,c,d"), None);
}

#[test]
fn seek_handoff_waits_for_playback_restart_or_the_timeout() {
    let now = Instant::now();
    let handoff = seek::SeekHandoff::new(now, true);
    // mpv is still seeking: keep the overlay even if time-pos moved.
    assert!(!handoff.ready(now, true));
    // Playback restarted: the new frame is on screen.
    assert!(handoff.ready(now + Duration::from_millis(100), false));
    // Or the safety timeout wins and the overlay must still go away.
    assert!(!handoff.ready(now + Duration::from_millis(100), true));
    assert!(handoff.ready(now + seek::SeekHandoff::TIMEOUT, true));
}

#[test]
fn storyboard_is_reused_only_for_the_same_media() {
    let key = crate::file_id::key_for(Path::new("/media/some-video.mkv"));
    // Replay of the same file keeps the decoded storyboard.
    assert!(storyboard::storyboard_reusable(
        Some(&key),
        Some("/media/some-video.mkv")
    ));
    // A different file, no storyboard, or no media never reuses it.
    assert!(!storyboard::storyboard_reusable(Some(&key), Some("/media/other.mkv")));
    assert!(!storyboard::storyboard_reusable(None, Some("/media/some-video.mkv")));
    assert!(!storyboard::storyboard_reusable(Some(&key), None));
}

#[test]
fn the_first_frame_is_released_by_a_frame_or_the_deadline() {
    let start = Instant::now();
    let deadline = start + AUTOPLAY_WAIT;
    assert!(!autoplay_ready(false, start, deadline));
    assert!(autoplay_ready(true, start, deadline));
    assert!(autoplay_ready(false, deadline, deadline));
}

#[test]
fn the_pause_indicator_ignores_transitions_and_the_end() {
    // A deliberate pause is shown.
    assert!(shows_pause_indicator(false, false, true));
    // The held first frame of a media switch is not.
    assert!(!shows_pause_indicator(true, false, true));
    // Playing or ended: not shown.
    assert!(!shows_pause_indicator(false, false, false));
    assert!(!shows_pause_indicator(false, true, true));
}

#[test]
fn the_playlist_width_is_persisted_after_the_drag() {
    let start = Instant::now();
    assert_eq!(playlist::settled_width(start, Some(start), 300.0), None);
    assert_eq!(
        playlist::settled_width(start + Duration::from_millis(600), Some(start), 300.0),
        Some(300.0)
    );
    assert_eq!(playlist::settled_width(start, None, 300.0), None);
}

#[test]
fn a_finished_file_dialog_never_keeps_its_purpose() {
    use egui_file_dialog::DialogState;
    assert!(chrome::file_dialog_finished(&DialogState::Closed));
    // Escape sets Cancelled, not Closed.
    assert!(chrome::file_dialog_finished(&DialogState::Cancelled));
    assert!(!chrome::file_dialog_finished(&DialogState::Open));
    assert!(!chrome::file_dialog_finished(&DialogState::Picked(
        std::path::PathBuf::from("/media/a.mp4")
    )));
}

#[test]
fn resizing_needs_a_width_change_while_pressed() {
    assert!(video::is_resizing(true, Some(900.0), 850.0));
    assert!(!video::is_resizing(false, Some(900.0), 850.0));
    // Sub-pixel jitter is not a resize.
    assert!(!video::is_resizing(true, Some(900.0), 900.2));
    assert!(!video::is_resizing(true, None, 900.0));
}

#[test]
fn reload_target_only_applies_when_idle_and_something_is_playable() {
    assert_eq!(seek::reload_target(false, Some(2), 5), None);
    assert_eq!(seek::reload_target(true, Some(2), 5), Some(2));
    assert_eq!(seek::reload_target(true, None, 5), Some(0));
    assert_eq!(seek::reload_target(true, None, 0), None);
}

#[test]
fn pending_seek_is_painted_only_for_its_entry() {
    assert_eq!(seek::pending_seek_target(Some((2, 42.0)), Some(2)), Some(42.0));
    assert_eq!(seek::pending_seek_target(Some((2, 42.0)), Some(3)), None);
    assert_eq!(seek::pending_seek_target(None, Some(2)), None);
}
