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

#[cfg(test)]
#[path = "tests/fonts.rs"]
mod tests;
