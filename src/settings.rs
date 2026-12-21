//! Flat key=value settings store (INI-ish), defaults table, schema version
//! handling and reset.
//!
//! Port of `pv::SettingsStore` + the defaults from `pv::app_settings`
//! (source: `src/core/AppSettings.h`, `src/core/AppSettings.cpp`).
//! No INI crate: the store is a `BTreeMap<String, String>`; values are
//! parsed by type at read time.

// The full settings API (set/get_bool/get_f64/save/empty) is part of the
// port design and is consumed by later phases; it is unreachable in Phase 0.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Schema version (port of pv::app_settings::kSchemaVersion).
pub const SCHEMA_VERSION: i64 = 1;

/// Default registered for `key`, if any.
fn registered_default(key: &str) -> Option<String> {
    default_values()
        .into_iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

/// Key under which the schema version is persisted.
pub const SCHEMA_VERSION_KEY: &str = "schemaVersion";

/// Default value table (port of pv::app_settings::registerDefaults).
pub fn default_values() -> Vec<(&'static str, String)> {
    vec![
        ("volume", "100".to_string()),
        ("mute", "false".to_string()),
        ("speed", "1.0".to_string()),
        ("loopMode", "0".to_string()),
        ("playback/defaultSpeed", "1.0".to_string()),
        ("playback/seekStep", "5".to_string()),
        ("playback/seekThrottleMs", "0".to_string()),
        ("playback/resumeEnabled", "true".to_string()),
        ("audio/volumeStep", "5".to_string()),
        // Multi-window mode (default): off means one window, later launches
        // forward their files to it.
        ("multiInstance", "true".to_string()),
        ("autoScanFolder", "true".to_string()),
        ("fileDialog/showPreviews", "true".to_string()),
        ("playlist/width", "260".to_string()),
        ("scanRecursive", "false".to_string()),
        ("playlist/repeatMode", "0".to_string()),
        ("playlist/shuffle", "false".to_string()),
        ("playlist/stopAfterCurrent", "false".to_string()),
        ("recentFiles", String::new()),
        // PhotoCraft appearance prefs (port of interface.* keys).
        ("interface/appearanceMode", "dark".to_string()),
        ("interface/darkTheme", "craft.artcraft".to_string()),
        ("interface/lightTheme", "craft.pro".to_string()),
        // Window / control panel (port of AppSettings.h keys).
        ("window/state", String::new()),
        ("window/normalGeometry", String::new()),
        ("controls/placement", "auto".to_string()),
        ("controls/overlayOpacity", "0.85".to_string()),
        ("controls/hideTimeoutMs", "5000".to_string()),
        ("controls/autohide", "true".to_string()),
        ("controls/overlayPos", "-1,-1".to_string()),
        ("controls/advancedVisible", "false".to_string()),
        ("controls/showRemaining", "true".to_string()),
        // Storyboard pipeline toggle (default on).
        ("storyboard/enabled", "true".to_string()),
        // Decoder threads for storyboard ffmpeg child.
        ("storyboard/threads", "1".to_string()),
        // Kept for config compatibility: the storyboard is RAM-only and the
        // legacy on-disk thumbnail cache is gone.
        ("thumbnail/cacheMb", "500".to_string()),
        // Subtitle preferences (global); per-video state uses
        // `subtitle/video/<key>/...` keys written on demand.
        ("subtitle/preferredLanguages", "vi".to_string()),
        ("subtitle/font", String::new()),
        ("subtitle/fontSizePercent", "5".to_string()),
        ("subtitle/textColor", "#FFFFFF".to_string()),
        ("subtitle/outlinePx", "2".to_string()),
        ("subtitle/outlineColor", "#000000".to_string()),
        ("subtitle/backgroundOpacity", "0".to_string()),
        ("subtitle/bottomMarginPercent", "5".to_string()),
        ("subtitle/fallbackEncoding", "windows-1258".to_string()),
        ("subtitle/sdh", "false".to_string()),
        ("subtitle/overrideAssStyle", "false".to_string()),
        (
            "youtube/preferFormat",
            "bestvideo[height<=1080][fps<=60][vcodec^=avc1]+bestaudio/best[height<=1080][fps<=60][vcodec^=avc1]/best[height<=1080][fps<=60]".to_string(),
        ),
    ]
}

/// Flat key=value settings store.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    values: BTreeMap<String, String>,
}

impl Settings {
    /// Create a store pre-filled with the defaults (backfill unset keys).
    pub fn with_defaults() -> Self {
        let mut settings = Self::default();
        settings.register_defaults();
        settings
    }

    /// Create an empty store (no defaults).
    #[cfg(test)]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Backfill unset keys with the defaults.
    pub fn register_defaults(&mut self) {
        for (key, value) in default_values() {
            self.values.entry(key.to_string()).or_insert(value);
        }
    }

    /// Insert or replace a raw string value.
    pub fn set(&mut self, key: &str, value: impl ToString) {
        self.values.insert(key.to_string(), value.to_string());
    }

    /// Look up a raw string value.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(|value| value.as_str())
    }

    /// All keys starting with `prefix` (grouped on-demand settings such as
    /// resume points or per-video subtitle state).
    pub fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        self.values
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect()
    }

    /// Remove a key (e.g. resetting a shortcut override to its default).
    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.values.remove(key)
    }

    /// Parse a value as i64.
    pub fn get_int(&self, key: &str) -> Option<i64> {
        self.get(key)?.trim().parse().ok()
    }

    /// Parse a value as bool ("true"/"false").
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.get(key)?.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    /// Parse a value as f64.
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.get(key)?.trim().parse().ok()
    }

    /// Bool value, falling back to the default registered for `key` (never a
    /// literal repeated at the call site).
    pub fn bool_setting(&self, key: &str) -> bool {
        self.get_bool(key)
            .or_else(|| registered_default(key)?.trim().parse().ok())
            .unwrap_or(false)
    }

    /// Integer value, falling back to the registered default.
    pub fn int_setting(&self, key: &str) -> i64 {
        self.get_int(key)
            .or_else(|| registered_default(key)?.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Float value, falling back to the registered default.
    pub fn f64_setting(&self, key: &str) -> f64 {
        self.get_f64(key)
            .or_else(|| registered_default(key)?.trim().parse().ok())
            .unwrap_or(0.0)
    }

    /// The persisted schema version, if recorded.
    pub fn schema_version(&self) -> Option<i64> {
        self.get_int(SCHEMA_VERSION_KEY)
    }

    /// Reset the store to defaults.
    #[cfg(test)]
    pub fn reset(&mut self) {
        *self = Self::with_defaults();
    }

    /// Build from an iterator of `key=value` lines, skipping blank lines
    /// and `#`/`;` comments.
    pub fn from_lines(lines: impl IntoIterator<Item = String>) -> Self {
        let mut settings = Self::default();
        for line in lines {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                settings
                    .values
                    .insert(key.trim().to_string(), value.trim().to_string());
            }
        }
        settings
    }

    /// Write all values to the config file (one `key=value` per line,
    /// sorted by key).
    pub fn save(&self) -> Result<(), String> {
        // Tests exercise code that persists settings: they must never
        // overwrite the real user configuration.
        if cfg!(test) {
            return Ok(());
        }
        let path = config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let mut lines: Vec<String> = self
            .values
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        lines.sort();
        let content = lines.join("\n");
        fs::write(&path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))
    }
}

/// Load from the config file. A file written by an incompatible schema
/// version is stale and reset to defaults.
pub fn load() -> Settings {
    let path = config_path();
    migrate_config_if_needed(&path, &legacy_config_path());
    let mut settings = if path.exists() {
        match fs::read_to_string(&path) {
            Ok(content) => Settings::from_lines(content.lines().map(|line| line.to_string())),
            Err(_) => Settings::default(),
        }
    } else {
        Settings::default()
    };
    match settings.schema_version() {
        Some(version) if version != SCHEMA_VERSION => settings = Settings::with_defaults(),
        _ => settings.register_defaults(),
    }
    settings
}

/// Config path: `$XDG_CONFIG_HOME/VidCraft/config`, else
/// `~/.config/VidCraft/config`.
pub fn config_path() -> PathBuf {
    config_path_in("VidCraft")
}

/// The pre-rename config path (`vidcraft`), migrated once on load.
fn legacy_config_path() -> PathBuf {
    config_path_in("vidcraft")
}

fn config_path_in(app: &str) -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join(app).join("config");
        }
    }
    if let Some(home) = home_dir() {
        return home.join(".config").join(app).join("config");
    }
    PathBuf::from(app).join("config")
}

/// Move the old `vidcraft` config to the new `VidCraft` location once, so an
/// existing user keeps their settings after the rename.
fn migrate_config_if_needed(new_path: &Path, legacy_path: &Path) {
    if new_path.exists() || !legacy_path.exists() {
        return;
    }
    if let Some(parent) = new_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::rename(legacy_path, new_path).is_err() {
        if let Ok(content) = fs::read_to_string(legacy_path) {
            let _ = fs::write(new_path, content);
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_accessors_read_registered_defaults() {
        let empty = Settings::empty();
        assert!(empty.bool_setting("storyboard/enabled"));
        assert_eq!(empty.int_setting("storyboard/threads"), 1);
        assert!((empty.f64_setting("controls/overlayOpacity") - 0.85).abs() < f64::EPSILON);
        assert_eq!(empty.f64_setting("playlist/width"), 260.0);
        // Unknown keys fall back safely instead of panicking.
        assert!(!empty.bool_setting("nope/missing"));
        assert_eq!(empty.int_setting("nope/missing"), 0);
        // A stored value wins over the default.
        let mut stored = Settings::with_defaults();
        stored.set("storyboard/threads", 4);
        assert_eq!(stored.int_setting("storyboard/threads"), 4);
    }

    #[test]
    fn defaults_cover_app_settings_keys() {
        let settings = Settings::with_defaults();
        assert_eq!(settings.get_int("volume"), Some(100));
        assert_eq!(settings.get_bool("mute"), Some(false));
        assert_eq!(settings.get_f64("speed"), Some(1.0));
        assert_eq!(settings.get_int("loopMode"), Some(0));
        assert_eq!(settings.get_f64("playback/defaultSpeed"), Some(1.0));
        assert_eq!(settings.get_int("playback/seekStep"), Some(5));
        assert_eq!(settings.get_int("audio/volumeStep"), Some(5));
        assert_eq!(settings.get_bool("multiInstance"), Some(true));
        assert_eq!(settings.get_bool("autoScanFolder"), Some(true));
        assert_eq!(settings.get_bool("scanRecursive"), Some(false));
        assert_eq!(settings.get_int("playlist/repeatMode"), Some(0));
        assert_eq!(settings.get_bool("playlist/shuffle"), Some(false));
        assert_eq!(settings.get_bool("playlist/stopAfterCurrent"), Some(false));
        assert_eq!(settings.get_bool("storyboard/enabled"), Some(true));
        assert_eq!(settings.get_int("storyboard/threads"), Some(1));
        assert_eq!(settings.get("interface/appearanceMode"), Some("dark"));
        assert_eq!(settings.get("interface/darkTheme"), Some("craft.artcraft"));
        assert_eq!(settings.get("interface/lightTheme"), Some("craft.pro"));
    }

    #[test]
    fn default_values_are_unique() {
        let keys: Vec<&str> = default_values().iter().map(|(key, _)| *key).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(keys.len(), sorted.len());
    }

    #[test]
    fn set_and_get_roundtrip() {
        let mut settings = Settings::with_defaults();
        settings.set("volume", 50);
        assert_eq!(settings.get_int("volume"), Some(50));
        settings.set("mute", "true");
        assert_eq!(settings.get_bool("mute"), Some(true));
    }

    #[test]
    fn reset_restores_defaults() {
        let mut settings = Settings::with_defaults();
        settings.set("volume", 0);
        settings.reset();
        assert_eq!(settings.get_int("volume"), Some(100));
        assert_eq!(settings.get_bool("mute"), Some(false));
    }

    #[test]
    fn legacy_config_is_migrated_once() {
        let dir = std::env::temp_dir().join(format!("vidcraft-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let legacy = dir.join("vidcraft/config");
        let new = dir.join("VidCraft/config");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, "volume=42\n").unwrap();
        migrate_config_if_needed(&new, &legacy);
        assert!(!legacy.exists());
        assert_eq!(fs::read_to_string(&new).unwrap(), "volume=42\n");
        // A second run never overwrites the new file.
        fs::write(&legacy, "volume=1\n").unwrap();
        migrate_config_if_needed(&new, &legacy);
        assert_eq!(fs::read_to_string(&new).unwrap(), "volume=42\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn from_lines_parses_ini_and_skips_comments() {
        let settings = Settings::from_lines(vec![
            "# comment".to_string(),
            "; another comment".to_string(),
            "volume=42".to_string(),
            "mute=true".to_string(),
            "".to_string(),
        ]);
        assert_eq!(settings.get_int("volume"), Some(42));
        assert_eq!(settings.get_bool("mute"), Some(true));
        // Unknown keys are preserved; no defaults are backfilled here.
        assert!(settings.get("unknownKey").is_none());
    }

    #[test]
    fn schema_version_mismatch_resets_to_defaults() {
        let settings = Settings::from_lines(vec![
            format!("{SCHEMA_VERSION_KEY}=999"),
            "volume=1".to_string(),
        ]);
        // The gate lives in load(); replicate its rule here.
        let resolved = match settings.schema_version() {
            Some(version) if version != SCHEMA_VERSION => Settings::with_defaults(),
            _ => {
                let mut resolved = settings;
                resolved.register_defaults();
                resolved
            }
        };
        assert_eq!(resolved.schema_version(), None);
        assert_eq!(resolved.get_int("volume"), Some(100));
    }
}
