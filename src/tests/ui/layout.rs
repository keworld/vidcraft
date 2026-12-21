//! Tests for `src/ui/layout`.
use super::*;

fn region(width: f32) -> Rect {
    Rect::from_min_size(egui::pos2(0.0, 60.0), Vec2::new(width, 500.0))
}

fn input(width: f32, requested: f32, collapsed: bool) -> LayoutInput {
    LayoutInput {
        region: region(width),
        playlist: PlaylistInput {
            visible: true,
            collapsed,
            min_width: 212.0,
            requested_width: requested,
        },
        video_min: VIDEO_MIN_SIZE,
    }
}

#[test]
fn a_narrow_request_never_shrinks_below_the_playlist_minimum() {
    let plan = plan(input(1000.0, 100.0, false));
    assert_eq!(plan.playlist, PlaylistState::Expanded);
    assert_eq!(plan.playlist_taken, 212.0);
    assert_eq!(plan.content.width(), 1000.0 - 212.0);
}

#[test]
fn the_drag_stops_before_the_video_floor() {
    let plan = plan(input(1000.0, 5000.0, false));
    assert_eq!(plan.playlist, PlaylistState::Expanded);
    assert_eq!(plan.playlist_width.max, 1000.0 - VIDEO_MIN_SIZE.x - GUARD);
    assert_eq!(plan.playlist_taken, plan.playlist_width.max);
    assert_eq!(plan.content.width(), VIDEO_MIN_SIZE.x + GUARD);
}

#[test]
fn a_saved_width_is_restored_inside_the_range() {
    let plan = plan(input(1000.0, 300.0, false));
    assert_eq!(plan.playlist_taken, 300.0);
}

#[test]
fn the_playlist_collapses_to_a_floating_toggle_when_it_cannot_fit() {
    // Expanded min 212 + video 200 + guard does not fit in 400: collapse.
    let collapsed = plan(input(400.0, 300.0, false));
    assert_eq!(collapsed.playlist, PlaylistState::Collapsed);
    // Collapsed takes no space: the content column keeps the whole width.
    assert_eq!(collapsed.playlist_taken, 0.0);
    assert_eq!(collapsed.content.width(), 400.0);
    assert!(!collapsed.degraded);
    // Even at the video floor the toggle still fits (it floats).
    let tiny = plan(input(200.0, 300.0, false));
    assert_eq!(tiny.playlist, PlaylistState::Collapsed);
    assert_eq!(tiny.content.width(), 200.0);
    assert!(!tiny.degraded);
}

#[test]
fn an_already_collapsed_or_hidden_playlist_is_left_alone() {
    let collapsed = plan(input(1000.0, 300.0, true));
    assert_eq!(collapsed.playlist, PlaylistState::Collapsed);
    assert_eq!(collapsed.playlist_taken, 0.0);
    let mut hidden_input = input(1000.0, 300.0, false);
    hidden_input.playlist.visible = false;
    assert_eq!(plan(hidden_input).playlist, PlaylistState::Hidden);
}

/// The real egui panel, fed by the plan, allocates exactly the planned
/// content column - at every window width, however hard the dock is
/// dragged. This is the integration check of the contract.
#[test]
fn egui_panels_allocate_the_planned_content_column() {
    for window_width in [320.0, 400.0, 623.0, 1000.0, 1920.0] {
        for requested in [100.0, 400.0, 5000.0] {
            // Fresh context per run: PanelState is remembered per id.
            let ctx = egui::Context::default();
            let input = input(window_width, requested, false);
            let plan = plan(input);
            let mut remaining = Rect::NOTHING;
            for _ in 0..2 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(window_width, 600.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        match plan.playlist {
                            // Collapsed draws only a floating toggle: no
                            // panel, no reserved space.
                            PlaylistState::Hidden | PlaylistState::Collapsed => {}
                            PlaylistState::Expanded => {
                                egui::Panel::right("playlist")
                                    .default_size(
                                        plan.playlist_width.clamp(input.playlist.requested_width),
                                    )
                                    .min_size(plan.playlist_width.min)
                                    .max_size(plan.playlist_width.max)
                                    .resizable(true)
                                    .show(ui, |ui| {
                                        // A resizable panel needs its content to
                                        // use the available space (egui contract).
                                        ui.take_available_space();
                                    });
                            }
                        }
                        remaining = ui.available_rect_before_wrap();
                    },
                );
                output.textures_delta.clear();
            }
            assert!(
                (remaining.width() - plan.content.width()).abs() <= 1.0,
                "window={window_width} requested={requested}: remaining={remaining:?} planned={:?}",
                plan.content
            );
        }
    }
}

#[test]
fn the_content_column_never_overlaps_the_playlist_at_any_window_width() {
    for width in (0..=2400).step_by(5) {
        for requested in [0.0, 100.0, 212.0, 400.0, 900.0, 5000.0] {
            for collapsed in [false, true] {
                let input = input(width as f32, requested, collapsed);
                let plan = plan(input);
                assert!(
                    plan.is_consistent(&input),
                    "width={width} requested={requested} collapsed={collapsed} plan={plan:?}"
                );
                // The floor is kept whenever the window can hold it.
                if width as f32 >= VIDEO_MIN_SIZE.x + GUARD {
                    assert!(
                        !plan.degraded,
                        "width={width} plan={plan:?} should not be degraded"
                    );
                }
            }
        }
    }
}
