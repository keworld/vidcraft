//! RBJ peaking biquad response and automatic preamp compensation.

use crate::eq::model::{band_q, Band, EqState, MAX_FREQ_HZ, MIN_FREQ_HZ};

/// Number of log-spaced evaluation points for automatic preamp (spec §4).
pub const RESPONSE_POINTS: usize = 256;
/// Highest band center relative to sample rate (spec §4).
pub const MAX_BAND_FREQ_RATIO: f32 = 0.45;

/// Magnitude response (dB) of one RBJ peaking biquad at `freq_hz`.
///
/// b0 = 1 + αA, b1 = -2cos ω, b2 = 1 - αA;
/// a0 = 1 + α/A, a1 = -2cos ω, a2 = 1 - α/A, with A = 10^(g/40).
pub fn peaking_response_db(
    freq_hz: f32,
    f0: f32,
    q: f32,
    gain_db: f32,
    sample_rate: u32,
) -> f32 {
    if sample_rate == 0 || freq_hz <= 0.0 || f0 <= 0.0 || q <= 0.0 {
        return 0.0;
    }
    let fs = sample_rate as f64;
    let w0 = 2.0 * std::f64::consts::PI * f64::from(f0) / fs;
    let w = 2.0 * std::f64::consts::PI * f64::from(freq_hz) / fs;
    let alpha = w0.sin() / (2.0 * f64::from(q));
    let a = 10f64.powf(f64::from(gain_db) / 40.0);

    let b0 = 1.0 + alpha * a;
    let b1 = -2.0 * w0.cos();
    let b2 = 1.0 - alpha * a;
    let a0 = 1.0 + alpha / a;
    let a1 = -2.0 * w0.cos();
    let a2 = 1.0 - alpha / a;

    let c1 = w.cos();
    let c2 = (2.0 * w).cos();
    let num = b0 * b0 + b1 * b1 + b2 * b2 + 2.0 * (b0 * b1 + b1 * b2) * c1 + 2.0 * b0 * b2 * c2;
    let den = a0 * a0 + a1 * a1 + a2 * a2 + 2.0 * (a0 * a1 + a1 * a2) * c1 + 2.0 * a0 * a2 * c2;
    if num <= 0.0 || den <= 0.0 {
        return 0.0;
    }
    (10.0 * (num / den).log10()) as f32
}

/// Combined response of all active bands plus `preamp_db` at `freq_hz`.
pub fn response_db(state: &EqState, preamp_db: f32, freq_hz: f32, sample_rate: u32) -> f32 {
    let max_freq = MAX_BAND_FREQ_RATIO * sample_rate as f32;
    let mut db = preamp_db;
    for (i, band) in state.bands.iter().enumerate() {
        if band.freq_hz >= max_freq {
            continue;
        }
        db += peaking_response_db(
            freq_hz,
            band.freq_hz,
            band_q(&state.bands, i),
            band.gain_db,
            sample_rate,
        );
    }
    db
}

/// Log-spaced frequency grid used by auto preamp and the response graph.
pub fn log_frequencies(sample_rate: u32, points: usize) -> Vec<f32> {
    let max = (MAX_FREQ_HZ.min(MAX_BAND_FREQ_RATIO * sample_rate as f32)).max(MIN_FREQ_HZ);
    let ratio = (max / MIN_FREQ_HZ).ln() / points.saturating_sub(1).max(1) as f32;
    (0..points)
        .map(|i| MIN_FREQ_HZ * (ratio * i as f32).exp())
        .collect()
}

/// Automatic preamp: `-max(0, peak)` over the log response grid (spec §4).
/// Adjacent bands accumulate, so this evaluates the combined response.
pub fn auto_preamp(state: &EqState, sample_rate: u32) -> f32 {
    if sample_rate == 0 {
        return 0.0;
    }
    let freqs = log_frequencies(sample_rate, RESPONSE_POINTS);
    let max_freq = MAX_BAND_FREQ_RATIO * sample_rate as f32;
    let active: Vec<(usize, Band)> = state
        .bands
        .iter()
        .enumerate()
        .filter(|(_, band)| band.freq_hz < max_freq)
        .map(|(i, &band)| (i, band))
        .collect();
    let mut peak = 0.0_f32;
    for freq in freqs {
        let mut db = 0.0_f32;
        for &(i, band) in &active {
            db += peaking_response_db(
                freq,
                band.freq_hz,
                band_q(&state.bands, i),
                band.gain_db,
                sample_rate,
            );
        }
        peak = peak.max(db);
    }
    -peak.max(0.0)
}

/// Response curve for the EQ graph: `(freq_hz, db)` points including preamp.
pub fn response_curve(state: &EqState, preamp_db: f32, sample_rate: u32, points: usize) -> Vec<(f32, f32)> {
    log_frequencies(sample_rate, points)
        .into_iter()
        .map(|freq| (freq, response_db(state, preamp_db, freq, sample_rate)))
        .collect()
}
