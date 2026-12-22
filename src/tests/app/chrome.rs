//! Tests for `src/app/chrome.rs`.
use super::*;

#[test]
fn fullscreen_cursor_hides_after_three_seconds_and_returns_on_move() {
    let base = Instant::now();
    let mut state = CursorAutohide::default();
    let pos = egui::pos2(100.0, 100.0);
    // First frame: no change, a repaint is scheduled for the hide.
    let (change, repaint) = state.update(base, Some(pos), true);
    assert_eq!(change, None);
    assert_eq!(repaint, Some(CursorAutohide::IDLE));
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
    assert_eq!(repaint, Some(CursorAutohide::IDLE));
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
    let mut state = CursorAutohide::default();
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
fn parse_geometry_accepts_stored_rects() {
    assert_eq!(
        parse_geometry("10,20,800,600"),
        Some((egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0)))
    );
    assert_eq!(parse_geometry(""), None);
    assert_eq!(parse_geometry("1,2,3"), None);
    assert_eq!(parse_geometry("1,2,0,4"), None);
    assert_eq!(parse_geometry("a,b,c,d"), None);
}

#[test]
fn a_finished_file_dialog_never_keeps_its_purpose() {
    use egui_file_dialog::DialogState;
    assert!(file_dialog_finished(&DialogState::Closed));
    // Escape sets Cancelled, not Closed.
    assert!(file_dialog_finished(&DialogState::Cancelled));
    assert!(!file_dialog_finished(&DialogState::Open));
    assert!(!file_dialog_finished(&DialogState::Picked(
        std::path::PathBuf::from("/media/a.mp4")
    )));
}
