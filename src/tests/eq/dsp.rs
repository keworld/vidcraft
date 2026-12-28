use crate::eq::dsp::*;
use crate::eq::model::{band_layout, EqState};

#[test]
fn flat_response_and_preamp_are_zero() {
    let state = EqState::flat(10);
    assert_eq!(auto_preamp(&state, 48_000), 0.0);
    for freq in log_frequencies(48_000, 32) {
        assert!(response_db(&state, 0.0, freq, 48_000).abs() < 1e-5);
    }
}

#[test]
fn peaking_response_matches_center_gain() {
    // At the center frequency the RBJ peaking biquad has exactly gain_db.
    for gain in [-12.0, -3.0, 3.0, 12.0] {
        let db = peaking_response_db(1000.0, 1000.0, 1.414, gain, 48_000);
        assert!((db - gain).abs() < 1e-3, "gain={gain} db={db}");
    }
    assert_eq!(peaking_response_db(1000.0, 1000.0, 1.414, 6.0, 0), 0.0);
}

#[test]
fn auto_preamp_compensates_overlapping_bands() {
    let mut state = EqState::flat(31);
    for band in &mut state.bands {
        band.gain_db = 12.0;
    }
    state.source_curve = state.bands.clone();
    for sample_rate in [32_000, 44_100, 48_000, 96_000] {
        let preamp = auto_preamp(&state, sample_rate);
        assert!(preamp < -12.0, "preamp={preamp} @ {sample_rate}");
        let curve = response_curve(&state, preamp, sample_rate, RESPONSE_POINTS);
        assert_eq!(curve.len(), RESPONSE_POINTS);
        let peak = curve.iter().map(|(_, db)| *db).fold(0.0_f32, f32::max);
        assert!(peak <= 0.001, "peak={peak} @ {sample_rate}");
    }
}

#[test]
fn bands_above_half_sample_rate_are_ignored() {
    let state = EqState {
        enabled: true,
        auto_preamp: true,
        preamp_db: 0.0,
        bands: band_layout(31),
        source_curve: band_layout(31),
    };
    // 20 kHz band is skipped at 32 kHz (0.45 * 32000 = 14400).
    assert!(auto_preamp(&state, 32_000) < 0.0);
    let low = response_db(&state, 0.0, 100.0, 32_000);
    assert!(low < 0.0);
}

#[test]
fn log_frequencies_are_strictly_increasing() {
    let freqs = log_frequencies(48_000, RESPONSE_POINTS);
    assert_eq!(freqs.len(), RESPONSE_POINTS);
    assert!((freqs[0] - 20.0).abs() < 1e-3);
    assert!((freqs[RESPONSE_POINTS - 1] - 20_000.0).abs() < 1e-2);
    assert!(freqs.windows(2).all(|w| w[1] > w[0]));
}
