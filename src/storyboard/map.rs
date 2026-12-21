//! Pure time <-> storyboard slot mapping (no I/O, no UI).

/// Thumbnails are one fifth of the video's displayed size: 1920x1080 ->
/// 384x216. The seek-bar preview is itself a 1:5 miniature of the video
/// surface, so this makes it sharp at its natural size.
pub const THUMB_SCALE: usize = 5;
/// Density bounds. The rate is computed from the duration, never fixed.
pub const MIN_FPS: u32 = 1;
/// Fallback upper bound when the source frame rate is unknown. When it is
/// known, the source rate itself is the ceiling: denser slots would repeat the
/// same decoded frame. (24 fps is a motion-playback threshold, not a limit for
/// static previews - what matters here is positional error, which the duration
/// model bounds by the measured cursor step.)
pub const MAX_FPS: u32 = 30;
/// Sanity bound for broken metadata (a file claiming 1000 fps).
const MAX_SOURCE_FPS: f64 = 120.0;
/// Calibration from the hover probe (`seek-full.csv`, 1785 px bar): the
/// slowest 10 % of cursor steps were 0.46 s on a 35 min video. Steps grow
/// linearly with duration (same hand speed, `Δt ∝ T/W`), so a slot no wider
/// than that step keeps the thumbnail error below what the hand can aim at.
const PROBE_DURATION_S: f64 = 35.0 * 60.0;
const PROBE_STEP_P10_S: f64 = 0.46;

/// Thumbnails per second for a media: short videos get many, long videos few,
/// so the slot is never wider than the measured slowest cursor step.
/// Clamped to [`MIN_FPS`]..[`MAX_FPS`], and capped by the source frame rate
/// when known: a slot denser than the source only repeats the same decoded
/// frame.
pub fn frames_per_second_for(duration_ms: u64, source_fps: Option<f64>) -> u32 {
    let duration_s = duration_ms.max(1) as f64 / 1000.0;
    let step = PROBE_STEP_P10_S * duration_s / PROBE_DURATION_S;
    let wanted = (1.0 / step).ceil();
    let ceiling = source_fps
        .filter(|fps| fps.is_finite() && *fps >= 1.0)
        .map(|fps| (fps.min(MAX_SOURCE_FPS).floor() as u32).max(MIN_FPS))
        .unwrap_or(MAX_FPS);
    (wanted.max(MIN_FPS as f64).min(ceiling as f64)) as u32
}

/// Slot layout of one media: bounded slot count and spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub duration_ms: u64,
    pub slot_count: usize,
    /// Exact grid rate; slot k covers [k/fps, (k+1)/fps).
    pub fps: u32,
}

impl Layout {
    /// Dynamic density (`interval = 1000 / fps`, `slot_count = ceil(duration
    /// / interval)`), capped by the source frame rate.
    pub fn for_media(duration_ms: u64, source_fps: Option<f64>) -> Self {
        let duration_ms = duration_ms.max(1);
        let fps = frames_per_second_for(duration_ms, source_fps);
        // ceil(duration_ms * fps / 1000), in 128-bit to avoid overflow.
        let slot_count = ((duration_ms as u128 * fps as u128).div_ceil(1000)).max(1) as usize;
        Self {
            duration_ms,
            slot_count,
            fps,
        }
    }

}

/// Thumbnail pixel size for a video's displayed size: one fifth of it,
/// preserving the display aspect. Dimensions are even for MJPEG 4:2:0
/// chroma. No letterbox is baked in - bars belong to the display frame.
pub fn frame_size_for(display_width: f64, display_height: f64) -> (usize, usize) {
    let (display_width, display_height) =
        if display_width.is_finite() && display_width > 0.0
            && display_height.is_finite() && display_height > 0.0
        {
            (display_width, display_height)
        } else {
            (1920.0, 1080.0)
        };
    // Even (4:2:0 needs it) and at least 2 px.
    let even = |value: f64| {
        let rounded = value.round().max(2.0) as usize;
        rounded + (rounded & 1)
    };
    let width = even(display_width / THUMB_SCALE as f64);
    // Height follows the (even) width so rounding never distorts the image.
    let height = even(width as f64 * display_height / display_width);
    (width, height)
}

#[cfg(test)]
#[path = "../tests/storyboard/map.rs"]
mod tests;
