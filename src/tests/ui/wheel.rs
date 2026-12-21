//! Tests for `src/ui/wheel`.
use super::*;

#[test]
fn line_events_are_notches() {
    assert_eq!(
        event_notches(egui::MouseWheelUnit::Line, egui::vec2(0.0, 1.0)),
        1.0
    );
    assert_eq!(
        event_notches(egui::MouseWheelUnit::Line, egui::vec2(0.0, -2.0)),
        -2.0
    );
}

#[test]
fn point_events_accumulate_to_notches() {
    // Trackpads send many small point deltas that add up to one notch.
    let small = event_notches(egui::MouseWheelUnit::Point, egui::vec2(0.0, 10.0));
    assert_eq!(small, 0.2);
    assert_eq!(small * 5.0, 1.0);
}
