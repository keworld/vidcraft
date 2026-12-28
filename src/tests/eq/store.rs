use std::fs;

use crate::eq::model::EqState;
use crate::eq::store::{self, EqFile, FORMAT, VERSION};

#[test]
fn round_trip_save_load() {
    let dir = std::env::temp_dir().join(format!("vidcraft-eq-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("preset.json");

    let mut state = EqState::flat(10);
    state.enabled = true;
    state.auto_preamp = false;
    state.preamp_db = -3.5;
    state.set_band_gain(2, 4.0);
    let file = EqFile::from_state("My EQ", &state);
    store::save(&path, &file).unwrap();
    let loaded = store::load(&path).unwrap();
    assert_eq!(loaded.format, FORMAT);
    assert_eq!(loaded.version, VERSION);
    assert_eq!(loaded.name, "My EQ");
    assert_eq!(loaded.enabled, Some(true));
    assert!(!loaded.auto_preamp);
    assert!((loaded.preamp_db - (-3.5)).abs() < 0.001);
    assert_eq!(loaded.bands.len(), 10);
    assert!((loaded.bands[2].gain_db - 4.0).abs() < 0.001);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_invalid_files() {
    let base = r#"{"format":"video-player-eq","version":1,"name":"x","auto_preamp":true,"preamp_db":0.0,"bands":[{"freq_hz":62,"gain_db":0.0},{"freq_hz":250,"gain_db":0.0},{"freq_hz":1000,"gain_db":0.0}]}"#;
    assert!(store::parse(base).is_ok());

    let bad_version = base.replace("\"version\":1", "\"version\":2");
    assert!(store::parse(&bad_version).is_err());

    let bad_format = base.replace("video-player-eq", "other");
    assert!(store::parse(&bad_format).is_err());

    let bad_freq = base.replace("1000", "100");
    assert!(store::parse(&bad_freq).is_err(), "non-increasing freqs must fail");

    let nan = base.replace("0.0", "NaN");
    assert!(store::parse(&nan).is_err());

    let too_many = format!(
        "{{\"format\":\"video-player-eq\",\"version\":1,\"name\":\"x\",\"auto_preamp\":true,\"preamp_db\":0.0,\"bands\":[{}]}}",
        (0..33)
            .map(|i| format!("{{\"freq_hz\":{},\"gain_db\":0.0}}", 100 + i * 100))
            .collect::<Vec<_>>()
            .join(",")
    );
    assert!(store::parse(&too_many).is_err());

    let huge = "x".repeat(70 * 1024);
    assert!(store::parse(&huge).is_err());
}

#[test]
fn clamps_out_of_range_values() {
    let text = r#"{"format":"video-player-eq","version":1,"name":"x","auto_preamp":false,"preamp_db":99.0,"bands":[{"freq_hz":62,"gain_db":99.0},{"freq_hz":250,"gain_db":-99.0},{"freq_hz":1000,"gain_db":1.0}]}"#;
    let file = store::parse(text).unwrap();
    assert_eq!(file.preamp_db, 12.0);
    assert_eq!(file.bands[0].gain_db, 12.0);
    assert_eq!(file.bands[1].gain_db, -12.0);
}
