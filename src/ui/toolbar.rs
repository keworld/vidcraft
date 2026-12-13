//! Fixed toolbar panels built from ActionMetadata (port of ToolbarBuilder,
//! simplified: no floating/editable toolbars per plan Non-goals N3).

use egui;

use crate::actions::{self, CheckableState};
use crate::ui::chrome::action_item;

fn toolbars() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = actions::ACTIONS
        .iter()
        .filter_map(|action| action.toolbar)
        .collect();
    names.sort();
    names.dedup();
    names
}

pub fn toolbars_ui(state: &mut CheckableState, ui: &mut egui::Ui) {
    for name in toolbars() {
        ui.horizontal(|ui| {
            ui.label(name);
            for action in actions::toolbar_actions(name) {
                action_item(action, state, ui);
            }
        });
    }
}
