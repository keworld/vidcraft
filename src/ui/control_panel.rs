//! Control panel placement policy and autohide (port of OverlayGeometryPolicy
//! + ControlPanelSettings). Pure policy logic is unit-testable headless.

use std::time::{Duration, Instant};

use egui::{Pos2, Rect, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
    Center,
}

/// Opacity is clamped to [0, 1].
pub fn clamp_opacity(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// Compute the overlay rect inside `screen` with `padding` and an offset.
pub fn overlay_rect(
    screen: Rect,
    panel_size: Vec2,
    placement: Placement,
    padding: f32,
    offset: Vec2,
) -> Rect {
    let size = Vec2::new(panel_size.x.min(screen.width()), panel_size.y.min(screen.height()));
    let origin = match placement {
        Placement::BottomLeft => Pos2::new(screen.min.x + padding, screen.max.y - padding - size.y),
        Placement::BottomRight => Pos2::new(screen.max.x - padding - size.x, screen.max.y - padding - size.y),
        Placement::TopLeft => Pos2::new(screen.min.x + padding, screen.min.y + padding),
        Placement::TopRight => Pos2::new(screen.max.x - padding - size.x, screen.min.y + padding),
        Placement::Center => Pos2::new(screen.center().x - size.x / 2.0, screen.center().y - size.y / 2.0),
    };
    let origin = origin + offset;
    Rect::from_min_size(origin, size)
}

/// An overlay autohides after `timeout` without interaction; a zero timeout
/// disables autohide.
pub fn should_autohide(last_interaction: Instant, now: Instant, timeout: Duration) -> bool {
    !timeout.is_zero() && now.duration_since(last_interaction) >= timeout
}

/// Draw the control panel contents inside a bottom panel. The seek bar is
/// composed first (above), then transport controls.
pub fn control_panel_ui(
    ui: &mut egui::Ui,
    opacity: f32,
    advanced_visible: bool,
    contents: impl FnOnce(&mut egui::Ui),
) {
    // Padding keeps the controls comfortably away from the panel edges.
    let frame = egui::Frame::NONE.inner_margin(egui::Margin {
        left: 10,
        right: 10,
        top: 6,
        bottom: 10,
    });
    frame.show(ui, |ui| {
        ui.set_opacity(clamp_opacity(opacity));
        if advanced_visible {
            ui.label("Advanced controls");
        }
        contents(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))
    }

    #[test]
    fn opacity_is_clamped() {
        assert_eq!(clamp_opacity(-0.5), 0.0);
        assert_eq!(clamp_opacity(0.5), 0.5);
        assert_eq!(clamp_opacity(2.0), 1.0);
    }

    #[test]
    fn overlay_placement() {
        let size = Vec2::new(300.0, 100.0);
        let bl = overlay_rect(screen(), size, Placement::BottomLeft, 12.0, Vec2::ZERO);
        assert_eq!(bl.min, Pos2::new(12.0, 488.0));
        let tr = overlay_rect(screen(), size, Placement::TopRight, 12.0, Vec2::ZERO);
        assert_eq!(tr.min, Pos2::new(688.0, 12.0));
        let center = overlay_rect(screen(), size, Placement::Center, 0.0, Vec2::ZERO);
        assert_eq!(center.center(), screen().center());
    }

    #[test]
    fn autohide_policy() {
        let start = Instant::now();
        assert!(!should_autohide(start, start + Duration::from_secs(1), Duration::ZERO));
        assert!(!should_autohide(start, start + Duration::from_secs(1), Duration::from_secs(3)));
        assert!(should_autohide(start, start + Duration::from_secs(3), Duration::from_secs(3)));
    }
}
