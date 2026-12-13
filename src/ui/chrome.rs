//! egui menu bar built from action metadata (no feature names in UI code).

use egui;

use crate::actions::{self, Action, CheckableState};

/// Render a checkable or command menu item for one action.
pub fn action_item(action: &Action, state: &mut CheckableState, ui: &mut egui::Ui) {
    if let Some(mut checked) = state.get(action.id) {
        if ui.toggle_value(&mut checked, action.label).clicked() {
            actions::dispatch(action.id, state, checked);
        }
    } else if ui.button(action.label).clicked() {
        actions::dispatch(action.id, state, true);
    }
}

fn top_level_menus() -> Vec<&'static str> {
    let mut menus: Vec<&'static str> = actions::ACTIONS
        .iter()
        .map(|action| action.menu_path.split('/').next().unwrap_or(""))
        .filter(|menu| !menu.is_empty())
        .collect();
    menus.sort();
    menus.dedup();
    menus
}

/// Build the menu bar from ActionMetadata (File/Play/Video/Audio/Playlist/
/// View/Tools/Help, with submenus such as Video/Zoom).
pub fn menu_bar(state: &mut CheckableState, ui: &mut egui::Ui) {
    // Panel::top gives a vertical Ui in egui 0.36; use an explicit
    // horizontal layout so the menu entries form a single horizontal bar.
    ui.horizontal(|ui| {
        for menu in top_level_menus() {
            ui.menu_button(menu, |ui| {
                let actions: Vec<&'static Action> = actions::menu_actions(menu);
                let mut emitted_submenus: Vec<&str> = Vec::new();
                for action in actions {
                    if let Some((_, submenu)) = action.menu_path.split_once('/') {
                        if emitted_submenus.contains(&submenu) {
                            continue;
                        }
                        emitted_submenus.push(submenu);
                        ui.menu_button(submenu, |ui| {
                            for sub_action in actions::menu_actions(menu)
                                .into_iter()
                                .filter(|a| a.menu_path.split_once('/') == Some((menu, submenu)))
                            {
                                action_item(sub_action, state, ui);
                            }
                        });
                    } else {
                        action_item(action, state, ui);
                    }
                }
            });
        }
    });
}
