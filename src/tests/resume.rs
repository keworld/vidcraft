//! Tests for `src/resume`.
use super::*;
use std::path::PathBuf;

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

#[test]
fn thresholds_match_the_spec() {
    assert!(!is_resumable(29.9, 600.0));
    assert!(is_resumable(30.0, 600.0));
    assert!(is_resumable(570.0, 600.0));
    assert!(!is_resumable(570.1, 600.0));
    assert!(!is_resumable(10.0, 0.0));
    assert!(!is_resumable(f64::NAN, 600.0));
    assert!(!is_resumable(10.0, f64::INFINITY));
}

#[test]
fn save_load_and_clear_roundtrip() {
    let mut settings = Settings::with_defaults();
    let file = path("resume-unit-test.mkv");
    assert_eq!(load(&settings, &file, 600.0), None);
    assert!(save(&mut settings, &file, 120.5, 600.0));
    assert_eq!(load(&settings, &file, 600.0), Some(120.5));
    // The same value is not rewritten.
    assert!(!save(&mut settings, &file, 120.5, 600.0));
    // Past 95 % the entry is dropped.
    assert!(save(&mut settings, &file, 599.0, 600.0));
    assert_eq!(load(&settings, &file, 600.0), None);
    // Watching to the end must leave nothing behind: the app saves the
    // end position at EOF, so even the last pre-95 % entry is removed.
    assert!(save(&mut settings, &file, 560.0, 600.0));
    assert_eq!(load(&settings, &file, 600.0), Some(560.0));
    assert!(save(&mut settings, &file, 600.0, 600.0));
    assert_eq!(load(&settings, &file, 600.0), None);
    assert!(save(&mut settings, &file, 100.0, 600.0));
    assert!(clear(&mut settings, &file));
    assert_eq!(load(&settings, &file, 600.0), None);
}

#[test]
fn clear_all_removes_only_resume_entries() {
    let mut settings = Settings::with_defaults();
    settings.set("resume/a", "10");
    settings.set("resume/b", "20");
    settings.set("volume", "50");
    assert_eq!(clear_all(&mut settings), 2);
    assert!(settings.get("resume/a").is_none());
    assert_eq!(settings.get("volume"), Some("50"));
}
