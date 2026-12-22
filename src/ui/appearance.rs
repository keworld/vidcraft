//! Appearance menu rows: appearance mode (Auto/Light/Dark) and the light and
//! dark theme slots, ported from PhotoCraft's Preferences › Appearance.
//!
//! Selections are persisted under PhotoCraft's `interface.*` settings keys
//! and applied by `crate::theme::apply` on the next frame.

use crate::settings::Settings;
use crate::theme::{AppearanceMode, ThemeId};
use crate::ui::chrome::{menu_heading, radio_row};
use crate::settings::keys;

pub fn appearance_rows(ui: &mut egui::Ui, settings: &mut Settings) {
    let mut mode = AppearanceMode::parse(settings.str_setting(keys::INTERFACE_APPEARANCE_MODE))
        .unwrap_or(AppearanceMode::Dark);
    let mut light = ThemeId::parse_in(settings.str_setting(keys::INTERFACE_LIGHT_THEME), false)
        .unwrap_or(ThemeId::ProLight);
    let mut dark = ThemeId::parse_in(
        settings
            .get(keys::INTERFACE_DARK_THEME)
            .unwrap_or("craft.artcraft"),
        true,
    )
    .unwrap_or(ThemeId::ProMedium);

    menu_heading(ui, "Appearance Mode");
    for choice in [AppearanceMode::Auto, AppearanceMode::Light, AppearanceMode::Dark] {
        if radio_row(ui, choice.label(), mode == choice).clicked() {
            mode = choice;
            settings.set(keys::INTERFACE_APPEARANCE_MODE, mode.name());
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
            settings.set(keys::INTERFACE_LIGHT_THEME, light.id());
            settings.set(keys::INTERFACE_APPEARANCE_MODE, mode.name());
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
            settings.set(keys::INTERFACE_DARK_THEME, dark.id());
            settings.set(keys::INTERFACE_APPEARANCE_MODE, mode.name());
            let _ = settings.save();
            ui.close();
        }
    }
}

#[cfg(test)]
#[path = "../tests/ui/appearance.rs"]
mod tests;
