//! Tests for `src/ui/dialogs`.
use super::*;

#[test]
fn reopening_a_dialog_renews_its_window_id() {
    // egui keeps a dragged position per window id: a reopen must use a
    // fresh id so the dialog starts centered again.
    let mut state = DialogsState::default();
    open_url(&mut state);
    let first = state.open_url_window;
    state.open_url_open = false;
    open_url(&mut state);
    assert_ne!(first, state.open_url_window);
    // Every dialog has its own generation (opening one never moves another).
    let shortcuts_before = state.shortcuts_window;
    open_shortcuts(&mut state);
    open_url(&mut state);
    assert_eq!(state.shortcuts_window, shortcuts_before + 1);
}

#[test]
fn dialogs_open_centered_and_stay_movable() {
    let ctx = egui::Context::default();
    let mut rect = egui::Rect::NOTHING;
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(800.0, 600.0),
            )),
            ..Default::default()
        },
        |ui| {
            if let Some(response) = centered(egui::Window::new("Preferences"), ui.ctx())
                .movable(true)
                .show(ui.ctx(), |ui| {
                    ui.label("content");
                })
            {
                rect = response.response.rect;
            }
        },
    );
    output.drop_without_applying_deltas();
    let center = ctx.content_rect().center();
    assert!(
        (rect.center() - center).length() < 1.0,
        "dialog at {:?}, expected centered on {center:?}",
        rect.center()
    );
}
