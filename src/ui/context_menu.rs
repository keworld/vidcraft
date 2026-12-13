//! Right-click menus on the video surface and the control panel (ports of
//! `ChromeContextMenu` and `ControlPanelContextMenu`).
//!
//! The menu is a foreground `Area` at the click position, drawn from the same
//! row helpers as the menu bar.

use egui;

use crate::actions::{self, CheckableState};
use crate::settings::Settings;
use crate::ui::chrome;
use crate::ui_state::{self, UiState, UiValue};

/// Which surface the menu was opened on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuKind {
    Video,
    ControlPanel,
}

/// An open context menu: position and surface.
#[derive(Debug, Clone, Copy)]
pub struct ContextMenuState {
    pub pos: egui::Pos2,
    pub kind: ContextMenuKind,
}

/// Open the right menu for a secondary click inside `video` / `control`.
/// Returns whether a menu was opened this frame.
pub fn detect(
    ui: &egui::Ui,
    video: egui::Rect,
    control: egui::Rect,
    state: &mut Option<ContextMenuState>,
) -> bool {
    let (secondary, pointer) = ui.input(|input| {
        (
            input.pointer.secondary_clicked(),
            input.pointer.interact_pos(),
        )
    });
    if !secondary {
        return false;
    }
    let Some(pos) = pointer else {
        return false;
    };
    let kind = if control.contains(pos) {
        ContextMenuKind::ControlPanel
    } else if video.contains(pos) {
        ContextMenuKind::Video
    } else {
        return false;
    };
    *state = Some(ContextMenuState { pos, kind });
    true
}

/// Draw the open menu. Returns a command for the app (e.g. a UI reset).
pub fn show(
    ctx: &egui::Context,
    state: &mut Option<ContextMenuState>,
    checkables: &mut CheckableState,
    settings: &mut Settings,
    ui_state: &mut UiState,
    just_opened: bool,
) -> Option<String> {
    let menu = (*state)?;
    let mut command = None;
    let mut close = false;
    let area = egui::Area::new(egui::Id::new("context-menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(menu.pos)
        .constrain_to(ctx.content_rect())
        .show(ctx, |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(210.0);
                match menu.kind {
                    ContextMenuKind::Video => video_rows(
                        ui,
                        checkables,
                        settings,
                        ui_state,
                        &mut command,
                        &mut close,
                    ),
                    ContextMenuKind::ControlPanel => {
                        control_rows(ui, settings, ui_state, &mut close)
                    }
                }
            });
        });

    // On the frame the menu opened its Area may not have its final rect yet,
    // so no outside-click check can be trusted: never close it in that frame
    // (this was the "flickers and disappears" bug).
    if just_opened {
        return command;
    }
    let rect = area.response.rect;
    let clicked_outside = ctx.input(|input| {
        input.pointer.any_click()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| !rect.contains(pos))
    });
    let escape = ctx.input(|input| input.key_pressed(egui::Key::Escape));
    let secondary = ctx.input(|input| input.pointer.secondary_clicked());
    if close || clicked_outside || escape || secondary {
        *state = None;
    }
    command
}

fn video_rows(
    ui: &mut egui::Ui,
    checkables: &mut CheckableState,
    settings: &mut Settings,
    ui_state: &mut UiState,
    command: &mut Option<String>,
    close: &mut bool,
) {
    for (id, checked) in [
        ("view.minimalMode", checkables.minimal_mode),
        ("video.fullscreen", checkables.fullscreen),
    ] {
        let label = actions::metadata(id).map_or(id, |action| action.label);
        if chrome::context_row(ui, label, Some(checked), false).clicked() {
            actions::dispatch(id, checkables, !checked);
            *close = true;
        }
    }
    ui.separator();
    for id in [
        "view.showToolbars",
        "view.playlist",
        "view.statusBar",
        "view.menuBar",
    ] {
        let checked = checkables.get(id).unwrap_or(false);
        let label = actions::metadata(id).map_or(id, |action| action.label);
        if chrome::context_row(ui, label, Some(checked), false).clicked() {
            actions::dispatch(id, checkables, !checked);
            *close = true;
        }
    }
    placement_submenu(ui, settings, ui_state, close);
    ui.separator();
    if chrome::context_row(ui, "Reset UI layout", None, false).clicked() {
        *command = Some("reset.uiLayout".to_string());
        *close = true;
    }
}

fn control_rows(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    ui_state: &mut UiState,
    close: &mut bool,
) {
    placement_submenu(ui, settings, ui_state, close);
    ui.separator();
    let advanced = settings.get_bool("controls/advancedVisible").unwrap_or(false);
    if chrome::context_row(ui, "Advanced controls", Some(advanced), false).clicked() {
        settings.set("controls/advancedVisible", !advanced);
        let _ = settings.save();
        *close = true;
    }
    let autohide = settings.get_bool("controls/autohide").unwrap_or(true);
    if chrome::context_row(ui, "Autohide panel", Some(autohide), false).clicked() {
        settings.set("controls/autohide", !autohide);
        let _ = settings.save();
        *close = true;
    }
}

/// Auto / Stacked / Overlay placement, stored in the UI-state registry.
fn placement_submenu(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    ui_state: &mut UiState,
    close: &mut bool,
) {
    let current = ui_state.text(ui_state::CONTROL_PANEL_PLACEMENT).to_string();
    chrome::context_submenu(ui, "Controls placement", |ui| {
        for (key, label) in [("auto", "Auto"), ("stacked", "Stacked"), ("overlay", "Overlay")] {
            if chrome::context_row(ui, label, Some(current == key), true).clicked() {
                ui_state.set(
                    ui_state::CONTROL_PANEL_PLACEMENT,
                    UiValue::Text(key.to_string()),
                );
                settings.set("controls/placement", key);
                let _ = settings.save();
                *close = true;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_ignores_clicks_outside_both_surfaces() {
        let ctx = egui::Context::default();
        let mut state = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let opened = detect(
                ui,
                egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0)),
                egui::Rect::from_min_size(egui::pos2(0.0, 120.0), egui::vec2(100.0, 40.0)),
                &mut state,
            );
            assert!(!opened);
        });
        output.textures_delta.clear();
        assert!(state.is_none());
    }

    #[test]
    fn menu_stays_open_after_the_opening_right_click() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let video = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 400.0));
        let control =
            egui::Rect::from_min_size(egui::pos2(0.0, 420.0), egui::vec2(800.0, 100.0));
        let click = egui::pos2(300.0, 200.0);
        let mut state = None;
        let mut checkables = CheckableState::new();
        let mut settings = Settings::with_defaults();
        let mut ui_state = UiState::load(&settings);

        let mut events = Vec::new();
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos: click,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..egui::RawInput::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let opened = detect(ui, video, control, &mut state);
            assert!(opened, "the right click must open the menu");
            let _ = show(
                ui.ctx(),
                &mut state,
                &mut checkables,
                &mut settings,
                &mut ui_state,
                opened,
            );
        });
        output.textures_delta.clear();
        assert!(state.is_some(), "menu closed on its opening frame");

        // The next frame has no input: the menu must stay open.
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            ..egui::RawInput::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let opened = detect(ui, video, control, &mut state);
            assert!(!opened);
            let _ = show(
                ui.ctx(),
                &mut state,
                &mut checkables,
                &mut settings,
                &mut ui_state,
                opened,
            );
        });
        output.textures_delta.clear();
        assert!(state.is_some(), "menu closed on the frame after opening");
    }

    #[test]
    fn menus_run_headless() {
        for kind in [ContextMenuKind::Video, ContextMenuKind::ControlPanel] {
            let ctx = egui::Context::default();
            let mut state = Some(ContextMenuState {
                pos: egui::pos2(10.0, 10.0),
                kind,
            });
            let mut checkables = CheckableState::new();
            let mut settings = Settings::with_defaults();
            let mut ui_state = UiState::load(&settings);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let command = show(
                    ui.ctx(),
                    &mut state,
                    &mut checkables,
                    &mut settings,
                    &mut ui_state,
                    true,
                );
                assert!(command.is_none());
            });
            output.textures_delta.clear();
            // No input, so the menu stays open.
            assert!(state.is_some(), "{kind:?} menu closed without input");
        }
    }
}
