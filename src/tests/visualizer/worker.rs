//! Tests for `src/visualizer/worker.rs`.
use super::*;
use std::io::Cursor;
use std::sync::mpsc::sync_channel;

fn pcm(samples: &[f32]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect()
}

fn tone(len: usize) -> Vec<f32> {
    (0..len).map(|i| (i as f32 * 0.01).sin() * 0.5).collect()
}

#[test]
fn frames_are_timestamped_at_the_window_center() {
    // Two full windows: exactly two frames.
    let samples = tone(FFT_SIZE + HOP_SIZE);
    let (tx, rx) = sync_channel(8);
    run(Cursor::new(pcm(&samples)), Analyzer::new(16), 5.0, tx);
    let frames: Vec<_> = rx.iter().collect();
    assert_eq!(frames.len(), 2);
    let step = HOP_SIZE as f64 / f64::from(SAMPLE_RATE);
    let first = 5.0 + FFT_SIZE as f64 / 2.0 / f64::from(SAMPLE_RATE);
    assert!((frames[0].time - first).abs() < 1e-9);
    assert!((frames[1].time - (first + step)).abs() < 1e-9);
    assert_eq!(frames[0].bands.len(), 16);
    assert_eq!(frames[0].waveform.len(), WAVEFORM_POINTS);
}

#[test]
fn a_short_stream_produces_no_frame() {
    let (tx, rx) = sync_channel(8);
    run(Cursor::new(pcm(&[0.0; 100])), Analyzer::new(8), 0.0, tx);
    assert!(rx.iter().next().is_none());
}

#[test]
fn a_dropped_receiver_ends_the_worker() {
    let (tx, rx) = sync_channel(1);
    drop(rx);
    // Far more than the channel could hold: the send error must end the loop.
    run(
        Cursor::new(pcm(&tone(FFT_SIZE * 4))),
        Analyzer::new(8),
        0.0,
        tx,
    );
}
