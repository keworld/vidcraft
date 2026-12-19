//! Self-drawn window chrome (PhotoCraft-style): borderless window with a
//! custom title bar (drag, minimize, maximize/restore, close) and resize
//! handles. All actions go through egui ViewportCommands.
//!
//! Composition follows PhotoCraft's title bar: brand mark, then the menus.
//! Caption buttons sit flush in the top-right corner; the free space between
//! drags the window and a double-click maximizes it.

use egui::viewport::{ResizeDirection, ViewportCommand};
use std::time::{Duration, Instant};

use egui::{Rect, Sense, Vec2};

use crate::actions::CheckableState;
use crate::settings::Settings;
use crate::theme::Tokens;
use crate::ui::icons;

/// Persistent title-bar interaction state (double-click detection).
#[derive(Debug, Default)]
pub struct TitleBarState {
    last_click: Option<(Instant, Vec2)>,
    /// Measured top-level menu widths, so the menu bar can move the menus
    /// that no longer fit into its overflow button (one frame behind).
    menu_widths: Vec<f32>,
}

/// Caption button size, flush in the corner.
const CAPTION: f32 = 26.0;

/// One caption button drawn with the SVG icon set; `danger` turns it red on
/// hover (PhotoCraft's Close button).
fn caption_button(
    ui: &mut egui::Ui,
    icon: &str,
    tooltip: &str,
    tokens: &Tokens,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(CAPTION), Sense::click());
    let hovered = response.hovered() || response.has_focus();
    let is_close = icon == "x";
    if hovered {
        let fill = if is_close {
            tokens.danger.gamma_multiply(0.25)
        } else {
            tokens.hover
        };
        ui.painter().rect_filled(rect, 3.0, fill);
    }
    let color = if is_close && hovered {
        tokens.danger
    } else if hovered {
        tokens.text
    } else {
        tokens.text_dim
    };
    icons::draw_icon(ui, icon, rect.shrink(7.0), color);
    response.on_hover_text(tooltip)
}

/// Look and menu visibility of the title bar.
pub struct TitleBarStyle<'a> {
    pub tokens: &'a Tokens,
    pub show_menus: bool,
}

/// Draw the custom title bar at the very top of the window.
pub fn title_bar(
    ui: &mut egui::Ui,
    frame: &mut eframe::Frame,
    state: &mut CheckableState,
    bar_state: &mut TitleBarState,
    settings: &mut Settings,
    style: TitleBarStyle<'_>,
) {
    let TitleBarStyle { tokens, show_menus } = style;
    let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    let ctx = ui.ctx().clone();
    egui::Panel::top("title-bar").show(ui, |ui| {
        let bar_rect = ui.max_rect();
        let primary_pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
        let pointer = ui.input(|i| i.pointer.latest_pos());
        // Every widget on the bar records its rect; a press on one of them
        // belongs to that widget (menu open / button click), never to drag.
        let mut interactive: Vec<Rect> = Vec::new();

        let row_height = 26.0;
        let (row_rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), row_height),
            Sense::hover(),
        );
        let caption_width = CAPTION * 3.0;

        // Left group: brand mark then the menus. The menu bar fills its
        // scope, so the scope is limited to leave room for the title and
        // the caption buttons.
        let left_rect = Rect::from_min_max(
            row_rect.min,
            egui::pos2(row_rect.max.x - caption_width, row_rect.max.y),
        );
        let menus = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(left_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    // Space contract: the menus own [left edge..caption
                    // buttons] and nothing outside it - a narrow window
                    // clips them instead of drawing text under the caption
                    // buttons (whose background is transparent).
                    ui.set_clip_rect(left_rect);
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let (brand_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                    icons::draw_app_icon(
                        ui,
                        Rect::from_center_size(brand_rect.center(), Vec2::splat(18.0)),
                    );
                    // Menu bar lives inside the title bar (PhotoCraft-style).
                    if show_menus {
                        crate::ui::chrome::menu_bar_inline(
                            state,
                            ui,
                            settings,
                            &mut bar_state.menu_widths,
                        )
                    } else {
                        Vec::new()
                    }
                },
            )
            .inner;
        interactive.extend(menus.iter().copied());

        // Caption buttons, flush in the top-right corner.
        let caption_rect = Rect::from_min_max(
            egui::pos2(row_rect.max.x - caption_width, row_rect.min.y),
            row_rect.max,
        );
        let captions = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(caption_rect)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                |ui| {
                    let close = caption_button(ui, "x", "Close", tokens);
                    let maximize = caption_button(
                        ui,
                        if maximized { "copy" } else { "square" },
                        if maximized { "Restore" } else { "Maximize" },
                        tokens,
                    );
                    let minimize = caption_button(ui, "minus", "Minimize", tokens);
                    (minimize, maximize, close)
                },
            )
            .inner;
        if captions.2.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if captions.1.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        if captions.0.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        interactive.push(captions.0.rect);
        interactive.push(captions.1.rect);
        interactive.push(captions.2.rect);

        // Native drag (winit::Window::drag_window, as used by
        // PhotoCraft/VectorCraft) only from empty title-bar space.
        let on_empty_space = pointer.is_some_and(|pos| {
            bar_rect.contains(pos) && !interactive.iter().any(|rect| rect.contains(pos))
        });
        if primary_pressed && on_empty_space {
            let pos = pointer.unwrap();
            let now = Instant::now();
            // Double click on empty bar toggles maximize.
            if let Some((last, last_pos)) = bar_state.last_click {
                if now.duration_since(last) <= Duration::from_millis(400)
                    && (pos.to_vec2() - last_pos).length() <= 8.0
                {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                    bar_state.last_click = None;
                } else {
                    bar_state.last_click = Some((now, pos.to_vec2()));
                }
            } else {
                bar_state.last_click = Some((now, pos.to_vec2()));
            }
            if let Some(window) = frame.winit_window() {
                let _ = window.drag_window();
            } else {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }
    });
}

/// Thickness of the window-edge resize grip.
const RESIZE_EDGE: f32 = 6.0;
/// Size of the corner resize grips (they win over the edges).
const RESIZE_CORNER: f32 = 18.0;

/// Resize direction under `pos`, if it is on a window edge or corner.
///
/// Corners are checked first and are larger than the edge strips, so the
/// diagonal cursor wins near a corner.
pub fn resize_direction_at(rect: Rect, pos: egui::Pos2) -> Option<ResizeDirection> {
    if pos.x < rect.min.x || pos.x > rect.max.x || pos.y < rect.min.y || pos.y > rect.max.y {
        return None;
    }
    let left = pos.x - rect.min.x;
    let right = rect.max.x - pos.x;
    let top = pos.y - rect.min.y;
    let bottom = rect.max.y - pos.y;

    let at_left = left <= RESIZE_CORNER;
    let at_right = right <= RESIZE_CORNER;
    let at_top = top <= RESIZE_CORNER;
    let at_bottom = bottom <= RESIZE_CORNER;
    match (at_top, at_bottom, at_left, at_right) {
        (true, _, true, _) => return Some(ResizeDirection::NorthWest),
        (true, _, _, true) => return Some(ResizeDirection::NorthEast),
        (_, true, true, _) => return Some(ResizeDirection::SouthWest),
        (_, true, _, true) => return Some(ResizeDirection::SouthEast),
        _ => {}
    }

    match (top <= RESIZE_EDGE, bottom <= RESIZE_EDGE, left <= RESIZE_EDGE, right <= RESIZE_EDGE) {
        (true, _, _, _) => Some(ResizeDirection::North),
        (_, true, _, _) => Some(ResizeDirection::South),
        (_, _, true, _) => Some(ResizeDirection::West),
        (_, _, _, true) => Some(ResizeDirection::East),
        _ => None,
    }
}

/// Cursor icon for a resize direction.
pub fn cursor_for(direction: ResizeDirection) -> egui::CursorIcon {
    use egui::CursorIcon;
    match direction {
        ResizeDirection::North => CursorIcon::ResizeNorth,
        ResizeDirection::South => CursorIcon::ResizeSouth,
        ResizeDirection::East => CursorIcon::ResizeEast,
        ResizeDirection::West => CursorIcon::ResizeWest,
        ResizeDirection::NorthEast => CursorIcon::ResizeNorthEast,
        ResizeDirection::NorthWest => CursorIcon::ResizeNorthWest,
        ResizeDirection::SouthEast => CursorIcon::ResizeSouthEast,
        ResizeDirection::SouthWest => CursorIcon::ResizeSouthWest,
    }
}

/// Resize grips around the borderless window: show the matching resize cursor
/// and start a native resize on press. Raw pointer handling is used instead of
/// widget interaction so the video surface or a panel under the edge can never
/// swallow the press.
pub fn resize_handles(ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let rect = ctx.content_rect();
    let Some(pointer) = ctx.input(|input| input.pointer.hover_pos()) else {
        return;
    };
    let Some(direction) = resize_direction_at(rect, pointer) else {
        return;
    };
    ctx.set_cursor_icon(cursor_for(direction));
    if ctx.input(|input| input.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> Rect {
        Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))
    }

    #[test]
    fn corners_and_edges_map_to_resize_directions() {
        let rect = window();
        assert_eq!(
            resize_direction_at(rect, egui::pos2(1.0, 1.0)),
            Some(ResizeDirection::NorthWest)
        );
        assert_eq!(
            resize_direction_at(rect, egui::pos2(799.0, 599.0)),
            Some(ResizeDirection::SouthEast)
        );
        assert_eq!(
            resize_direction_at(rect, egui::pos2(799.0, 300.0)),
            Some(ResizeDirection::East)
        );
        assert_eq!(
            resize_direction_at(rect, egui::pos2(1.0, 300.0)),
            Some(ResizeDirection::West)
        );
        assert_eq!(
            resize_direction_at(rect, egui::pos2(400.0, 599.0)),
            Some(ResizeDirection::South)
        );
        assert_eq!(
            resize_direction_at(rect, egui::pos2(400.0, 1.0)),
            Some(ResizeDirection::North)
        );
        // Inside the window: no resize.
        assert_eq!(resize_direction_at(rect, egui::pos2(400.0, 300.0)), None);
        // Outside the window: no resize.
        assert_eq!(resize_direction_at(rect, egui::pos2(900.0, 300.0)), None);
    }

    #[test]
    fn cursor_matches_direction() {
        assert_eq!(
            cursor_for(ResizeDirection::SouthEast),
            egui::CursorIcon::ResizeSouthEast
        );
        assert_eq!(
            cursor_for(ResizeDirection::West),
            egui::CursorIcon::ResizeWest
        );
    }
}
