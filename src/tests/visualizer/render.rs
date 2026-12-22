//! Tests for `src/visualizer/render.rs`.
use super::*;
use std::time::Duration;

fn config() -> VisualizerConfig {
    VisualizerConfig::read(&crate::settings::Settings::with_defaults())
}

#[test]
fn smoothing_rises_faster_than_it_falls() {
    let rise = smooth(0.0, 1.0, 0.05, 1.0);
    let fall = 1.0 - smooth(1.0, 0.0, 0.05, 1.0);
    assert!(rise > fall);
    assert!(rise > 0.0 && rise < 1.0);
}

#[test]
fn smoothing_snaps_to_the_target() {
    let mut value = 0.0;
    for _ in 0..200 {
        value = smooth(value, 1.0, 0.016, 1.0);
    }
    assert_eq!(value, 1.0);
}

#[test]
fn higher_smoothing_moves_slower() {
    let quick = smooth(0.0, 1.0, 0.05, 1.0);
    let slow = smooth(0.0, 1.0, 0.05, 2.0);
    assert!(slow < quick);
}

#[test]
fn zero_dt_changes_nothing() {
    assert_eq!(smooth(0.25, 1.0, 0.0, 1.0), 0.25);
}

#[test]
fn bars_follow_the_target_then_settle() {
    let mut bars = BarsState::default();
    let config = config();
    let start = Instant::now();
    let target = [1.0, 0.5, 0.0];
    for step in 0..120 {
        bars.update(&target, start + Duration::from_millis(step * 16), &config);
    }
    assert!((bars.levels()[0] - 1.0).abs() < 0.01);
    assert!((bars.levels()[1] - 0.5).abs() < 0.01);
    // Then the target goes away (pause): the bars fall and stop.
    let mut animating = true;
    let mut step = 120;
    while animating && step < 600 {
        animating = bars.update(&[], start + Duration::from_millis(step * 16), &config);
        step += 1;
    }
    assert!(!animating);
    assert!(bars.settled());
}

#[test]
fn a_new_band_count_resets_the_state() {
    let mut bars = BarsState::default();
    let config = config();
    let start = Instant::now();
    bars.update(&[0.8; 64], start, &config);
    bars.update(&[0.4; 32], start + Duration::from_millis(16), &config);
    assert_eq!(bars.levels().len(), 32);
}

#[test]
fn peaks_hold_then_decay() {
    let mut bars = BarsState::default();
    let config = config();
    let start = Instant::now();
    // A few loud frames raise the level and the peak...
    let mut now = start;
    for step in 0..10 {
        now = start + Duration::from_millis(step * 16);
        bars.update(&[0.9], now, &config);
    }
    let peak = bars.peaks()[0];
    assert!(peak > 0.5, "peak {peak}");
    // ...silence: the level falls, the peak stays held for a while.
    for _ in 0..10 {
        now += Duration::from_millis(16);
        bars.update(&[], now, &config);
    }
    assert!(
        bars.peaks()[0] > 0.5,
        "peak {} fell during the hold",
        bars.peaks()[0]
    );
    // After the hold it decays.
    for _ in 0..200 {
        now += Duration::from_millis(16);
        bars.update(&[], now, &config);
    }
    assert!(bars.peaks()[0] < peak);
}

#[test]
fn disabled_peak_hold_tracks_the_level() {
    let mut bars = BarsState::default();
    let mut config = config();
    config.peak_hold = false;
    let start = Instant::now();
    bars.update(&[0.7], start, &config);
    assert_eq!(bars.peaks()[0], bars.levels()[0]);
    bars.update(&[], start + Duration::from_millis(16), &config);
    assert_eq!(bars.peaks()[0], bars.levels()[0]);
    assert!(bars.peaks()[0] < 0.7);
}

#[test]
fn long_titles_are_shortened() {
    let short = shorten("Song", 80);
    assert_eq!(short, "Song");
    let long = "x".repeat(200);
    let cut = shorten(&long, 80);
    assert_eq!(cut.chars().count(), 80);
    assert!(cut.ends_with('…'));
    // Multi-byte characters are cut on char boundaries, never mid-byte.
    let unicode = "ế".repeat(200);
    assert_eq!(shorten(&unicode, 10).chars().count(), 10);
}

#[test]
fn band_gradient_is_monotonic_across_the_spectrum() {
    assert_eq!(band_fraction(0, 10), 0.0);
    assert_eq!(band_fraction(9, 10), 1.0);
    assert_eq!(band_fraction(0, 1), 0.0);
}

#[test]
fn waveform_points_span_the_area_and_center_on_zero() {
    let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 50.0));
    let left = waveform_point(area, 0, 11, 0.0);
    let right = waveform_point(area, 10, 11, 0.0);
    assert!((left.x - 0.0).abs() < 1e-6);
    assert!((right.x - 100.0).abs() < 1e-6);
    assert!((left.y - 25.0).abs() < 1e-6);
    let up = waveform_point(area, 5, 11, 1.0);
    let down = waveform_point(area, 5, 11, -1.0);
    assert!(up.y < 25.0 && down.y > 25.0);
    // Amplitude is clamped to the area (half height times the fraction).
    assert!((up.y - (25.0 - 25.0 * WAVE_HEIGHT_FRACTION)).abs() < 1e-6);
    assert_eq!(waveform_point(area, 0, 1, 0.5).x, area.center().x);
}

#[test]
fn radial_rays_start_at_the_top_and_run_clockwise() {
    let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0));
    let center = area.center();
    let (inner, _) = radial_ray(area, 0, 4, 0.0);
    assert!((inner.x - center.x).abs() < 1e-4);
    assert!(inner.y < center.y);
    // A quarter of the way round: to the right.
    let (inner, _) = radial_ray(area, 1, 4, 0.0);
    assert!(inner.x > center.x);
    assert!((inner.y - center.y).abs() < 1e-4);
    // Half way: below the center.
    let (inner, _) = radial_ray(area, 2, 4, 0.0);
    assert!(inner.y > center.y);
}

#[test]
fn radial_level_extends_the_ray_outwards() {
    let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 100.0));
    let center = area.center();
    let (inner, quiet) = radial_ray(area, 3, 16, 0.1);
    let (_, loud) = radial_ray(area, 3, 16, 0.9);
    assert!(loud.distance(center) > quiet.distance(center));
    assert!(quiet.distance(center) >= inner.distance(center));
    // Levels are clamped to the outer radius.
    let (_, max) = radial_ray(area, 3, 16, 5.0);
    let expected = area.size().min_elem() * 0.5 * RADIAL_OUTER_FRACTION;
    assert!((max.distance(center) - expected).abs() < 1e-4);
}
