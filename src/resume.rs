//! Resume-position memory (seek-bar spec §3.4): save every 5 s and on close,
//! skip the first 30 s and the last 5 %, offer to start over on reopen.
//!
//! Positions live in the flat settings store under `resume/<file key>`; the
//! key hashes path, size and modification time so a changed file never resumes
//! at a stale position.

use std::path::Path;

use crate::file_id;
use crate::settings::{keys, Settings};

/// Master switch for the feature.
pub const ENABLED_KEY: &str = keys::PLAYBACK_RESUME_ENABLED;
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

fn settings_key(path: &Path) -> String {
    format!("{KEY_PREFIX}{}", file_id::key_for(path))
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
#[path = "tests/resume.rs"]
mod tests;
