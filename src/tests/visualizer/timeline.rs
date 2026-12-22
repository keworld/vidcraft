//! Tests for `src/visualizer/timeline.rs`.
use super::*;

fn frame(time: f64, value: f32) -> TimelineFrame {
    TimelineFrame {
        time,
        bands: vec![value],
        waveform: vec![],
    }
}

#[test]
fn ignores_out_of_order_and_non_finite_frames() {
    let mut timeline = Timeline::new();
    timeline.push(frame(1.0, 0.1));
    timeline.push(frame(0.5, 0.2)); // older than the last one
    timeline.push(frame(1.0, 0.3)); // duplicate time
    timeline.push(frame(f64::NAN, 0.4));
    assert_eq!(timeline.frames.len(), 1);
    assert_eq!(timeline.horizon(), Some(1.0));
}

#[test]
fn frame_at_picks_the_newest_frame_not_after_the_time() {
    let mut timeline = Timeline::new();
    for (index, time) in [10.0, 10.1, 10.2, 10.3].iter().enumerate() {
        timeline.push(frame(*time, index as f32));
    }
    assert_eq!(timeline.frame_at(10.0).map(|f| f.bands[0]), Some(0.0));
    assert_eq!(timeline.frame_at(10.25).map(|f| f.bands[0]), Some(2.0));
    assert_eq!(timeline.frame_at(11.0).map(|f| f.bands[0]), Some(3.0));
    // Before any frame: nothing to show yet.
    assert!(timeline.frame_at(9.9).is_none());
}

#[test]
fn drop_before_keeps_the_window_behind_the_clock() {
    let mut timeline = Timeline::new();
    for step in 0..10 {
        timeline.push(frame(step as f64 * 0.1, 0.0));
    }
    timeline.drop_before(0.5);
    // 0.5 - BEHIND_S = 0.0: only strictly older frames go.
    assert_eq!(timeline.frames.len(), 10);
    timeline.drop_before(0.7);
    // 0.7 - BEHIND_S = 0.2: frames at 0.0 and 0.1 are dropped.
    assert_eq!(timeline.frames.len(), 8);
}

#[test]
fn drop_before_never_empties_the_buffer() {
    // A decoder far behind the clock keeps its newest frame on screen
    // instead of leaving the visualizer blank.
    let mut timeline = Timeline::new();
    timeline.push(frame(1.0, 0.5));
    timeline.drop_before(100.0);
    assert_eq!(timeline.frames.len(), 1);
    assert_eq!(timeline.frame_at(100.0).map(|f| f.bands[0]), Some(0.5));
    timeline.push(frame(2.0, 0.6));
    timeline.drop_before(100.0);
    assert_eq!(timeline.frames.len(), 1);
    assert_eq!(timeline.horizon(), Some(2.0));
}

#[test]
fn needs_data_tracks_the_read_ahead() {
    let mut timeline = Timeline::new();
    assert!(timeline.needs_data(0.0));
    timeline.push(frame(5.0, 0.0));
    assert!(timeline.needs_data(3.5)); // horizon 5 < 3.5 + 2
    assert!(!timeline.needs_data(3.0)); // horizon 5 >= 3 + 2
}

#[test]
fn drifted_flags_a_timeline_far_behind() {
    let mut timeline = Timeline::new();
    assert!(!timeline.drifted(0.0));
    timeline.push(frame(10.0, 0.0));
    assert!(!timeline.drifted(MAX_DRIFT_S + 10.0 - 0.5));
    assert!(timeline.drifted(MAX_DRIFT_S + 10.0 + 0.5));
}

#[test]
fn capacity_drops_the_oldest_frames() {
    let mut timeline = Timeline::new();
    for step in 0..(CAPACITY + 20) {
        timeline.push(frame(step as f64 * 0.016, 0.0));
    }
    assert_eq!(timeline.frames.len(), CAPACITY);
    assert!(timeline.frame_at(0.0).is_none());
}

#[test]
fn clear_empties_the_buffer() {
    let mut timeline = Timeline::new();
    timeline.push(frame(1.0, 0.0));
    timeline.clear();
    assert!(timeline.frames.is_empty());
    assert_eq!(timeline.horizon(), None);
}
