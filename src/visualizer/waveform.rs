//! Time-domain waveform envelope for the waveform style.
//!
//! One analyzed window is reduced to a fixed number of columns; each column
//! keeps the signed sample with the largest magnitude in its slice, so an
//! impulse stays visible, a sine keeps its shape and silence stays flat.

/// Columns stored per analyzed frame.
pub const WAVEFORM_POINTS: usize = 256;

/// Downsample `samples` to `points` signed peaks (non-finite samples count
/// as silence). The result always has exactly `points` values.
pub fn envelope(samples: &[f32], points: usize) -> Vec<f32> {
    if points == 0 {
        return Vec::new();
    }
    let len = samples.len();
    let mut out = vec![0.0; points];
    if len == 0 {
        return out;
    }
    for (index, column) in out.iter_mut().enumerate() {
        let start = index * len / points;
        let end = (((index + 1) * len / points).max(start + 1)).min(len);
        if start >= len {
            break;
        }
        let mut peak = 0.0f32;
        for &sample in &samples[start..end] {
            if sample.is_finite() && sample.abs() > peak.abs() {
                peak = sample;
            }
        }
        *column = peak;
    }
    out
}

#[cfg(test)]
#[path = "../tests/visualizer/waveform.rs"]
mod tests;
