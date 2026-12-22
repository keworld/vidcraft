//! Tests for `src/visualizer/clock.rs`.
use super::*;
use std::time::Duration;

#[test]
fn nothing_before_the_first_sample() {
    let clock = PlaybackClock::default();
    assert_eq!(clock.time(Instant::now()), None);
}

#[test]
fn extrapolates_between_samples_at_playback_speed() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    clock.set_rate(2.0, false, now);
    clock.sample(10.0, now);
    let predicted = clock.time(now + Duration::from_millis(50)).unwrap();
    assert!((predicted - 10.1).abs() < 1e-9);
}

#[test]
fn extrapolation_is_capped() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    clock.set_rate(1.0, false, now);
    clock.sample(10.0, now);
    let far = clock.time(now + Duration::from_secs(5)).unwrap();
    assert!((far - (10.0 + MAX_EXTRAPOLATION.as_secs_f64())).abs() < 1e-9);
}

#[test]
fn a_paused_clock_stands_still() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    clock.set_rate(1.0, true, now);
    clock.sample(5.0, now);
    assert_eq!(clock.time(now + Duration::from_secs(3)), Some(5.0));
}

#[test]
fn a_large_jump_is_a_discontinuity() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    clock.set_rate(1.0, false, now);
    clock.sample(10.0, now);
    assert!(clock.sample(20.0, now + Duration::from_millis(50)));
    // Backward (A-B loop) too.
    assert!(clock.sample(2.0, now + Duration::from_millis(100)));
}

#[test]
fn clock_noise_is_not_a_discontinuity() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    clock.set_rate(1.0, false, now);
    clock.sample(10.0, now);
    assert!(!clock.sample(10.05, now + Duration::from_millis(50)));
}

#[test]
fn speed_change_reanchors_without_jumping() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    clock.set_rate(1.0, false, now);
    clock.sample(10.0, now);
    clock.set_rate(2.0, false, now + Duration::from_millis(50));
    // The first 50 ms ran at 1x, then 50 ms at 2x.
    let after = clock.time(now + Duration::from_millis(100)).unwrap();
    assert!((after - 10.15).abs() < 1e-6, "got {after}");
}

#[test]
fn reset_forgets_the_position() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    clock.sample(3.0, now);
    clock.reset();
    assert_eq!(clock.time(now), None);
}

#[test]
fn non_finite_samples_are_ignored() {
    let now = Instant::now();
    let mut clock = PlaybackClock::default();
    assert!(!clock.sample(f64::NAN, now));
    assert_eq!(clock.time(now), None);
    clock.sample(1.0, now);
    assert!(!clock.sample(f64::INFINITY, now));
    assert_eq!(clock.time(now), Some(1.0));
}
