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

/// Inset of the floating playlist toggle from the video's top-right corner.
pub const COLLAPSE_BUTTON_MARGIN: f32 = 8.0;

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
///
/// `Collapsed` takes no space at all: the dock is gone and only a floating
/// toggle over the video remains. `Hidden` is the user turning the playlist
/// off entirely (View > Playlist), so not even the toggle is shown.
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
    if state == PlaylistState::Expanded {
        let max = (region_w - reserved - GUARD).max(0.0);
        if max >= expanded_min {
            width_range = SizeRange::new(expanded_min, max);
        } else {
            // The expanded dock cannot keep its own minimum: collapse it. The
            // collapsed toggle floats over the video and takes no space, so
            // there is nothing left to hide for.
            state = PlaylistState::Collapsed;
        }
    }

    let playlist_taken = match state {
        PlaylistState::Hidden | PlaylistState::Collapsed => 0.0,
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
            PlaylistState::Hidden | PlaylistState::Collapsed => self.playlist_taken == 0.0,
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
#[path = "../tests/ui/layout.rs"]
mod tests;
