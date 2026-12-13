//! Appearance menu rows: appearance mode (Auto/Light/Dark) and the light and
//! dark theme slots, ported from PhotoCraft's Preferences › Appearance.
//!
//! Selections are persisted under PhotoCraft's `interface.*` settings keys
//! and applied by `crate::theme::apply` on the next frame.

use crate::settings::Settings;
use crate::theme::{AppearanceMode, ThemeId};
use crate::ui::chrome::{menu_heading, radio_row};

pub fn appearance_rows(ui: &mut egui::Ui, settings: &mut Settings) {
    let mut mode = AppearanceMode::parse(settings.get("interface/appearanceMode").unwrap_or("dark"))
        .unwrap_or(AppearanceMode::Dark);
    let mut light = ThemeId::parse_in(settings.get("interface/lightTheme").unwrap_or("craft.pro"), false)
        .unwrap_or(ThemeId::ProLight);
    let mut dark = ThemeId::parse_in(
        settings
            .get("interface/darkTheme")
            .unwrap_or("craft.artcraft"),
        true,
    )
    .unwrap_or(ThemeId::ProMedium);

    menu_heading(ui, "Appearance Mode");
    for choice in [AppearanceMode::Auto, AppearanceMode::Light, AppearanceMode::Dark] {
        if radio_row(ui, choice.label(), mode == choice).clicked() {
            mode = choice;
            settings.set("interface/appearanceMode", mode.name());
            let _ = settings.save();
            ui.close();
        }
    }
    ui.separator();

    menu_heading(ui, "Light Theme");
    for theme in ThemeId::LIGHT_ROW {
        let selected = mode == AppearanceMode::Light && light == theme;
        if radio_row(ui, theme.label(), selected).clicked() {
            light = theme;
            mode = AppearanceMode::Light;
            settings.set("interface/lightTheme", light.id());
            settings.set("interface/appearanceMode", mode.name());
            let _ = settings.save();
            ui.close();
        }
    }
    ui.separator();

    menu_heading(ui, "Dark Theme");
    for theme in ThemeId::DARK_ROW {
        let selected = mode == AppearanceMode::Dark && dark == theme;
        if radio_row(ui, theme.label(), selected).clicked() {
            dark = theme;
            mode = AppearanceMode::Dark;
            settings.set("interface/darkTheme", dark.id());
            settings.set("interface/appearanceMode", mode.name());
            let _ = settings.save();
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_parse_to_photo_craft_slots() {
        assert_eq!(
            AppearanceMode::parse("dark"),
            Some(AppearanceMode::Dark)
        );
        assert_eq!(ThemeId::parse("craft.artcraft"), Some(ThemeId::ProMedium));
        assert_eq!(ThemeId::parse("craft.pro"), Some(ThemeId::Pro));
    }
}
