//! Tests for `src/app/video.rs`.
use super::*;
use std::time::{Duration, Instant};

fn tracker(debounce: Duration) -> ResizeTracker {
    ResizeTracker::new(debounce)
}

#[test]
fn playlist_separator_width_change_with_pointer_is_resizing() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(t.update(
        egui::vec2(850.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        true,
        now
    ));
}

#[test]
fn height_change_with_pointer_is_resizing() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(t.update(
        egui::vec2(900.0, 500.0),
        Some(egui::vec2(1000.0, 700.0)),
        true,
        now
    ));
}

#[test]
fn native_window_resize_without_pointer_is_resizing() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(t.update(
        egui::vec2(950.0, 620.0),
        Some(egui::vec2(1050.0, 720.0)),
        false,
        now
    ));
    assert!(t.update(
        egui::vec2(950.0, 620.0),
        Some(egui::vec2(1050.0, 720.0)),
        false,
        now
    ));
    let settled = now + Duration::from_millis(200);
    assert!(!t.update(
        egui::vec2(950.0, 620.0),
        Some(egui::vec2(1050.0, 720.0)),
        false,
        settled
    ));
}

#[test]
fn viewport_change_alone_starts_resizing() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1050.0, 700.0)),
        false,
        now
    ));
}

#[test]
fn resize_continues_after_debounce_while_size_keeps_changing() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(t.update(
        egui::vec2(850.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        true,
        now
    ));
    let later = now + Duration::from_millis(200);
    assert!(t.update(
        egui::vec2(800.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        true,
        later
    ));
    let later2 = later + Duration::from_millis(200);
    assert!(t.update(
        egui::vec2(750.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        true,
        later2
    ));
}

#[test]
fn stops_after_debounce_when_size_stable() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(t.update(
        egui::vec2(850.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        true,
        now
    ));
    let settled = now + Duration::from_millis(200);
    assert!(!t.update(
        egui::vec2(850.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        settled
    ));
}

#[test]
fn subpixel_jitter_is_not_resizing() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(!t.update(
        egui::vec2(900.2, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(!t.update(
        egui::vec2(900.4, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
}

#[test]
fn one_off_layout_change_without_resize_is_not_held() {
    let mut t = tracker(Duration::from_millis(150));
    let now = Instant::now();
    assert!(!t.update(
        egui::vec2(900.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(!t.update(
        egui::vec2(950.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now
    ));
    assert!(!t.update(
        egui::vec2(950.0, 600.0),
        Some(egui::vec2(1000.0, 700.0)),
        false,
        now + Duration::from_millis(200)
    ));
}
