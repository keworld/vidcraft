use crate::eq::model::*;

#[test]
fn band_frequencies_match_spec() {
    assert_eq!(band_frequencies(5), FREQS_5);
    assert_eq!(band_frequencies(10), FREQS_10);
    assert_eq!(band_frequencies(15), FREQS_15);
    assert_eq!(band_frequencies(31), FREQS_31);
    for count in MIN_BANDS..=MAX_BANDS {
        let freqs = band_frequencies(count);
        assert_eq!(freqs.len(), count);
        assert!(freqs.windows(2).all(|w| w[1] >= w[0] * 1.1), "count={count}");
        assert!((MIN_FREQ_HZ..=MAX_FREQ_HZ).contains(&freqs[0]));
        assert!((MIN_FREQ_HZ..=MAX_FREQ_HZ).contains(&freqs[count - 1]));
    }
}

#[test]
fn sample_curve_interpolates_on_log_frequency() {
    let curve = vec![
        Band { freq_hz: 100.0, gain_db: 2.0 },
        Band { freq_hz: 1000.0, gain_db: 6.0 },
        Band { freq_hz: 10000.0, gain_db: 0.0 },
    ];
    assert_eq!(sample_curve(&[], 500.0), 0.0);
    assert_eq!(sample_curve(&curve, 50.0), 2.0);
    assert_eq!(sample_curve(&curve, 100.0), 2.0);
    assert!((sample_curve(&curve, 316.227_77) - 4.0).abs() < 1e-4);
    assert_eq!(sample_curve(&curve, 1000.0), 6.0);
    assert_eq!(sample_curve(&curve, 20_000.0), 0.0);
}

#[test]
fn band_count_change_restores_original_curve() {
    let mut state = EqState::flat(10);
    state.set_band_gain(0, 4.0);
    state.set_band_gain(4, -3.5);
    state.set_band_gain(9, 2.5);
    let original = state.bands.clone();

    state.set_band_count(5);
    assert_eq!(state.bands.len(), 5);
    assert_eq!(state.source_curve, original);
    state.set_band_count(10);
    assert_eq!(state.bands.len(), 10);
    assert_eq!(state.bands, original);
}

#[test]
fn flat_stays_flat_across_band_counts() {
    let mut state = EqState::flat(10);
    for count in [5, 31, 3, 15, 10] {
        state.set_band_count(count);
        assert!(state.bands.iter().all(|b| b.gain_db == 0.0));
    }
}

#[test]
fn gain_clamping_and_step() {
    assert_eq!(quantize_gain(20.0), 12.0);
    assert_eq!(quantize_gain(-20.0), -12.0);
    assert_eq!(quantize_gain(f32::NAN), 0.0);
    assert_eq!(quantize_gain(1.24), 1.0);
    assert_eq!(quantize_gain(1.25), 1.5);

    let mut state = EqState::flat(10);
    assert_eq!(state.set_band_gain(99, 3.0), None);
    assert_eq!(state.set_band_gain(2, 6.0), Some(6.0));
    assert_eq!(state.bands[2].gain_db, 6.0);
    assert_eq!(state.set_band_gain(2, f32::INFINITY), Some(0.0));
}

#[test]
fn presets_resample_to_every_band_count() {
    for (name, gains) in PRESETS {
        for count in [3, 5, 10, 15, 31] {
            let mut state = EqState::flat(count);
            assert!(state.apply_preset(name), "preset={name}");
            assert_eq!(state.bands.len(), count);
            for (i, band) in state.bands.iter().enumerate() {
                let expected = sample_curve(
                    &REFERENCE_FREQS
                        .iter()
                        .zip(gains.iter())
                        .map(|(&freq_hz, &gain_db)| Band { freq_hz, gain_db })
                        .collect::<Vec<_>>(),
                    band.freq_hz,
                );
                assert!((band.gain_db - expected).abs() < 1e-4, "{name} {count} b{i}");
            }
        }
    }
    assert!(!EqState::flat(10).apply_preset("Không có"));
}

#[test]
fn validation_catches_broken_state() {
    assert!(EqState::flat(10).validate().is_ok());
    let mut state = EqState::flat(10);
    state.bands.truncate(2);
    assert!(state.validate().is_err());
    state = EqState::flat(10);
    state.bands[3].freq_hz = state.bands[2].freq_hz;
    assert!(state.validate().is_err());
    state = EqState::flat(10);
    state.preamp_db = f32::NAN;
    assert!(state.validate().is_err());
}

#[test]
fn band_q_matches_spec_10_and_31() {
    let q10 = band_q(&band_layout(10), 5);
    assert!((q10 - 1.414).abs() < 0.01, "q10={q10}");
    let q31 = band_q(&band_layout(31), 15);
    assert!((q31 - 4.3).abs() < 0.1, "q31={q31}");
}
