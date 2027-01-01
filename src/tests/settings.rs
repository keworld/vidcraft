//! Tests for `src/settings`.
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
fn update_settings_default_roundtrip_and_old_config_migration() {
    let old = Settings::from_lines(vec!["volume=80".to_string(), "mute=false".to_string()]);
    assert!(old.update_auto_check());
    assert_eq!(old.update_skipped_version(), None);

    let mut settings = Settings::with_defaults();
    assert!(settings.update_auto_check());
    settings.set(keys::UPDATE_AUTO_CHECK, false);
    settings.set(keys::UPDATE_SKIPPED_VERSION, "0.12.0");
    assert!(!settings.update_auto_check());
    assert_eq!(settings.update_skipped_version(), Some(semver::Version::new(0, 12, 0)));

    let reloaded = Settings::from_lines(
        settings
            .get(keys::UPDATE_AUTO_CHECK)
            .map(|v| format!("{}={v}", keys::UPDATE_AUTO_CHECK))
            .into_iter()
            .chain(settings.get(keys::UPDATE_SKIPPED_VERSION).map(|v| {
                format!("{}={v}", keys::UPDATE_SKIPPED_VERSION)
            })),
    );
    assert!(!reloaded.update_auto_check());
    assert_eq!(reloaded.update_skipped_version(), Some(semver::Version::new(0, 12, 0)));

    // Corrupt skipped version is ignored, never panics.
    let mut bad = Settings::with_defaults();
    bad.set(keys::UPDATE_SKIPPED_VERSION, "not-a-version");
    assert_eq!(bad.update_skipped_version(), None);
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

impl Settings {
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    fn reset(&mut self) {
        *self = Self::with_defaults();
    }
}
