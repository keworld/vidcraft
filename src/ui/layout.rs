//! Layout Space Contract: the single place that decides how the window is
//! shared between the dock regions (playlist, control panel, video).
//!
//! Policy (the invariants every plan must satisfy):
//! - Non-overlap: a region only ever gets space another region gave up.
//! - Min-content: the video keeps [`VIDEO_MIN_SIZE`] before the playlist may
//!   grow; when the window cannot fit the playlist at its own minimum, the
//!   playlist degrades (expanded -> collapsed strip -> hidden) instead of
//!   squeezing its neighbours below their floor.
//! - Drag is a request: the separator asks for a width, the plan clamps it.
//!
//! The plan is pure (no egui state) so the whole matrix of window sizes and
//! dock states is unit-testable headless.

use egui::{Rect, Vec2};

/// Guard band kept between two dock regions so their rects never touch.
pub const GUARD: f32 = 1.0;

/// Width of the collapsed playlist strip (expand button only).
pub const PLAYLIST_COLLAPSED_WIDTH: f32 = 30.0;

/// Floor of the video surface: the picture stays usable and the control panel
/// (which overlays it in Overlay placement) keeps room for its wrapped rows.
pub const VIDEO_MIN_SIZE: Vec2 = Vec2::new(200.0, 112.0);

/// Smallest window the app is allowed to reach (enforced at the viewport).
/// Below this the layout can no longer honour every region's floor.
pub const MIN_WINDOW_SIZE: Vec2 = Vec2::new(320.0, 240.0);

/// Inclusive size range of a resizable region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SizeRange {
    pub min: f32,
    pub max: f32,
}

impl SizeRange {
    pub const fn new(min: f32, max: f32) -> Self {
        Self { min, max }
    }

    /// Clamp a requested size into the range (`max` wins when it is below
    /// `min`, i.e. the region cannot honour its own minimum).
    pub fn clamp(&self, value: f32) -> f32 {
        value.max(self.min).min(self.max.max(self.min))
    }
}

/// What the playlist dock asks for this frame.
#[derive(Debug, Clone, Copy)]
pub struct PlaylistInput {
    /// The user wants the dock visible (View > Playlist).
    pub visible: bool,
    /// The user collapsed it to the strip.
    pub collapsed: bool,
    /// Outer minimum width of the expanded dock (measured content + margins).
    pub min_width: f32,
    /// Width the user asked for (persisted or dragged).
    pub requested_width: f32,
}

/// Everything the plan reads.
#[derive(Debug, Clone, Copy)]
pub struct LayoutInput {
    /// Window area available to the dock regions (below the title bar and
    /// toolbars, above nothing - the whole rest of the window).
    pub region: Rect,
    pub playlist: PlaylistInput,
    /// Video floor (policy, default [`VIDEO_MIN_SIZE`]).
    pub video_min: Vec2,
}

/// The dock state the plan resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistState {
    Hidden,
    Collapsed,
    Expanded,
}

/// The resolved layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutPlan {
    pub playlist: PlaylistState,
    /// Allowed outer width range when `playlist == Expanded`.
    pub playlist_width: SizeRange,
    /// Width the playlist actually takes this frame.
    pub playlist_taken: f32,
    /// What remains for the control panel and the video. Its right edge is
    /// the playlist's left edge (or the window's right edge when hidden).
    pub content: Rect,
    /// True when the region cannot fit every floor (window too small): the
    /// plan still never overlaps, it just cannot keep `video_min`.
    pub degraded: bool,
}

/// Resolve the dock layout for one frame.
///
/// The playlist is the only horizontally resizable dock, so it is the only
/// region that can steal width from the video/control column:
/// `playlist_max = region - video_min.x - GUARD`.
pub fn plan(input: LayoutInput) -> LayoutPlan {
    let region = input.region;
    let region_w = region.width().max(0.0);
    let video_min = input.video_min.max(Vec2::ZERO);
    let reserved = video_min.x;
    let expanded_min = input.playlist.min_width.max(0.0);

    let mut state = if input.playlist.visible {
        if input.playlist.collapsed {
            PlaylistState::Collapsed
        } else {
            PlaylistState::Expanded
        }
    } else {
        PlaylistState::Hidden
    };
    let mut width_range = SizeRange::new(expanded_min, expanded_min);
    match state {
        PlaylistState::Expanded => {
            let max = (region_w - reserved - GUARD).max(0.0);
            if max >= expanded_min {
                width_range = SizeRange::new(expanded_min, max);
            } else if PLAYLIST_COLLAPSED_WIDTH + reserved + GUARD <= region_w {
                // The expanded dock cannot keep its own minimum: degrade to
                // the strip before touching the video floor.
                state = PlaylistState::Collapsed;
            } else {
                // Even the strip would push the video below its floor: hide.
                state = PlaylistState::Hidden;
            }
        }
        PlaylistState::Collapsed => {
            if PLAYLIST_COLLAPSED_WIDTH + reserved + GUARD > region_w {
                state = PlaylistState::Hidden;
            }
        }
        PlaylistState::Hidden => {}
    }

    let playlist_taken = match state {
        PlaylistState::Hidden => 0.0,
        PlaylistState::Collapsed => PLAYLIST_COLLAPSED_WIDTH.min(region_w),
        PlaylistState::Expanded => width_range.clamp(input.playlist.requested_width),
    };
    let content_width = (region_w - playlist_taken).max(0.0);
    let content = Rect::from_min_max(
        region.min,
        egui::pos2(region.min.x + content_width, region.max.y),
    );
    LayoutPlan {
        playlist: state,
        playlist_width: width_range,
        playlist_taken,
        content,
        degraded: content_width < reserved,
    }
}

/// Id of egui's resize handle for a panel: egui derives it from the panel id
/// (`id.with("__resize")`). Reading that response is how the app tells a user
/// drag from the plan clamping the dock in a small window.
pub fn panel_resize_id(panel_id: &str) -> egui::Id {
    egui::Id::new(panel_id).with("__resize")
}

/// Drop egui's remembered panel size when the window can hold the preferred
/// size again, so the dock returns to the user's width after a temporary
/// clamp (small window) instead of staying narrow for the rest of the session.
/// Call it only when there is room for `preferred` and no drag is in flight.
pub fn restore_preferred_width(ctx: &egui::Context, panel_id: &str, preferred: f32) {
    let id = egui::Id::new(panel_id);
    let remembered =
        egui::containers::panel::PanelState::load(ctx, id).map(|state| state.outer_rect.width());
    if remembered.is_some_and(|width| width + 0.5 < preferred) {
        ctx.data_mut(|data| data.remove::<egui::containers::panel::PanelState>(id));
    }
}

impl LayoutPlan {
    /// The contract holds: content is inside the region, the playlist width
    /// is inside its range, and the video floor is kept unless degraded.
    pub fn is_consistent(&self, input: &LayoutInput) -> bool {
        let region = input.region;
        let reserved = input.video_min.x.max(0.0);
        let inside = self.content.min.x >= region.min.x
            && self.content.max.x <= region.max.x + 0.01
            && self.content.min.y >= region.min.y
            && self.content.max.y <= region.max.y + 0.01;
        let taken_ok = match self.playlist {
            PlaylistState::Hidden => self.playlist_taken == 0.0,
            PlaylistState::Collapsed => {
                self.playlist_taken == PLAYLIST_COLLAPSED_WIDTH.min(region.width().max(0.0))
            }
            PlaylistState::Expanded => {
                self.playlist_width.min <= self.playlist_taken + 0.01
                    && self.playlist_taken <= self.playlist_width.max + 0.01
                    && self.playlist_width.min >= input.playlist.min_width - 0.01
            }
        };
        // No region may overlap another: the playlist strip and the content
        // column are adjacent at most.
        let disjoint = self.content.width() + self.playlist_taken <= region.width().max(0.0) + 0.01;
        let floor_kept = self.degraded || self.content.width() >= reserved - 0.01;
        inside && taken_ok && disjoint && floor_kept
    }
}

#[cfg(test)]
mod tests {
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
    fn the_playlist_collapses_before_it_hides() {
        // Expanded min 212 + video 200 + guard does not fit in 400, but the
        // 30 px strip does.
        let collapsed = plan(input(400.0, 300.0, false));
        assert_eq!(collapsed.playlist, PlaylistState::Collapsed);
        assert_eq!(collapsed.playlist_taken, PLAYLIST_COLLAPSED_WIDTH);
        assert!(!collapsed.degraded);
        // Too small even for the strip: hidden, and the content column keeps
        // the whole width.
        let hidden = plan(input(200.0, 300.0, false));
        assert_eq!(hidden.playlist, PlaylistState::Hidden);
        assert_eq!(hidden.playlist_taken, 0.0);
        assert_eq!(hidden.content.width(), 200.0);
    }

    #[test]
    fn an_already_collapsed_or_hidden_playlist_is_left_alone() {
        let collapsed = plan(input(1000.0, 300.0, true));
        assert_eq!(collapsed.playlist, PlaylistState::Collapsed);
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
                                PlaylistState::Hidden => {}
                                PlaylistState::Collapsed => {
                                    egui::Panel::right("playlist-collapsed")
                                        .exact_size(PLAYLIST_COLLAPSED_WIDTH)
                                        .show(ui, |ui| {
                                            ui.take_available_space();
                                        });
                                }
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
}
