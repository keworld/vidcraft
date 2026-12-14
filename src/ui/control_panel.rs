//! Control panel placement policy and autohide (port of OverlayGeometryPolicy,
//! ControlPanelSettings and OverlayAutohide). Pure policy logic is
//! unit-testable headless; `app.rs` owns the wiring.

use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect, Vec2};

/// How far from the bottom edge the cursor reveals a hidden panel.
pub const REVEAL_BAND: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
    Center,
}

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

/// Everything the focus-follows-pointer policy reads this frame.
#[derive(Debug, Clone, Copy)]
pub struct FocusInput {
    /// The pointer is inside the control panel.
    pub pointer_in_panel: bool,
    /// The pointer is over the seek bar itself.
    pub hovering_track: bool,
    /// Tab was pressed: keyboard navigation owns the focus.
    pub keyboard_navigation: bool,
    /// A text edit wants the keyboard: never steal it.
    pub text_input: bool,
    /// Widget that currently owns the keyboard focus.
    pub focused: Option<egui::Id>,
    /// The seek bar's widget id (the panel's keyboard target).
    pub track: Option<egui::Id>,
}

/// What the app should do with the keyboard focus this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelFocusAction {
    None,
    Focus(egui::Id),
    Surrender(egui::Id),
}

/// Focus-follows-pointer policy for the control panel: hovering the panel
/// takes the keyboard focus; leaving gives back only that hover focus, never a
/// focus obtained with Tab or a click.
#[derive(Debug, Default, Clone, Copy)]
pub struct PanelFocus {
    hover_focused: bool,
}

impl PanelFocus {
    pub fn update(&mut self, input: FocusInput) -> PanelFocusAction {
        if input.keyboard_navigation {
            self.hover_focused = false;
        }
        let Some(track) = input.track else {
            return PanelFocusAction::None;
        };
        // Hovering the panel is enough when nothing owns the focus; hovering
        // the bar itself may also take it from another widget.
        let can_take = input.pointer_in_panel
            && input.focused != Some(track)
            && !input.text_input
            && (input.hovering_track || input.focused.is_none());
        if can_take {
            self.hover_focused = true;
            return PanelFocusAction::Focus(track);
        }
        if !input.pointer_in_panel && self.hover_focused {
            self.hover_focused = false;
            if input.focused == Some(track) {
                return PanelFocusAction::Surrender(track);
            }
        }
        PanelFocusAction::None
    }

    /// Forget the hover focus (the pointer state was reset, e.g. after a
    /// native window move).
    pub fn reset(&mut self) {
        self.hover_focused = false;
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
mod tests {
    use super::*;

    fn screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))
    }

    fn panel() -> Rect {
        Rect::from_min_size(Pos2::new(0.0, 520.0), Vec2::new(1000.0, 80.0))
    }

    fn input(now: Instant, pointer: Pos2) -> AutohideInput {
        AutohideInput {
            now,
            pointer: Some(pointer),
            panel_rect: Some(panel()),
            autohide: true,
            timeout: Duration::from_secs(5),
            playing: true,
            interaction_blocked: false,
            window_rect: screen(),
        }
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
    fn full_width_overlay_stays_inside_the_video_rect() {
        let video = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1000.0, 500.0));
        let rect = overlay_rect(
            video,
            Vec2::new(video.width(), 80.0),
            Placement::BottomLeft,
            0.0,
            Vec2::ZERO,
        );
        assert!(video.contains_rect(rect));
        assert_eq!(rect.width(), video.width());
        assert_eq!(rect.max.y, video.max.y);
    }

    #[test]
    fn placement_preference_resolves_per_mode() {
        assert_eq!(resolve_mode("overlay", false), PlacementMode::Overlay);
        assert_eq!(resolve_mode("stacked", false), PlacementMode::Stacked);
        assert_eq!(resolve_mode("auto", false), PlacementMode::Stacked);
        assert_eq!(resolve_mode("bogus", false), PlacementMode::Stacked);
        // Fullscreen always overlays, whatever the stored preference.
        for preference in ["auto", "stacked", "overlay"] {
            assert_eq!(resolve_mode(preference, true), PlacementMode::Overlay);
        }
    }

    #[test]
    fn fullscreen_forces_autohide_without_touching_the_stored_preference() {
        assert!(!effective_autohide(false, false));
        assert!(effective_autohide(true, false));
        assert!(effective_autohide(false, true));
        assert!(effective_autohide(true, true));
    }

    #[test]
    fn hiding_the_stacked_panel_lets_the_video_grow() {
        let video_height = |hidden: bool| -> f32 {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                screen_rect: Some(screen()),
                ..Default::default()
            };
            let mut height = 0.0;
            let mut output = ctx.run_ui(input, |ui| {
                if !hidden {
                    egui::Panel::bottom("control-panel")
                        .exact_size(80.0)
                        .show(ui, |ui| {
                            ui.label("controls");
                        });
                }
                let central = egui::CentralPanel::default().show(ui, |ui| {
                    ui.label("video");
                });
                height = central.response.rect.height();
            });
            output.textures_delta.clear();
            height
        };
        let visible = video_height(false);
        let hidden = video_height(true);
        assert!(
            (hidden - visible - 80.0).abs() < 0.5,
            "hidden={hidden} visible={visible}"
        );
    }

    #[test]
    fn panel_background_is_opaque_when_stacked_and_uses_alpha_when_overlaid() {
        let base = Color32::from_rgb(50, 60, 70);
        assert_eq!(panel_background(base, PlacementMode::Stacked, 0.2), base);
        let overlay = panel_background(base, PlacementMode::Overlay, 0.85);
        let [r, g, b, a] = overlay.to_srgba_unmultiplied();
        assert_eq!(a, 217);
        // Rounding through premultiplied storage may shift a channel by one.
        assert!((i32::from(r) - 50).abs() <= 1);
        assert!((i32::from(g) - 60).abs() <= 1);
        assert!((i32::from(b) - 70).abs() <= 1);
        assert_eq!(panel_background(base, PlacementMode::Overlay, 2.0).a(), 255);
        assert_eq!(panel_background(base, PlacementMode::Overlay, -1.0).a(), 0);
    }

    #[test]
    fn hides_only_after_the_timeout_outside_the_panel() {
        let start = Instant::now();
        let mut state = ControlPanelState::default();
        let outside = Pos2::new(500.0, 200.0);
        let first = state.update(input(start, outside));
        assert!(!first.hidden);
        assert!(first.request_repaint_after.is_some());
        let almost = state.update(input(start + Duration::from_millis(4900), outside));
        assert!(!almost.hidden);
        assert_eq!(
            almost.request_repaint_after,
            Some(Duration::from_millis(100))
        );
        let expired = state.update(input(start + Duration::from_secs(5), outside));
        assert!(expired.hidden);
        assert_eq!(expired.request_repaint_after, None);
    }

    #[test]
    fn pointer_inside_the_panel_never_hides_it() {
        let start = Instant::now();
        let mut state = ControlPanelState::default();
        let inside = panel().center();
        let decision = state.update(input(start, inside));
        assert!(!decision.hidden);
        let later = state.update(input(start + Duration::from_secs(60), inside));
        assert!(!later.hidden);
        assert_eq!(later.request_repaint_after, None);
    }

    #[test]
    fn paused_stopped_disabled_or_interacting_keeps_the_panel_visible() {
        let start = Instant::now();
        let outside = Pos2::new(500.0, 200.0);
        for mutate in [
            |i: &mut AutohideInput| i.playing = false,
            |i: &mut AutohideInput| i.autohide = false,
            |i: &mut AutohideInput| i.timeout = Duration::ZERO,
            |i: &mut AutohideInput| i.interaction_blocked = true,
        ] {
            let mut state = ControlPanelState::default();
            let mut first = input(start, outside);
            mutate(&mut first);
            assert!(!state.update(first).hidden);
            let mut later = input(start + Duration::from_secs(60), outside);
            mutate(&mut later);
            assert!(!state.update(later).hidden);
        }
    }

    #[test]
    fn hides_then_reveals_only_in_the_bottom_band() {
        let start = Instant::now();
        let mut state = ControlPanelState::default();
        let outside = Pos2::new(500.0, 200.0);
        state.update(input(start, outside));
        assert!(state.update(input(start + Duration::from_secs(5), outside)).hidden);

        // 30 px above the bottom: still hidden.
        let near = Pos2::new(500.0, screen().max.y - 30.0);
        assert!(state.update(input(start + Duration::from_secs(6), near)).hidden);
        // 19 px above the bottom: revealed.
        let band = Pos2::new(500.0, screen().max.y - 19.0);
        let revealed = state.update(input(start + Duration::from_secs(6), band));
        assert!(!revealed.hidden);
    }

    #[test]
    fn hiding_ends_when_playback_pauses() {
        let start = Instant::now();
        let mut state = ControlPanelState::default();
        let outside = Pos2::new(500.0, 200.0);
        state.update(input(start, outside));
        assert!(state.update(input(start + Duration::from_secs(5), outside)).hidden);
        let mut paused = input(start + Duration::from_secs(6), outside);
        paused.playing = false;
        assert!(!state.update(paused).hidden);
    }

    #[test]
    fn interaction_blocks_hiding_but_never_reveals() {
        let start = Instant::now();
        let outside = Pos2::new(500.0, 200.0);
        // Visible + blocked: never hides, however long it lasts.
        let mut visible = ControlPanelState::default();
        for seconds in [0, 5, 10] {
            let mut blocked = input(start + Duration::from_secs(seconds), outside);
            blocked.interaction_blocked = true;
            assert!(!visible.update(blocked).hidden);
        }
        // Hidden + blocked: a click on the video does not pop the panel up.
        let mut hidden = ControlPanelState::default();
        hidden.update(input(start, outside));
        assert!(
            hidden
                .update(input(start + Duration::from_secs(5), outside))
                .hidden
        );
        let mut blocked = input(start + Duration::from_secs(6), outside);
        blocked.interaction_blocked = true;
        assert!(hidden.update(blocked).hidden);
    }

    #[test]
    fn staying_in_the_reveal_band_does_not_flicker() {
        let start = Instant::now();
        let mut state = ControlPanelState::default();
        let band = Pos2::new(500.0, screen().max.y - 10.0);
        // Stacked: the panel ends above the status bar, the band is below it.
        let mut in_band = input(start, band);
        in_band.panel_rect = Some(Rect::from_min_size(
            Pos2::new(0.0, 500.0),
            Vec2::new(1000.0, 70.0),
        ));
        in_band.window_rect = screen();
        state.update(in_band);
        assert!(!state.update(in_band).hidden);
        let mut expired = in_band;
        expired.now = start + Duration::from_secs(5);
        assert!(state.update(expired).hidden);
        // Still in the same band position: no immediate re-reveal.
        assert!(state.update(expired).hidden);
        // Leaving the band and entering it again reveals.
        let mut away = expired;
        away.pointer = Some(Pos2::new(500.0, 300.0));
        state.update(away);
        assert!(!state.update(expired).hidden);
    }

    #[test]
    fn a_missing_pointer_counts_as_outside() {
        let start = Instant::now();
        let mut state = ControlPanelState::default();
        let mut no_pointer = input(start, Pos2::ZERO);
        no_pointer.pointer = None;
        assert!(!state.update(no_pointer).hidden);
        no_pointer.now = start + Duration::from_secs(5);
        assert!(state.update(no_pointer).hidden);
    }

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
}
