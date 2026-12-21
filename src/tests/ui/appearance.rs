//! Tests for `src/ui/appearance`.
use super::*;

#[test]
fn defaults_parse_to_photo_craft_slots() {
    assert_eq!(AppearanceMode::parse("dark"), Some(AppearanceMode::Dark));
    assert_eq!(ThemeId::parse("craft.artcraft"), Some(ThemeId::ProMedium));
    assert_eq!(ThemeId::parse("craft.pro"), Some(ThemeId::Pro));
}
