//! VLC-style seek bar: pure math + egui drawing (port of SeekSlider).
//! Groove 4/6 px, handle 12 px, drag throttle ~250 ms, hover bubble, A-B markers.

use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect, Stroke, Vec2};

/// Position -> [0, 1] fraction.
pub fn fraction(position: f64, duration: f64) -> f32 {
    if !duration.is_finite() || duration <= 0.0 || !position.is_finite() {
        return 0.0;
    }
    (position / duration).clamp(0.0, 1.0) as f32
}

/// [0, 1] fraction -> seconds.
pub fn position_from_fraction(value: f32, duration: f64) -> f64 {
    if !duration.is_finite() || duration <= 0.0 {
        return 0.0;
    }
    (value.clamp(0.0, 1.0) as f64) * duration
}

/// Format seconds as mm:ss (or h:mm:ss for long media).
pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".to_string();
    }
    let total = seconds as u64;
    let secs = total % 60;
    let minutes = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Drag command throttle (~250 ms in the source).
pub fn should_emit(last: Option<Instant>, now: Instant, throttle: Duration) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last) >= throttle,
    }
}

/// A-B loop marks: A is shown as soon as it is set, B once the loop is complete.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbLoop {
    pub a: f64,
    pub b: Option<f64>,
}

/// Marker fractions of the A and (once set) B points, as fractions of duration.
pub fn ab_markers(ab: AbLoop, duration: f64) -> (Option<f32>, Option<f32>) {
    if !duration.is_finite() || duration <= 0.0 || ab.a < 0.0 || ab.a > duration {
        return (None, None);
    }
    let a = Some(fraction(ab.a, duration));
    let b = ab
        .b
        .filter(|b| *b > ab.a && *b <= duration)
        .map(|b| fraction(b, duration));
    (a, b)
}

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

/// A seek request from the seek bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekRequest {
    /// Target position in seconds.
    pub target: f64,
    /// Wheel requests apply at once; drags are throttled by the caller.
    pub immediate: bool,
}

/// Target after `notches` wheel notches over the bar (positive = forward).
pub fn wheel_target(position: f64, duration: f64, step: f64, notches: i32) -> f64 {
    (position + notches as f64 * step).clamp(0.0, duration.max(0.0))
}

/// Draw the seek bar; returns a seek request when dragged, clicked or
/// wheel-scrolled (`wheel_step` seconds per notch). The groove and handle
/// preview the target while the pointer is used.
pub fn seek_bar_ui(
    ui: &mut egui::Ui,
    position: f64,
    duration: f64,
    ab: Option<AbLoop>,
    wheel_step: f64,
) -> Option<SeekRequest> {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), 26.0),
        egui::Sense::click_and_drag(),
    );
    let mut value = fraction(position, duration);
    let mut request = None;
    if response.dragged() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            value = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
            request = Some(SeekRequest {
                target: position_from_fraction(value, duration),
                immediate: false,
            });
        }
    } else if response.hovered() {
        let notches = crate::ui::wheel::notches(ui, response.id);
        if notches != 0 && duration > 0.0 {
            let target = wheel_target(position, duration, wheel_step, notches);
            value = fraction(target, duration);
            request = Some(SeekRequest {
                target,
                immediate: true,
            });
        }
    }

    let painter = ui.painter();
    paint_groove(painter, rect, value);
    let handle_x = rect.min.x + rect.width() * value;
    painter.circle_filled(Pos2::new(handle_x, rect.center().y), 6.0, Color32::WHITE);
    if let Some(ab) = ab {
        let (a, b) = ab_markers(ab, duration);
        for mark in [a, b].into_iter().flatten() {
            let x = rect.min.x + rect.width() * mark;
            painter.line_segment(
                [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
                Stroke::new(2.0, Color32::YELLOW),
            );
        }
    }
    if response.hovered() {
        if let Some(pos) = response.interact_pointer_pos() {
            let target = position_from_fraction((pos.x - rect.min.x) / rect.width(), duration);
            painter.text(
                Pos2::new(pos.x, rect.min.y - 4.0),
                egui::Align2::CENTER_BOTTOM,
                format_time(target),
                egui::TextStyle::Small.resolve(ui.style()),
                Color32::WHITE,
            );
        }
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_math() {
        assert_eq!(fraction(0.0, 10.0), 0.0);
        assert_eq!(fraction(5.0, 10.0), 0.5);
        assert_eq!(fraction(20.0, 10.0), 1.0);
        assert_eq!(fraction(5.0, 0.0), 0.0);
        assert_eq!(fraction(f64::NAN, 10.0), 0.0);
    }

    #[test]
    fn fraction_roundtrip() {
        for seconds in [0.0, 1.5, 42.0, 1234.5] {
            let duration = 1800.0;
            let f = fraction(seconds, duration);
            assert!((position_from_fraction(f, duration) - seconds).abs() < 0.01);
        }
    }

    #[test]
    fn time_formatting() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.0), "1:05");
        assert_eq!(format_time(3661.0), "1:01:01");
        assert_eq!(format_time(f64::NAN), "0:00");
    }

    #[test]
    fn drag_throttle() {
        let now = Instant::now();
        assert!(should_emit(None, now, Duration::from_millis(250)));
        assert!(!should_emit(Some(now), now + Duration::from_millis(100), Duration::from_millis(250)));
        assert!(should_emit(Some(now), now + Duration::from_millis(250), Duration::from_millis(250)));
    }

    #[test]
    fn wheel_moves_by_step_and_clamps() {
        assert_eq!(wheel_target(10.0, 60.0, 10.0, 1), 20.0);
        assert_eq!(wheel_target(10.0, 60.0, 10.0, -1), 0.0);
        assert_eq!(wheel_target(55.0, 60.0, 10.0, 1), 60.0);
        assert_eq!(wheel_target(10.0, 60.0, 10.0, 0), 10.0);
    }

    #[test]
    fn ab_markers_math() {
        // A alone shows one marker; B adds the second.
        let (a, b) = ab_markers(AbLoop { a: 2.0, b: None }, 10.0);
        assert_eq!((a, b), (Some(0.2), None));
        let (a, b) = ab_markers(AbLoop { a: 2.0, b: Some(8.0) }, 10.0);
        assert_eq!((a, b), (Some(0.2), Some(0.8)));
        // Invalid points are not drawn.
        let (a, b) = ab_markers(AbLoop { a: 8.0, b: Some(5.0) }, 10.0);
        assert_eq!((a, b), (Some(0.8), None));
        assert_eq!(ab_markers(AbLoop { a: 2.0, b: Some(8.0) }, 0.0), (None, None));
    }
}
