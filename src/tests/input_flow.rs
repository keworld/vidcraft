//! Tests for `src/input_flow`.
use super::*;

fn focus_id(n: u64) -> egui::Id {
    egui::Id::new(("focus-test", n))
}

fn focus_input(track: egui::Id) -> FocusInput {
    FocusInput {
        pointer_in_panel: true,
        hovering_track: false,
        keyboard_navigation: false,
        text_input: false,
        focused: None,
        track: Some(track),
    }
}

#[test]
fn focus_follows_pointer_into_and_out_of_the_panel() {
    let mut focus = PanelFocus::default();
    let track = focus_id(1);
    let inside = focus_input(track);
    assert_eq!(focus.update(inside), PanelFocusAction::Focus(track));
    // While it stays focused nothing more happens.
    assert_eq!(
        focus.update(FocusInput {
            focused: Some(track),
            ..inside
        }),
        PanelFocusAction::None
    );
    // Leaving gives only the hover focus back.
    assert_eq!(
        focus.update(FocusInput {
            pointer_in_panel: false,
            focused: Some(track),
            ..inside
        }),
        PanelFocusAction::Surrender(track)
    );
}

#[test]
fn tab_focus_is_never_given_back() {
    let mut focus = PanelFocus::default();
    let track = focus_id(1);
    let other = focus_id(2);
    let inside = focus_input(track);
    focus.update(inside);
    // Tab moves the focus elsewhere: leaving the panel must not steal it.
    focus.update(FocusInput {
        keyboard_navigation: true,
        focused: Some(other),
        ..inside
    });
    assert_eq!(
        focus.update(FocusInput {
            pointer_in_panel: false,
            focused: Some(other),
            ..inside
        }),
        PanelFocusAction::None
    );
}

#[test]
fn text_input_is_respected_but_hovering_the_bar_takes_focus() {
    let mut focus = PanelFocus::default();
    let track = focus_id(1);
    let other = focus_id(2);
    let typing = FocusInput {
        text_input: true,
        focused: Some(other),
        ..focus_input(track)
    };
    assert_eq!(focus.update(typing), PanelFocusAction::None);
    // Hovering the bar itself may take focus from another widget.
    assert_eq!(
        focus.update(FocusInput {
            text_input: false,
            hovering_track: true,
            ..typing
        }),
        PanelFocusAction::Focus(track)
    );
}

#[test]
fn window_move_detection_compares_positions() {
    let a = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0));
    let moved = egui::Rect::from_min_size(egui::pos2(110.0, 25.0), egui::vec2(800.0, 600.0));
    let resized = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(900.0, 600.0));
    assert!(window_position_changed(Some(a), Some(moved)));
    assert!(!window_position_changed(Some(a), Some(resized)));
    assert!(!window_position_changed(Some(a), Some(a)));
    assert!(!window_position_changed(None, Some(a)));
}

#[test]
fn window_move_tracker_does_not_reset_every_frame_when_maximized() {
    // Regression: the persisted geometry keeps the NORMAL rect while
    // maximized, so comparing against it made every frame look like a
    // move and the pointer reset killed all title-bar clicks.
    let normal = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(800.0, 600.0));
    let maximized = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0));
    let mut tracker = WindowMoveTracker::default();
    assert!(
        !tracker.update(Some(normal), true),
        "first frame: no previous rect"
    );
    assert!(!tracker.update(Some(normal), true), "no movement");
    // A real move while the button is held triggers the reset once.
    let moved = egui::Rect::from_min_size(egui::pos2(140.0, 120.0), egui::vec2(800.0, 600.0));
    assert!(tracker.update(Some(moved), true));
    assert!(
        !tracker.update(Some(moved), true),
        "no repeat after the move"
    );
    // Maximizing changes the rect once...
    assert!(tracker.update(Some(maximized), true));
    // ...but afterwards the same maximized rect must never reset again.
    for _ in 0..5 {
        assert!(
            !tracker.update(Some(maximized), true),
            "a maximized window must not look like a move every frame"
        );
    }
    // With the button up nothing is ever reset.
    assert!(!tracker.update(Some(normal), false));
}

#[test]
fn keyboard_focus_is_located_in_its_panel() {
    let ctx = egui::Context::default();
    let mut widget_rect = egui::Rect::NOTHING;
    // Focus takes effect on the next pass.
    for _ in 0..3 {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let response = ui.allocate_response(egui::vec2(100.0, 20.0), egui::Sense::click());
            widget_rect = response.rect;
            response.request_focus();
        });
        output.textures_delta.clear();
    }
    assert!(panel_has_focus(&ctx, Some(widget_rect)));
    assert!(!panel_has_focus(
        &ctx,
        Some(egui::Rect::from_min_size(
            egui::pos2(500.0, 500.0),
            egui::vec2(10.0, 10.0)
        ))
    ));
    assert!(!panel_has_focus(&ctx, None));
}
