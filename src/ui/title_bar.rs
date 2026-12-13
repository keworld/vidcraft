//! Self-drawn window chrome (PhotoCraft-style): borderless window with a
//! custom title bar (drag, minimize, maximize/restore, close) and resize
//! handles. All actions go through egui ViewportCommands.

use egui::viewport::{ResizeDirection, ViewportCommand};
use egui::{Align2, Color32, FontId, Rect, Sense, Vec2};

use crate::actions::CheckableState;

/// Draw the custom title bar at the very top of the window.
pub fn title_bar(ui: &mut egui::Ui, title: &str, state: &mut CheckableState) {
    let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    let ctx = ui.ctx().clone();
    egui::Panel::top("title-bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            let buttons_width = 78.0;
            let title_width = 100.0;
            let (drag_rect, drag_response) =
                ui.allocate_exact_size(Vec2::new(title_width, 24.0), Sense::click_and_drag());
            ui.painter().text(
                drag_rect.min + Vec2::new(8.0, drag_rect.height() / 2.0),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(13.0),
                Color32::from_gray(220),
            );
            if drag_response.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            if drag_response.double_clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            // Menu bar lives inside the title bar (PhotoCraft-style).
            crate::ui::chrome::menu_bar_inline(state, ui);
            // Push window buttons to the right edge.
            let spacer = (ui.available_width() - buttons_width).max(0.0);
            ui.add_space(spacer);
            if ui.small_button("−").on_hover_text("Minimize").clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            let max_label = if maximized { "❐" } else { "□" };
            if ui
                .small_button(max_label)
                .on_hover_text(if maximized { "Restore" } else { "Maximize" })
                .clicked()
            {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            if ui.small_button("×").on_hover_text("Close").clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        });
    });
}

/// Thin draggable strips around the window edges so a borderless window is
/// still resizable. Corners are registered last (higher interaction priority).
pub fn resize_handles(ui: &mut egui::Ui) {
    let rect = ui.max_rect();
    let t = 6.0;
    let zones: [(Rect, ResizeDirection); 8] = [
        (Rect::from_min_size(rect.min, Vec2::new(rect.width(), t)), ResizeDirection::North),
        (Rect::from_min_size(rect.min + Vec2::new(0.0, rect.height() - t), Vec2::new(rect.width(), t)), ResizeDirection::South),
        (Rect::from_min_size(rect.min, Vec2::new(t, rect.height())), ResizeDirection::West),
        (Rect::from_min_size(rect.min + Vec2::new(rect.width() - t, 0.0), Vec2::new(t, rect.height())), ResizeDirection::East),
        (Rect::from_min_size(rect.min, Vec2::new(18.0, 18.0)), ResizeDirection::NorthWest),
        (Rect::from_min_size(rect.min + Vec2::new(rect.width() - 18.0, 0.0), Vec2::new(18.0, 18.0)), ResizeDirection::NorthEast),
        (Rect::from_min_size(rect.min + Vec2::new(0.0, rect.height() - 18.0), Vec2::new(18.0, 18.0)), ResizeDirection::SouthWest),
        (Rect::from_min_size(rect.max - Vec2::new(18.0, 18.0), Vec2::new(18.0, 18.0)), ResizeDirection::SouthEast),
    ];
    for (index, (zone, direction)) in zones.into_iter().enumerate() {
        let response = ui.interact(zone, ui.id().with(("resize", index)), Sense::drag());
        if response.drag_started() {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}
