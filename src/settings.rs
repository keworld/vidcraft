//! Flat key=value settings store (INI-ish), defaults table, schema version
//! handling and reset.
//!
//! Port of `pv::SettingsStore` + the defaults from `pv::app_settings`
//! (source: `src/core/AppSettings.h`, `src/core/AppSettings.cpp`).
//! No INI crate: the store is a `BTreeMap<String, String>`; values are
//! parsed by type at read time.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Schema version (port of pv::app_settings::kSchemaVersion).
pub const SCHEMA_VERSION: i64 = 1;

/// Canonical setting keys: written once here, referenced by every module.
pub mod keys {
    pub const AUDIO_VOLUME_STEP: &str = "audio/volumeStep";
    pub const CONTROLS_ADVANCED_VISIBLE: &str = "controls/advancedVisible";
    pub const CONTROLS_AUTOHIDE: &str = "controls/autohide";
    pub const CONTROLS_HIDE_TIMEOUT_MS: &str = "controls/hideTimeoutMs";
    pub const CONTROLS_OVERLAY_OPACITY: &str = "controls/overlayOpacity";
    pub const CONTROLS_OVERLAY_POS: &str = "controls/overlayPos";
    pub const CONTROLS_PLACEMENT: &str = "controls/placement";
    pub const CONTROLS_SHOW_REMAINING: &str = "controls/showRemaining";
    pub const EQ_AUTO_PREAMP: &str = "eq/autoPreamp";
    pub const EQ_BANDS: &str = "eq/bands";
    pub const EQ_ENABLED: &str = "eq/enabled";
    pub const EQ_PREAMP_DB: &str = "eq/preampDb";
    pub const EQ_PRESET: &str = "eq/preset";
    pub const FILE_DIALOG_SHOW_PREVIEWS: &str = "fileDialog/showPreviews";
    pub const PLAYLIST_FILMSTRIP: &str = "playlist/filmstrip";
    pub const PLAYLIST_SMOOTH_SCROLL: &str = "playlist/smoothScroll";
    pub const INTERFACE_APPEARANCE_MODE: &str = "interface/appearanceMode";
    pub const INTERFACE_DARK_THEME: &str = "interface/darkTheme";
    pub const INTERFACE_LIGHT_THEME: &str = "interface/lightTheme";
    pub const PLAYBACK_DEFAULT_SPEED: &str = "playback/defaultSpeed";
    pub const PLAYBACK_RESUME_ENABLED: &str = "playback/resumeEnabled";
    pub const PLAYBACK_SEEK_STEP: &str = "playback/seekStep";
    pub const PLAYBACK_SEEK_THROTTLE_MS: &str = "playback/seekThrottleMs";
    pub const PLAYLIST_REPEAT_MODE: &str = "playlist/repeatMode";
    pub const PLAYLIST_SHUFFLE: &str = "playlist/shuffle";
    pub const PLAYLIST_SORT_MODE: &str = "playlist/sortMode";
    pub const PLAYLIST_SORT_ASCENDING: &str = "playlist/sortAscending";
    pub const PLAYLIST_STOP_AFTER_CURRENT: &str = "playlist/stopAfterCurrent";
    pub const PLAYLIST_WIDTH: &str = "playlist/width";
    pub const STORYBOARD_ENABLED: &str = "storyboard/enabled";
    pub const STORYBOARD_THREADS: &str = "storyboard/threads";
    pub const SUBTITLE_BACKGROUND_OPACITY: &str = "subtitle/backgroundOpacity";
    pub const SUBTITLE_BOTTOM_MARGIN_PERCENT: &str = "subtitle/bottomMarginPercent";
    pub const SUBTITLE_FALLBACK_ENCODING: &str = "subtitle/fallbackEncoding";
    pub const SUBTITLE_FONT: &str = "subtitle/font";
    pub const SUBTITLE_FONT_SIZE_PERCENT: &str = "subtitle/fontSizePercent";
    pub const SUBTITLE_OUTLINE_COLOR: &str = "subtitle/outlineColor";
    pub const SUBTITLE_OUTLINE_PX: &str = "subtitle/outlinePx";
    pub const SUBTITLE_OVERRIDE_ASS_STYLE: &str = "subtitle/overrideAssStyle";
    pub const SUBTITLE_PREFERRED_LANGUAGES: &str = "subtitle/preferredLanguages";
    pub const SUBTITLE_SDH: &str = "subtitle/sdh";
    pub const SUBTITLE_TEXT_COLOR: &str = "subtitle/textColor";
    pub const UPDATE_AUTO_CHECK: &str = "update/autoCheck";
    pub const UPDATE_SKIPPED_VERSION: &str = "update/skippedVersion";
    pub const VISUALIZER_BANDS: &str = "visualizer/bands";
    pub const VISUALIZER_EFFECTS: &str = "visualizer/effects";
    pub const VISUALIZER_ENABLED: &str = "visualizer/enabled";
    pub const VISUALIZER_FPS: &str = "visualizer/fpsLimit";
    pub const VISUALIZER_PEAK_HOLD: &str = "visualizer/peakHold";
    pub const VISUALIZER_SMOOTHING: &str = "visualizer/smoothing";
    pub const VISUALIZER_STYLE: &str = "visualizer/style";
    pub const VISUALIZER_THEME: &str = "visualizer/theme";
    pub const WINDOW_NORMAL_GEOMETRY: &str = "window/normalGeometry";
}

/// Default registered for `key`, if any.
fn registered_default(key: &str) -> Option<&'static str> {
    use std::collections::HashMap;
    use std::sync::OnceLock;

    static DEFAULTS: OnceLock<HashMap<&'static str, String>> = OnceLock::new();
    let defaults = DEFAULTS.get_or_init(|| default_values().into_iter().collect());
    defaults.get(key).map(String::as_str)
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
        (keys::PLAYBACK_DEFAULT_SPEED, "1.0".to_string()),
        (keys::PLAYBACK_SEEK_STEP, "5".to_string()),
        (keys::PLAYBACK_SEEK_THROTTLE_MS, "0".to_string()),
        (keys::PLAYBACK_RESUME_ENABLED, "true".to_string()),
        (keys::AUDIO_VOLUME_STEP, "5".to_string()),
        // Multi-window mode (default): off means one window, later launches
        // forward their files to it.
        ("multiInstance", "true".to_string()),
        ("autoScanFolder", "true".to_string()),
        (keys::FILE_DIALOG_SHOW_PREVIEWS, "true".to_string()),
        (keys::PLAYLIST_FILMSTRIP, "true".to_string()),
        (keys::PLAYLIST_SMOOTH_SCROLL, "true".to_string()),
        (keys::PLAYLIST_WIDTH, "260".to_string()),
        ("scanRecursive", "false".to_string()),
        (keys::PLAYLIST_REPEAT_MODE, "0".to_string()),
        (keys::PLAYLIST_SHUFFLE, "false".to_string()),
        (keys::PLAYLIST_SORT_MODE, "name".to_string()),
        (keys::PLAYLIST_SORT_ASCENDING, "true".to_string()),
        (keys::PLAYLIST_STOP_AFTER_CURRENT, "false".to_string()),
        ("recentFiles", String::new()),
        // PhotoCraft appearance prefs (port of interface.* keys).
        (keys::INTERFACE_APPEARANCE_MODE, "dark".to_string()),
        (keys::INTERFACE_DARK_THEME, "craft.artcraft".to_string()),
        (keys::INTERFACE_LIGHT_THEME, "craft.pro".to_string()),
        // Window / control panel (port of AppSettings.h keys).
        ("window/state", String::new()),
        (keys::WINDOW_NORMAL_GEOMETRY, String::new()),
        (keys::CONTROLS_PLACEMENT, "auto".to_string()),
        (keys::CONTROLS_OVERLAY_OPACITY, "0.85".to_string()),
        (keys::CONTROLS_HIDE_TIMEOUT_MS, "5000".to_string()),
        (keys::CONTROLS_AUTOHIDE, "true".to_string()),
        (keys::CONTROLS_OVERLAY_POS, "-1,-1".to_string()),
        (keys::CONTROLS_ADVANCED_VISIBLE, "false".to_string()),
        (keys::CONTROLS_SHOW_REMAINING, "true".to_string()),
        // Storyboard pipeline toggle (default on).
        (keys::STORYBOARD_ENABLED, "true".to_string()),
        // Decoder threads for storyboard ffmpeg child.
        (keys::STORYBOARD_THREADS, "1".to_string()),
        // Kept for config compatibility: the storyboard is RAM-only and the
        // legacy on-disk thumbnail cache is gone.
        ("thumbnail/cacheMb", "500".to_string()),
        // Subtitle preferences (global); per-video state uses
        // `subtitle/video/<key>/...` keys written on demand.
        (keys::SUBTITLE_PREFERRED_LANGUAGES, "vi".to_string()),
        (keys::SUBTITLE_FONT, String::new()),
        (keys::SUBTITLE_FONT_SIZE_PERCENT, "5".to_string()),
        (keys::SUBTITLE_TEXT_COLOR, "#FFFFFF".to_string()),
        (keys::SUBTITLE_OUTLINE_PX, "2".to_string()),
        (keys::SUBTITLE_OUTLINE_COLOR, "#000000".to_string()),
        (keys::SUBTITLE_BACKGROUND_OPACITY, "0".to_string()),
        (keys::SUBTITLE_BOTTOM_MARGIN_PERCENT, "5".to_string()),
        (keys::SUBTITLE_FALLBACK_ENCODING, "windows-1258".to_string()),
        (keys::SUBTITLE_SDH, "false".to_string()),
        (keys::SUBTITLE_OVERRIDE_ASS_STYLE, "false".to_string()),
        // Auto-update (default on; old configs receive this on load).
        (keys::UPDATE_AUTO_CHECK, "true".to_string()),
        (keys::UPDATE_SKIPPED_VERSION, String::new()),
        // Audio equalizer (graph around an @eq-labelled mpv audio filter).
        (keys::EQ_ENABLED, "false".to_string()),
        (keys::EQ_AUTO_PREAMP, "true".to_string()),
        (keys::EQ_PREAMP_DB, "0".to_string()),
        (keys::EQ_BANDS, "10".to_string()),
        (keys::EQ_PRESET, "Flat".to_string()),
        // Audio visualizer (shown when a file has no real video track).
        (keys::VISUALIZER_ENABLED, "true".to_string()),
        (keys::VISUALIZER_STYLE, "bars".to_string()),
        (keys::VISUALIZER_EFFECTS, "true".to_string()),
        (keys::VISUALIZER_THEME, "aurora".to_string()),
        (keys::VISUALIZER_BANDS, "64".to_string()),
        (keys::VISUALIZER_SMOOTHING, "1.0".to_string()),
        (keys::VISUALIZER_FPS, "60".to_string()),
        (keys::VISUALIZER_PEAK_HOLD, "true".to_string()),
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

    /// String value, falling back to the registered default.
    pub fn str_setting(&self, key: &str) -> &str {
        match self.get(key) {
            Some(value) => value,
            None => registered_default(key).unwrap_or(""),
        }
    }

    /// Whether automatic update checks are enabled on startup.
    pub fn update_auto_check(&self) -> bool {
        self.bool_setting(keys::UPDATE_AUTO_CHECK)
    }

    /// Version skipped by the user, if stored and parseable.
    pub fn update_skipped_version(&self) -> Option<semver::Version> {
        self.str_setting(keys::UPDATE_SKIPPED_VERSION)
            .trim()
            .parse()
            .ok()
    }

    /// The persisted schema version, if recorded.
    pub fn schema_version(&self) -> Option<i64> {
        self.get_int(SCHEMA_VERSION_KEY)
    }

    /// Reset the store to defaults.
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

/// Config path for VidCraft settings.
///
/// - Linux: `$XDG_CONFIG_HOME/VidCraft/config` (fallback `~/.config/VidCraft/config`)
/// - Windows: `%APPDATA%\VidCraft\config.ini` (fallback `%LOCALAPPDATA%`)
pub fn config_path() -> PathBuf {
    config_path_in("VidCraft")
}

/// The pre-rename config path (`vidcraft`), migrated once on load.
fn legacy_config_path() -> PathBuf {
    config_path_in("vidcraft")
}

fn config_path_in(app: &str) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join(app).join("config.ini")
    }
    #[cfg(not(target_os = "windows"))]
    {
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

#[cfg(not(target_os = "windows"))]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(test)]
#[path = "tests/settings.rs"]
mod tests;
