//! Resume-position memory (seek-bar spec §3.4): save every 5 s and on close,
//! skip the first 30 s and the last 5 %, offer to start over on reopen.
//!
//! Positions live in the flat settings store under `resume/<file key>`; the
//! key hashes path, size and modification time so a changed file never resumes
//! at a stale position.

use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::settings::Settings;

/// Master switch for the feature.
pub const ENABLED_KEY: &str = "playback/resumeEnabled";
/// Prefix of every stored resume point.
pub const KEY_PREFIX: &str = "resume/";
/// Positions below this are not remembered ("mới xem dưới 30 s").
pub const MIN_SECONDS: f64 = 30.0;
/// Positions past this fraction are not remembered ("đã quá 95%").
pub const MAX_FRACTION: f64 = 0.95;
/// How often a playing file saves its position.
pub const SAVE_INTERVAL_SECONDS: u64 = 5;

/// Whether a position is worth remembering or offering.
pub fn is_resumable(position: f64, duration: f64) -> bool {
    position.is_finite()
        && duration.is_finite()
        && duration > 0.0
        && position >= MIN_SECONDS
        && position <= duration * MAX_FRACTION
}

/// Stable 64-bit FNV-1a key of a file: path + size + mtime.
pub fn file_key(path: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(path.to_string_lossy().as_bytes());
    if let Ok(metadata) = std::fs::metadata(path) {
        feed(&metadata.len().to_le_bytes());
        if let Ok(modified) = metadata.modified() {
            if let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) {
                feed(&since_epoch.as_secs().to_le_bytes());
            }
        }
    }
    format!("{hash:016x}")
}

fn settings_key(path: &Path) -> String {
    format!("{KEY_PREFIX}{}", file_key(path))
}

/// Saved position for a file, if it is still valid for this duration.
pub fn load(settings: &Settings, path: &Path, duration: f64) -> Option<f64> {
    let position = settings
        .get(&settings_key(path))?
        .trim()
        .parse::<f64>()
        .ok()?;
    is_resumable(position, duration).then_some(position)
}

/// Save the position. Returns whether the stored value changed (so callers
/// only rewrite the config file when needed). Out-of-range positions remove
/// the entry.
pub fn save(settings: &mut Settings, path: &Path, position: f64, duration: f64) -> bool {
    let key = settings_key(path);
    if !is_resumable(position, duration) {
        return settings.remove(&key).is_some();
    }
    let value = format!("{position:.3}");
    if settings.get(&key) == Some(value.as_str()) {
        return false;
    }
    settings.set(&key, value);
    true
}

/// Forget one file's position.
pub fn clear(settings: &mut Settings, path: &Path) -> bool {
    settings.remove(&settings_key(path)).is_some()
}

/// Forget every stored position; returns how many were removed.
pub fn clear_all(settings: &mut Settings) -> usize {
    let keys = settings.keys_with_prefix(KEY_PREFIX);
    for key in &keys {
        settings.remove(key);
    }
    keys.len()
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn file_key_is_stable_and_path_specific() {
        let a = path("resume-key-a.mkv");
        let b = path("resume-key-b.mkv");
        assert_eq!(file_key(&a), file_key(&a));
        assert_ne!(file_key(&a), file_key(&b));
        assert_eq!(file_key(&a).len(), 16);
    }
}
