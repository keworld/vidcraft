//! Toolbar customization dialog.

use crate::actions;
use crate::settings::Settings;
use crate::ui_state;

use super::{centered, DialogsState};

pub(super) fn show_toolbar_customization(
    ctx: &egui::Context,
    state: &mut DialogsState,
    settings: &mut Settings,
) {
    if !state.customize_toolbar_open {
        return;
    }
    let mut open = true;
    let window_id = egui::Id::new(("customize-dialog", state.customize_window));
    centered(egui::Window::new("Customize Toolbar").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label("Visible toolbars:");
            for name in actions::toolbar_names() {
                let mut visible = ui_state::toolbar_preference(settings, name);
                if ui.checkbox(&mut visible, name).changed() {
                    ui_state::set_toolbar_preference(settings, name, visible);
                    let _ = settings.save();
                }
            }
        });
    if !open {
        state.customize_toolbar_open = false;
    }
}
