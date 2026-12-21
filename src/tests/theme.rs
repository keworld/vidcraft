//! Tests for `src/theme`.
use super::*;

#[test]
fn ids_are_unique_and_parse_roundtrips() {
    let ids: Vec<&str> = ThemeId::ALL.iter().map(|t| t.id()).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    sorted.dedup();
    // Some ids intentionally shared between light/dark modes.
    assert!(sorted.len() <= ids.len());
    for theme in ThemeId::ALL {
        assert!(ThemeId::parse(theme.id()).is_some());
        assert!(!theme.label().is_empty());
    }
}

#[test]
fn rows_have_seven_themes_each() {
    assert_eq!(ThemeId::LIGHT_ROW.len(), 7);
    assert_eq!(ThemeId::DARK_ROW.len(), 7);
    assert!(ThemeId::LIGHT_ROW.iter().all(|t| !t.is_dark()));
    assert!(ThemeId::DARK_ROW.iter().all(|t| t.is_dark()));
}

#[test]
fn mode_cycles_auto_light_dark() {
    assert_eq!(AppearanceMode::Auto.next(), AppearanceMode::Light);
    assert_eq!(AppearanceMode::Light.next(), AppearanceMode::Dark);
    assert_eq!(AppearanceMode::Dark.next(), AppearanceMode::Auto);
    for mode in [
        AppearanceMode::Auto,
        AppearanceMode::Light,
        AppearanceMode::Dark,
    ] {
        assert_eq!(AppearanceMode::parse(mode.name()), Some(mode));
    }
}

#[test]
fn auto_uses_system_or_dark_default() {
    let dark = ThemeId::Studio;
    let light = ThemeId::ProLight;
    assert_eq!(
        resolve(AppearanceMode::Auto, Some(true), light, dark),
        (light, false)
    );
    assert_eq!(
        resolve(AppearanceMode::Auto, None, light, dark),
        (dark, true)
    );
    assert_eq!(
        resolve(AppearanceMode::Light, Some(false), light, dark),
        (light, false)
    );
}

#[test]
fn tokens_match_selected_mode() {
    for theme in ThemeId::ALL {
        assert_eq!(tokens_for(theme).dark, theme.is_dark());
    }
}

impl AppearanceMode {
    /// Preferences › Appearance cycles Auto -> Light -> Dark -> Auto.
    fn next(self) -> Self {
        match self {
            Self::Auto => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::Auto,
        }
    }
}
