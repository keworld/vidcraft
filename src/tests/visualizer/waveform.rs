//! Tests for `src/visualizer/waveform.rs`.
use super::*;

#[test]
fn the_envelope_has_the_requested_length() {
    assert_eq!(envelope(&[0.0; 4096], 256).len(), 256);
    // Fewer samples than columns: still one value per column.
    assert_eq!(envelope(&[0.0; 10], 256).len(), 256);
    assert_eq!(envelope(&[], 8), vec![0.0; 8]);
    assert!(envelope(&[1.0], 0).is_empty());
}

#[test]
fn silence_is_flat() {
    assert!(envelope(&[0.0; 4096], 64).iter().all(|value| *value == 0.0));
}

#[test]
fn each_column_keeps_the_signed_peak_of_its_slice() {
    // 8 samples -> 2 columns of 4: the largest magnitude wins, sign kept.
    let samples = [0.1, -0.2, 0.3, 0.1, -0.9, 0.2, -0.1, 0.05];
    assert_eq!(envelope(&samples, 2), vec![0.3, -0.9]);
}

#[test]
fn a_sine_keeps_its_shape() {
    let samples: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.05).sin()).collect();
    let envelope = envelope(&samples, 256);
    assert_eq!(envelope.len(), 256);
    assert!(envelope.iter().all(|value| (-1.0..=1.0).contains(value)));
    assert!(envelope.iter().any(|value| *value > 0.9));
    assert!(envelope.iter().any(|value| *value < -0.9));
}

#[test]
fn non_finite_samples_count_as_silence() {
    let samples = [f32::NAN, f32::INFINITY, 0.5, f32::NEG_INFINITY];
    let envelope = envelope(&samples, 2);
    assert_eq!(envelope.len(), 2);
    assert!(envelope.iter().all(|value| value.is_finite()));
    assert_eq!(envelope[0], 0.0);
    assert_eq!(envelope[1], 0.5);
}
