//! Control panel placement policy and autohide (port of OverlayGeometryPolicy,
//! ControlPanelSettings and OverlayAutohide). Pure policy logic is
//! unit-testable headless; `app.rs` owns the wiring.

use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect};
/// How far from the bottom edge the cursor reveals a hidden panel.
pub const REVEAL_BAND: f32 = 20.0;

/// The effective placement used for geometry and visibility. `Auto` resolves to
/// one of these (windowed: Stacked, fullscreen: Overlay).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementMode {
    Stacked,
    Overlay,
}

/// Resolve the stored preference (`auto`/`stacked`/`overlay`) plus fullscreen
/// into the effective mode. Fullscreen always overlays the video.
pub fn resolve_mode(preference: &str, fullscreen: bool) -> PlacementMode {
    if fullscreen {
        return PlacementMode::Overlay;
    }
    if preference.trim().eq_ignore_ascii_case("overlay") {
        PlacementMode::Overlay
    } else {
        // "stacked", "auto" and unknown values all stack while windowed.
        PlacementMode::Stacked
    }
}

/// Effective autohide: the stored preference, forced on in fullscreen. The
/// stored value is never overwritten, so leaving fullscreen restores it.
pub fn effective_autohide(stored: bool, fullscreen: bool) -> bool {
    stored || fullscreen
}

/// Opacity is clamped to [0, 1].
pub fn clamp_opacity(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// Background colour of the panel: overlay keeps the base colour but with the
/// configured alpha; stacked is always fully opaque.
pub fn panel_background(base: Color32, mode: PlacementMode, opacity: f32) -> Color32 {
    match mode {
        PlacementMode::Stacked => base,
        PlacementMode::Overlay => {
            let alpha = (clamp_opacity(opacity) * 255.0).round() as u8;
            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha)
        }
    }
}

/// Everything the autohide state machine reads this frame.
#[derive(Debug, Clone, Copy)]
pub struct AutohideInput {
    pub now: Instant,
    pub pointer: Option<Pos2>,
    /// Rect of the panel as drawn last frame (None before the first draw).
    pub panel_rect: Option<Rect>,
    /// Effective autohide: stored preference, or forced on in fullscreen.
    pub autohide: bool,
    pub timeout: Duration,
    pub playing: bool,
    /// Pointer pressed, dialog/menu open, or a widget being dragged.
    pub interaction_blocked: bool,
    pub window_rect: Rect,
}

/// What the app should do with the panel this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlPanelDecision {
    pub hidden: bool,
    /// Ask egui to repaint when the hide timeout elapses.
    pub request_repaint_after: Option<Duration>,
}

/// Autohide/reveal state. Hiding is allowed only while playing, outside the
/// panel, with autohide enabled and no interaction in progress.
#[derive(Debug, Clone, Default)]
pub struct ControlPanelState {
    hidden: bool,
    outside_since: Option<Instant>,
    last_panel_rect: Option<Rect>,
    was_in_reveal_band: bool,
}

impl ControlPanelState {
    pub fn last_panel_rect(&self) -> Option<Rect> {
        self.last_panel_rect
    }

    /// Remember the panel rect of this frame for the next hit test.
    pub fn set_panel_rect(&mut self, rect: Rect) {
        self.last_panel_rect = Some(rect);
    }

    pub fn update(&mut self, input: AutohideInput) -> ControlPanelDecision {
        // Edge-triggered reveal: entering the band counts, staying in it does
        // not (otherwise hiding while the cursor is already there would
        // immediately reveal and flicker).
        let in_band = input
            .pointer
            .is_some_and(|pointer| pointer.y >= input.window_rect.max.y - REVEAL_BAND);
        let entered_band = in_band && !self.was_in_reveal_band;
        self.was_in_reveal_band = in_band;
        if self.hidden && entered_band {
            self.hidden = false;
            self.outside_since = None;
        }

        let autohide_active = input.autohide && !input.timeout.is_zero();
        if !autohide_active || !input.playing {
            // Paused/stopped or disabled: the panel stays visible.
            self.hidden = false;
            self.outside_since = None;
            return ControlPanelDecision {
                hidden: false,
                request_repaint_after: None,
            };
        }
        if input.interaction_blocked {
            // Dragging, menu or dialog open: never hide, but do not reveal a
            // hidden panel either (a click on the video must not pop it up).
            self.outside_since = None;
            return ControlPanelDecision {
                hidden: self.hidden,
                request_repaint_after: None,
            };
        }
        if self.hidden {
            return ControlPanelDecision {
                hidden: true,
                request_repaint_after: None,
            };
        }
        // A missing pointer (cursor left the window) counts as outside.
        let inside = match (input.pointer, input.panel_rect) {
            (Some(pointer), Some(rect)) => rect.contains(pointer),
            _ => false,
        };
        if inside {
            self.outside_since = None;
            return ControlPanelDecision {
                hidden: false,
                request_repaint_after: None,
            };
        }
        let since = *self.outside_since.get_or_insert(input.now);
        let elapsed = input.now.saturating_duration_since(since);
        if elapsed >= input.timeout {
            self.hidden = true;
            self.outside_since = None;
            return ControlPanelDecision {
                hidden: true,
                request_repaint_after: None,
            };
        }
        ControlPanelDecision {
            hidden: false,
            request_repaint_after: Some(input.timeout.saturating_sub(elapsed)),
        }
    }
}

/// Draw the control panel contents. `background` already carries the mode's
/// alpha (overlay) or is fully opaque (stacked). The seek bar is composed first
/// (above), then transport controls.
pub fn control_panel_ui(
    ui: &mut egui::Ui,
    background: Color32,
    advanced_visible: bool,
    contents: impl FnOnce(&mut egui::Ui),
) {
    // Padding keeps the controls comfortably away from the panel edges.
    let frame = egui::Frame::NONE
        .fill(background)
        .inner_margin(egui::Margin {
            left: 10,
            right: 10,
            top: 6,
            bottom: 10,
        });
    frame.show(ui, |ui| {
        if advanced_visible {
            ui.label("Advanced controls");
        }
        contents(ui);
    });
}

#[cfg(test)]
#[path = "../tests/ui/control_panel.rs"]
mod tests;
