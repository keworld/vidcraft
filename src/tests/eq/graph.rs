use crate::eq::graph::*;
use crate::eq::model::{band_layout, EqState};

#[test]
fn filter_spec_structure_for_all_band_counts_and_sample_rates() {
    for count in [3, 5, 10, 15, 31] {
        let mut state = EqState::flat(count);
        state.enabled = true;
        for (i, band) in state.bands.iter_mut().enumerate() {
            band.gain_db = ((i as i32 % 5) - 2) as f32 * 2.0;
        }
        state.source_curve = state.bands.clone();
        for sample_rate in [32_000, 44_100, 48_000, 96_000] {
            let spec = filter_spec(&state, -3.5, sample_rate);
            assert!(spec.starts_with("@eq:lavfi=["), "{spec}");
            assert!(spec.ends_with(",alimiter@lim=limit=0.891:level=false]"));
            assert!(!spec.contains(' '), "spec must have no spaces: {spec}");
            assert!(spec.contains("aformat=sample_fmts=dblp,volume@pre=volume=-3.5dB,"));
            let expected_equalizers = state
                .bands
                .iter()
                .filter(|b| b.freq_hz < MAX_BAND_FREQ_RATIO * sample_rate as f32)
                .count();
            assert_eq!(spec.matches("equalizer@b").count(), expected_equalizers);
        }
    }
}

#[test]
fn bypass_prefix_and_preview_args() {
    let mut state = EqState::flat(10);
    assert!(filter_spec(&state, 0.0, 48_000).starts_with("@eq:!lavfi=["));
    state.enabled = true;
    assert!(filter_spec(&state, 0.0, 48_000).starts_with("@eq:lavfi=["));

    assert_eq!(
        preview_band_args(3, 2.5),
        ["af-command", "eq", "g", "2.5", "equalizer@b3"]
    );
    assert_eq!(
        preview_preamp_args(-4.0),
        ["af-command", "eq", "volume", "-4.0dB", "volume@pre"]
    );
    assert_eq!(preview_band_args(0, 99.0)[3], "12.0");
}

#[test]
fn band_indices_stay_stable_when_high_bands_are_skipped() {
    let state = EqState {
        enabled: true,
        auto_preamp: false,
        preamp_db: 0.0,
        bands: band_layout(31),
        source_curve: band_layout(31),
    };
    let spec = filter_spec(&state, 0.0, 32_000);
    assert!(spec.contains("equalizer@b0="));
    assert!(spec.contains("equalizer@b28="));
    assert!(!spec.contains("equalizer@b29="), "{spec}");
}
