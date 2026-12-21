//! PhotoCraft's embedded UI fonts: Inter (Regular/Medium/SemiBold) and
//! JetBrains Mono, bundled under SIL OFL 1.1 (licenses in assets/fonts).
//!
//! Named families `medium` (500) and `semibold` (600) match PhotoCraft's
//! `theme::medium()` / `theme::semibold()` FontId helpers.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

pub const MEDIUM: &str = "medium";
pub const SEMIBOLD: &str = "semibold";

static INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
static INTER_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Inter-Medium.ttf");
static INTER_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
static JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");

/// Install the font stack on an egui context. Called once at startup.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".to_owned(),
        Arc::new(FontData::from_static(INTER_REGULAR)),
    );
    fonts.font_data.insert(
        "Inter-Medium".to_owned(),
        Arc::new(FontData::from_static(INTER_MEDIUM)),
    );
    fonts.font_data.insert(
        "Inter-SemiBold".to_owned(),
        Arc::new(FontData::from_static(INTER_SEMIBOLD)),
    );
    fonts.font_data.insert(
        "JetBrainsMono".to_owned(),
        Arc::new(FontData::from_static(JETBRAINS_MONO)),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "Inter".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "JetBrainsMono".to_owned());
    fonts
        .families
        .entry(FontFamily::Name(MEDIUM.into()))
        .or_default()
        .insert(0, "Inter-Medium".to_owned());
    fonts
        .families
        .entry(FontFamily::Name(SEMIBOLD.into()))
        .or_default()
        .insert(0, "Inter-SemiBold".to_owned());
    ctx.set_fonts(fonts);
}

/// FontId helper matching PhotoCraft's `theme::semibold()`.
pub fn semibold(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// FontId helper matching PhotoCraft's `theme::medium()`.
#[cfg(test)]
pub fn medium(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(MEDIUM.into()))
}

#[cfg(test)]
mod tests {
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
}
