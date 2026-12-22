//! Spectral analysis: Hann window, real FFT and log-spaced band aggregation.
//!
//! Pure DSP, no I/O: `Analyzer::process` takes exactly one window of mono
//! samples and returns one normalized level per band. Bands are logarithmically
//! spaced from [`LOW_HZ`] to [`HIGH_HZ`] so a whole octave is not squeezed into
//! one bar at the bottom and every bar at the top is not a single bin.

use std::f32::consts::PI;
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use super::decoder::{FFT_SIZE, SAMPLE_RATE};

/// Lowest band edge, in Hz.
pub const LOW_HZ: f32 = 40.0;
/// Highest band edge, in Hz (400x the lowest: `LOW_HZ * RANGE`).
pub const HIGH_HZ: f32 = 16_000.0;
/// Dynamic range mapped to 0..=1: -70 dB and below is an empty bar.
pub const FLOOR_DB: f32 = 70.0;

/// One FFT analyzer for a fixed band count.
pub struct Analyzer {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Band edges in FFT bins.
    ranges: Vec<(f32, f32)>,
}

impl Analyzer {
    pub fn new(bands: usize) -> Self {
        let bands = bands.max(1);
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        let ratio = HIGH_HZ / LOW_HZ;
        let bin = |i: usize| {
            LOW_HZ * ratio.powf(i as f32 / bands as f32) * FFT_SIZE as f32 / SAMPLE_RATE as f32
        };
        let ranges = (0..bands).map(|i| (bin(i), bin(i + 1))).collect();
        Self {
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            ranges,
            window,
            fft,
        }
    }

    pub fn bands(&self) -> usize {
        self.ranges.len()
    }

    /// Band edges in FFT bins.
    fn ranges(&self) -> &[(f32, f32)] {
        &self.ranges
    }

    /// `samples`: at most FFT_SIZE samples (missing ones are silence, extra
    /// ones ignored). Returns one level per band in 0..=1.
    pub fn process(&mut self, samples: &[f32]) -> Vec<f32> {
        for (index, (dst, w)) in self.input.iter_mut().zip(&self.window).enumerate() {
            let sample = samples.get(index).copied().unwrap_or(0.0);
            *dst = if sample.is_finite() { sample * w } else { 0.0 };
        }
        if self
            .fft
            .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch)
            .is_err()
        {
            return vec![0.0; self.bands()];
        }
        let last = self.output.len().saturating_sub(1);
        let out = &self.output;
        // 4/N: one-sided spectrum (2) compensated for the Hann coherent
        // gain (0.5), so a full-scale sine reads amplitude 1.0 (0 dB).
        let mag = |k: usize| out[k.min(last)].norm() * 4.0 / FFT_SIZE as f32;
        self.ranges()
            .iter()
            .map(|&(lo, hi)| {
                let amp = if hi - lo < 1.0 {
                    // Narrow low band: interpolate between the two bins.
                    let center = (lo + hi) * 0.5;
                    let k = center as usize;
                    mag(k) + (mag(k + 1) - mag(k)) * center.fract()
                } else {
                    (lo.ceil() as usize..=hi as usize)
                        .map(mag)
                        .fold(0.0, f32::max)
                };
                let db = 20.0 * amp.max(1e-9).log10();
                ((db + FLOOR_DB) / FLOOR_DB).clamp(0.0, 1.0)
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "../tests/visualizer/analyzer.rs"]
mod tests;
