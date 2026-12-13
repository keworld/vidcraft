//! Self-drawn window chrome (PhotoCraft-style): borderless window with a
//! custom title bar (drag, minimize, maximize/restore, close) and resize
//! handles. All actions go through egui ViewportCommands.
//!
//! Composition follows PhotoCraft's title bar: brand mark, then the menus,
//! then the document title. Caption buttons sit flush in the top-right
//! corner; the free space between drags the window and a double-click
//! maximizes it.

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
    title: &str,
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
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let (brand_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                    icons::draw_app_icon(
                        ui,
                        Rect::from_center_size(brand_rect.center(), Vec2::splat(18.0)),
                    );
                    // Menu bar lives inside the title bar (PhotoCraft-style).
                    if show_menus {
                        crate::ui::chrome::menu_bar_inline(state, ui, settings)
                    } else {
                        Vec::new()
                    }
                },
            )
            .inner;
        interactive.extend(menus.iter().copied());

        // Document title after the menus, as in PhotoCraft's title bar.
        let title_x = menus
            .last()
            .map_or(row_rect.min.x + 32.0, |rect| rect.max.x + 10.0);
        if title_x < row_rect.max.x - caption_width - 40.0 {
            ui.painter().text(
                egui::pos2(title_x, row_rect.center().y),
                egui::Align2::LEFT_CENTER,
                title,
                crate::fonts::medium(13.0),
                tokens.text,
            );
        }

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
