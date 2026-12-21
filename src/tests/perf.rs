//! Tests for `src/perf`.
use super::*;

#[test]
fn percentiles_interpolate() {
    let values = [1.0, 2.0, 3.0, 4.0];
    assert_eq!(percentile(&values, 0.0), 1.0);
    assert_eq!(percentile(&values, 0.5), 2.5);
    assert_eq!(percentile(&values, 1.0), 4.0);
    assert!((percentile(&values, 0.95) - 3.85).abs() < 1e-9);
    assert_eq!(percentile(&[], 0.5), 0.0);
}

#[test]
fn summarize_sorts_and_handles_empty() {
    assert_eq!(summarize(&mut []), None);
    let mut values = [4.0, 1.0, 3.0, 2.0];
    let summary = summarize(&mut values).unwrap();
    assert_eq!(values, [1.0, 2.0, 3.0, 4.0]);
    assert_eq!(summary.p50, 2.5);
    assert_eq!(summary.max, 4.0);
}

#[test]
fn disabled_recorder_is_none() {
    assert!(PerfRecorder::with_enabled(false).is_none());
}

#[test]
fn video_timer_reads_and_clears() {
    let timer = VideoTimer::default();
    timer.store(Duration::from_millis(7));
    assert_eq!(timer.take(), Duration::from_millis(7));
    assert_eq!(timer.take(), Duration::ZERO);
}
