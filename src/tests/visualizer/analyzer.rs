//! Tests for `src/visualizer/analyzer.rs`.
use super::*;

fn sine(freq: f32, amplitude: f32, len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| amplitude * (2.0 * PI * freq * i as f32 / SAMPLE_RATE as f32).sin())
        .collect()
}

fn hz(bin: f32) -> f32 {
    bin * SAMPLE_RATE as f32 / FFT_SIZE as f32
}

#[test]
fn band_ranges_are_log_spaced_and_cover_the_spectrum() {
    let analyzer = Analyzer::new(64);
    assert_eq!(analyzer.bands(), 64);
    let ranges = analyzer.ranges.clone();
    assert_eq!(ranges.len(), 64);
    assert!((ranges[0].0 - LOW_HZ * FFT_SIZE as f32 / SAMPLE_RATE as f32).abs() < 1e-3);
    assert!((ranges[63].1 - HIGH_HZ * FFT_SIZE as f32 / SAMPLE_RATE as f32).abs() < 1e-3);
    for pair in ranges.windows(2) {
        // Contiguous edges: no gap, no overlap between neighbouring bands.
        assert!((pair[0].1 - pair[1].0).abs() < 1e-4);
        assert!(pair[1].1 > pair[0].1);
    }
    assert!(ranges.iter().all(|(lo, hi)| *lo >= 0.0 && hi > lo));
}

#[test]
fn a_1khz_sine_peaks_in_the_band_that_contains_it() {
    let mut analyzer = Analyzer::new(64);
    let ranges = analyzer.ranges.clone();
    let levels = analyzer.process(&sine(1000.0, 1.0, FFT_SIZE));
    assert_eq!(levels.len(), 64);
    let expected = ranges
        .iter()
        .position(|(lo, hi)| hz(*lo) <= 1000.0 && 1000.0 < hz(*hi))
        .expect("1 kHz must fall inside the band range");
    let loudest = levels
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(index, _)| index);
    assert_eq!(loudest, Some(expected));
    // Full-scale sine -> 0 dB -> top of the scale.
    assert!(
        (levels[expected] - 1.0).abs() < 0.05,
        "peak level {}",
        levels[expected]
    );
}

#[test]
fn a_quiet_sine_sits_lower_than_a_loud_one() {
    let mut analyzer = Analyzer::new(64);
    let loud = analyzer.process(&sine(1000.0, 1.0, FFT_SIZE));
    let quiet = analyzer.process(&sine(1000.0, 0.01, FFT_SIZE));
    let index = loud
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
        .unwrap()
        .0;
    assert!(quiet[index] < loud[index] * 0.5);
    assert!(quiet[index] > 0.0);
}

#[test]
fn silence_is_all_zero() {
    let mut analyzer = Analyzer::new(64);
    let levels = analyzer.process(&vec![0.0; FFT_SIZE]);
    assert!(levels.iter().all(|level| *level == 0.0));
}

#[test]
fn non_finite_samples_do_not_panic() {
    let mut analyzer = Analyzer::new(32);
    let mut samples = sine(440.0, 0.5, FFT_SIZE);
    samples[0] = f32::NAN;
    samples[1] = f32::INFINITY;
    samples[2] = f32::NEG_INFINITY;
    let levels = analyzer.process(&samples);
    assert_eq!(levels.len(), 32);
    assert!(levels
        .iter()
        .all(|level| level.is_finite() && (0.0..=1.0).contains(level)));
}

#[test]
fn short_input_is_padded_with_silence() {
    let mut analyzer = Analyzer::new(16);
    let levels = analyzer.process(&[1.0, -1.0, 0.5]);
    assert_eq!(levels.len(), 16);
    assert!(levels.iter().all(|level| level.is_finite()));
}

#[test]
fn every_band_count_produces_that_many_levels() {
    for bands in [1, 8, 21, 64, 128] {
        let mut analyzer = Analyzer::new(bands);
        assert_eq!(analyzer.process(&[0.0; FFT_SIZE]).len(), bands);
    }
}
