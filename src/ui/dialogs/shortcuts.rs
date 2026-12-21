//! Keyboard Shortcuts editor: categories, search, recording and conflicts.

use crate::actions;
use crate::keymap;
use crate::settings::Settings;

use super::{centered, DialogsState};

/// Top-level menu of each action, in table order: the editor's categories.
/// Static table -> computed once, never rebuilt per frame.
pub(super) fn shortcut_categories() -> &'static [&'static str] {
    static CATEGORIES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    CATEGORIES.get_or_init(|| {
        let mut categories: Vec<&'static str> = Vec::new();
        for action in actions::ACTIONS {
            let category = action.menu_path.split('/').next().unwrap_or(action.menu_path);
            if !categories.contains(&category) {
                categories.push(category);
            }
        }
        categories
    })
}

/// Whether an action row matches the search text (label, id or key).
fn action_matches(action: &actions::Action, spec: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let needle = needle.to_lowercase();
    action.label.to_lowercase().contains(&needle)
        || action.id.to_lowercase().contains(&needle)
        || spec.to_lowercase().contains(&needle)
}

/// Remove every shortcut override and toggle flag; returns how many were
/// removed.
fn reset_all_shortcuts(settings: &mut Settings) -> usize {
    let keys = settings.keys_with_prefix("shortcuts/");
    for key in &keys {
        settings.remove(key);
    }
    if !keys.is_empty() {
        let _ = settings.save();
    }
    keys.len()
}

pub(super) fn show_shortcuts(
    ctx: &egui::Context,
    state: &mut DialogsState,
    settings: &mut Settings,
) {
    if !state.shortcuts_open {
        return;
    }
    let mut open = true;
    let mut reset: Option<String> = None;
    let mut reset_all = false;
    let window_id = egui::Id::new(("shortcuts-dialog", state.shortcuts_window));
    centered(egui::Window::new("Keyboard Shortcuts").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .show(ctx, |ui| {
            // Recording banner: the keys are captured here and never reach
            // the widgets (they would click the focused button too).
            if let Some(id) = state.recording.clone() {
                let label = actions::metadata(&id).map_or(id.as_str(), |action| action.label);
                egui::Frame::group(ui.style())
                    .fill(ui.visuals().selection.bg_fill.gamma_multiply(0.25))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(format!("Press a key combination for {label}"));
                            if ui.small_button("Cancel").clicked() {
                                state.recording = None;
                            }
                        });
                        ui.small("Escape cancels. Modifiers plus one key, e.g. Ctrl+Shift+O.");
                    });
                if let Some(spec) = keymap::capture(ctx) {
                    ctx.input_mut(|input| {
                        input
                            .events
                            .retain(|event| !matches!(event, egui::Event::Key { .. }));
                    });
                    if spec.is_empty() {
                        state.recording = None;
                    } else {
                        match set_shortcut(settings, &id, &spec) {
                            Ok(()) => {
                                state.recording = None;
                                state.shortcuts_error = None;
                            }
                            Err(message) => state.shortcuts_error = Some(message),
                        }
                    }
                }
                ui.separator();
            }

            ui.horizontal(|ui| {
                ui.label("Search:");
                ui.add(
                    egui::TextEdit::singleline(&mut state.shortcut_filter)
                        .desired_width(220.0)
                        .hint_text("action or key"),
                );
                if ui.button("Reset all").clicked() {
                    reset_all = true;
                }
            });
            if let Some(error) = &state.shortcuts_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }

            let categories = shortcut_categories();
            ui.horizontal_wrapped(|ui| {
                for category in categories {
                    ui.selectable_value(
                        &mut state.shortcut_tab,
                        (*category).to_string(),
                        *category,
                    );
                }
            });
            ui.separator();
            let max_height = (ctx.content_rect().height() - 290.0).max(200.0);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                // Fill the window width: otherwise the scrollbar sits at the
                // content's right edge, in the middle of the dialog.
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let category = state.shortcut_tab.as_str();
                    let rows: Vec<&actions::Action> = actions::ACTIONS
                        .iter()
                        .filter(|action| action.menu_path.split('/').next() == Some(category))
                        .filter(|action| {
                            action_matches(
                                action,
                                keymap::effective_spec(settings, action),
                                &state.shortcut_filter,
                            )
                        })
                        .collect();
                            // Three equal, roomy columns across the
                            // dialog (the grid otherwise shrinks each
                            // column to its content).
                            let spacing = 24.0;
                            let column =
                                ((ui.available_width() - 2.0 * spacing) / 3.0).max(80.0);
                            egui::Grid::new(("shortcuts-grid", category))
                                .num_columns(3)
                                .striped(true)
                                .spacing([spacing, 4.0])
                                .min_col_width(column)
                                .max_col_width(column)
                                .show(ui, |ui| {
                                    for action in rows {
                                        let key = format!("shortcuts/{}", action.id);
                                        let overridden = settings.get(&key).is_some();
                                        // Owned: the toggle checkbox below
                                        // mutates the settings.
                                        let spec = keymap::effective_spec(settings, action)
                                            .to_string();
                                        ui.add(
                                            egui::Label::new(action.label).truncate(),
                                        );
                                        ui.vertical(|ui| {
                                            ui.monospace(if spec.is_empty() {
                                                "–".to_string()
                                            } else {
                                                spec.clone()
                                            });
                                            if overridden {
                                                ui.small(format!(
                                                    "default: {}",
                                                    action.shortcut.unwrap_or("none")
                                                ));
                                            }
                                            // Checkable actions can have a
                                            // toggle shortcut: it flips the
                                            // state instead of setting it.
                                            if action.checkable {
                                                let mut toggle = keymap::toggle_enabled(
                                                    settings, action.id,
                                                );
                                                if ui
                                                    .checkbox(&mut toggle, "toggle")
                                                    .on_hover_text(
                                                        "The shortcut flips the state \
                                                         instead of turning it on",
                                                    )
                                                    .changed()
                                                {
                                                    keymap::set_toggle(
                                                        settings, action.id, toggle,
                                                    );
                                                }
                                            }
                                        });
                                        // Buttons hug the right edge of
                                        // the last column.
                                        ui.with_layout(
                                            egui::Layout::right_to_left(
                                                egui::Align::Center,
                                            ),
                                            |ui| {
                                                if overridden
                                                    && ui.small_button("Reset").clicked()
                                                {
                                                    reset = Some(key.clone());
                                                }
                                                if ui.small_button("Record").clicked() {
                                                    state.recording =
                                                        Some(action.id.to_string());
                                                    state.shortcuts_error = None;
                                                }
                                            },
                                        );
                                        ui.end_row();
                                    }
                                });
                });

            let conflicts = keymap::conflicts(&keymap::bindings(settings));
            if !conflicts.is_empty() {
                ui.separator();
                ui.label("Conflicts:");
                for conflict in conflicts {
                    ui.colored_label(ui.visuals().warn_fg_color, conflict);
                }
            }
        });
    if let Some(key) = reset {
        settings.remove(&key);
        let _ = settings.save();
    }
    if reset_all {
        reset_all_shortcuts(settings);
    }
    if !open {
        state.shortcuts_open = false;
        state.recording = None;
    }
}

/// Store a shortcut override after validating it and checking conflicts.
pub fn set_shortcut(settings: &mut Settings, action_id: &str, spec: &str) -> Result<(), String> {
    let key = format!("shortcuts/{action_id}");
    if spec.is_empty() {
        settings.remove(&key);
        let _ = settings.save();
        return Ok(());
    }
    let parsed = keymap::parse(spec)
        .ok_or_else(|| format!("Invalid shortcut: {spec}"))?;
    let mut bindings = keymap::bindings(settings);
    match bindings.iter_mut().find(|(id, _)| id == action_id) {
        Some(entry) => entry.1 = parsed,
        None => bindings.push((action_id.to_string(), parsed)),
    }
    let conflicts: Vec<String> = keymap::conflicts(&bindings)
        .into_iter()
        .filter(|conflict| conflict.contains(action_id))
        .collect();
    if !conflicts.is_empty() {
        return Err(format!("Shortcut conflicts: {}", conflicts.join("; ")));
    }
    settings.set(&key, spec);
    let _ = settings.save();
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/ui/dialogs/shortcuts.rs"]
mod tests;
