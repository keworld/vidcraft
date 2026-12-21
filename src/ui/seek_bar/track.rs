//! Track painting of the seek bar: the VLC-style groove and the chapter /
//! A-B aware seek track.

use egui::{Color32, Pos2, Rect, Stroke};

use super::format::{group_markers, CHAPTER_MERGE_PX};
use super::geometry::{ab_markers, ab_region, fraction};
use super::widget::SeekBarInput;

/// Paint the VLC-style groove (background track + elapsed part) shared by
/// the seek bar and the volume slider; returns the groove rect.
pub fn paint_groove(painter: &egui::Painter, rect: Rect, value: f32) -> Rect {
    let value = value.clamp(0.0, 1.0);
    let y = rect.center().y - 3.0..=rect.center().y + 3.0;
    let groove = Rect::from_x_y_ranges(rect.min.x..=rect.max.x, y.clone());
    painter.rect_filled(groove, 3.0, Color32::from_gray(60));
    let elapsed =
        Rect::from_x_y_ranges(rect.min.x..=rect.min.x + rect.width() * value, y);
    painter.rect_filled(elapsed, 3.0, Color32::from_rgb(80, 160, 255));
    groove
}

/// Visual parameters of one track paint.
pub(super) struct TrackStyle<'a> {
    pub(super) visuals: &'a egui::Visuals,
    pub(super) enabled: bool,
    pub(super) height: f32,
    /// Gray span between the playback position at drag start and the painted
    /// scrub position (the YouTube-style shadow).
    pub(super) shadow: Option<(f32, f32)>,
}

pub(super) fn paint_seek_track(
    painter: &egui::Painter,
    rect: Rect,
    value: f32,
    style: TrackStyle<'_>,
    input: &SeekBarInput<'_>,
) {
    let TrackStyle {
        visuals,
        enabled,
        height,
        shadow,
    } = style;
    let ab = input.ab;
    let chapters = input.chapters;
    let duration = input.duration;
    let height = height.clamp(2.0, rect.height());
    let y = rect.center().y - height / 2.0..=rect.center().y + height / 2.0;
    let track = Rect::from_x_y_ranges(rect.x_range(), y.clone());
    painter.rect_filled(track, height / 2.0, Color32::from_gray(if enabled { 60 } else { 45 }));

    if let Some(ab) = ab {
        if let Some((a, b)) = ab_region(ab, duration) {
            let region = Rect::from_x_y_ranges(
                rect.min.x + rect.width() * a..=rect.min.x + rect.width() * b,
                y.clone(),
            );
            painter.rect_filled(region, 0.0, Color32::from_rgba_unmultiplied(255, 235, 59, 48));
        }
        let (a, b) = ab_markers(ab, duration);
        for mark in [a, b].into_iter().flatten() {
            let x = rect.min.x + rect.width() * mark;
            painter.line_segment(
                [
                    Pos2::new(x, rect.min.y),
                    Pos2::new(x, rect.max.y),
                ],
                Stroke::new(2.0, Color32::YELLOW),
            );
        }
    }

    let elapsed = Rect::from_x_y_ranges(
        rect.min.x..=rect.min.x + rect.width() * value.clamp(0.0, 1.0),
        y,
    );
    painter.rect_filled(
        elapsed,
        height / 2.0,
        if enabled {
            visuals.selection.bg_fill
        } else {
            Color32::from_gray(75)
        },
    );

    // Shadow of the position playback was at when the scrub began: seeking
    // back from 04:00 to 03:00 leaves a gray 03:00..04:00 segment.
    if let Some((from, to)) = shadow {
        let (from, to) = (from.min(to), from.max(to));
        if to - from > f32::EPSILON {
            let shadow_rect = Rect::from_x_y_ranges(
                rect.min.x + rect.width() * from..=rect.min.x + rect.width() * to,
                track.y_range(),
            );
            painter.rect_filled(
                shadow_rect,
                height / 2.0,
                Color32::from_rgba_unmultiplied(170, 170, 170, 110),
            );
        }
    }

    let fractions: Vec<f32> = chapters
        .iter()
        .map(|chapter| fraction(chapter.time, duration))
        .collect();
    for marker in group_markers(&fractions, rect.width(), CHAPTER_MERGE_PX) {
        let x = rect.min.x + rect.width() * marker;
        painter.line_segment(
            [
                Pos2::new(x, rect.center().y - 7.0),
                Pos2::new(x, rect.center().y + 7.0),
            ],
            Stroke::new(1.0, visuals.weak_text_color()),
        );
    }
}

