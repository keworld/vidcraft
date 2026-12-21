//! Tests for `src/fonts`.
use super::*;

#[test]
fn bundled_fonts_are_ttf() {
    for data in [INTER_REGULAR, INTER_MEDIUM, INTER_SEMIBOLD, JETBRAINS_MONO] {
        assert_eq!(&data[..4], b"\x00\x01\x00\x00");
    }
}

#[test]
fn named_family_helpers() {
    assert_eq!(semibold(15.0).size, 15.0);
    assert_eq!(medium(12.0).size, 12.0);
}

fn medium(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(MEDIUM.into()))
}
