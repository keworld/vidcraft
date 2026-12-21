//! Tests for `src/ui/title_bar`.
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
