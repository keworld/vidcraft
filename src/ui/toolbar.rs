//! Fixed toolbar panels built from ActionMetadata (port of ToolbarBuilder,
//! simplified: no floating/editable toolbars per plan Non-goals N3).
//!
//! Buttons are icon-only like PhotoCraft's tool rail; tooltips carry the
//! action name and its shortcut.

use egui;

use crate::actions::{self, CheckableState};
use crate::ui::icons;

fn toolbars() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = actions::ACTIONS
        .iter()
        .filter_map(|action| action.toolbar)
        .collect();
    names.sort();
    names.dedup();
    names
}

pub fn toolbars_ui(state: &mut CheckableState, ui: &mut egui::Ui, playing: bool) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let mut first_group = true;
        for name in toolbars() {
            if !first_group {
                ui.separator();
            }
            first_group = false;
            for action in actions::toolbar_actions(name) {
                let icon = icons::action_icon(action.id, playing, state.mute);
                let active = state.get(action.id).unwrap_or(false);
                let tooltip = match action.shortcut {
                    Some(shortcut) => format!("{} ({shortcut})", action.label),
                    None => action.label.to_string(),
                };
                let response = icons::icon_button(ui, icon, 26.0, &tooltip, active);
                if response.clicked() {
                    if let Some(checked) = state.get(action.id) {
                        actions::dispatch(action.id, state, !checked);
                    } else {
                        actions::dispatch(action.id, state, true);
                    }
                }
            }
        }
    });
}
