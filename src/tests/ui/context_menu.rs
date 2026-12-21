//! Tests for `src/ui/context_menu`.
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
    let control = egui::Rect::from_min_size(egui::pos2(0.0, 420.0), egui::vec2(800.0, 100.0));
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
