//! Tests for `src/ui/control_panel`.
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
    let br = overlay_rect(screen(), size, Placement::BottomRight, 12.0, Vec2::ZERO);
    assert_eq!(br.min, Pos2::new(688.0, 488.0));
    let tl = overlay_rect(screen(), size, Placement::TopLeft, 12.0, Vec2::ZERO);
    assert_eq!(tl.min, Pos2::new(12.0, 12.0));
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

/// Stacked and overlay must be the same control panel: same outer size,
/// same inner positions - only the alpha and the layer differ.
#[test]
fn stacked_and_overlay_contents_are_identical() {
    let size = Vec2::new(1000.0, 600.0);
    // Second frame: the first is egui's sizing pass.
    let run = |overlay: bool| -> Rect {
        let ctx = egui::Context::default();
        let mut label = Rect::NOTHING;
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| {
                    let mut contents = |ui: &mut egui::Ui| {
                        control_panel_ui(ui, Color32::BLACK, false, |ui| {
                            label = ui.label("controls").rect;
                        });
                    };
                    if overlay {
                        egui::Area::new(egui::Id::new("control-panel-overlay"))
                            .anchor(egui::Align2::LEFT_BOTTOM, Vec2::ZERO)
                            .show(ui.ctx(), |ui| {
                                ui.set_width(size.x);
                                contents(ui);
                            });
                    } else {
                        egui::Panel::bottom("control-panel")
                            .frame(egui::Frame::NONE)
                            .show_separator_line(false)
                            .show(ui, contents);
                    }
                },
            );
            output.textures_delta.clear();
        }
        label
    };
    let stacked = run(false);
    let overlay = run(true);
    assert_eq!(
        stacked, overlay,
        "stacked {stacked:?} vs overlay {overlay:?}"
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
    assert!(
        state
            .update(input(start + Duration::from_secs(5), outside))
            .hidden
    );

    // 30 px above the bottom: still hidden.
    let near = Pos2::new(500.0, screen().max.y - 30.0);
    assert!(
        state
            .update(input(start + Duration::from_secs(6), near))
            .hidden
    );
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
    assert!(
        state
            .update(input(start + Duration::from_secs(5), outside))
            .hidden
    );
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

use egui::Vec2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
    Center,
}

pub fn overlay_rect(
    screen: Rect,
    panel_size: Vec2,
    placement: Placement,
    padding: f32,
    offset: Vec2,
) -> Rect {
    let size = Vec2::new(
        panel_size.x.min(screen.width()),
        panel_size.y.min(screen.height()),
    );
    let origin = match placement {
        Placement::BottomLeft => Pos2::new(screen.min.x + padding, screen.max.y - padding - size.y),
        Placement::BottomRight => Pos2::new(
            screen.max.x - padding - size.x,
            screen.max.y - padding - size.y,
        ),
        Placement::TopLeft => Pos2::new(screen.min.x + padding, screen.min.y + padding),
        Placement::TopRight => Pos2::new(screen.max.x - padding - size.x, screen.min.y + padding),
        Placement::Center => Pos2::new(
            screen.center().x - size.x / 2.0,
            screen.center().y - size.y / 2.0,
        ),
    };
    let origin = origin + offset;
    Rect::from_min_size(origin, size)
}
