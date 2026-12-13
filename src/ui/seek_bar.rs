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

/// A-B loop markers as fractions of duration.
pub fn ab_markers(a: f64, b: f64, duration: f64) -> Option<(f32, f32)> {
    if duration <= 0.0 || a < 0.0 || b <= a {
        return None;
    }
    Some((fraction(a, duration), fraction(b, duration)))
}

/// Draw the seek bar; returns Some(target seconds) when dragged/clicked.
pub fn seek_bar_ui(
    ui: &mut egui::Ui,
    position: f64,
    duration: f64,
    ab: Option<(f64, f64)>,
) -> Option<f64> {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), egui::Sense::drag());
    let painter = ui.painter();
    let value = fraction(position, duration);
    let groove = Rect::from_x_y_ranges(
        rect.min.x..=rect.max.x,
        rect.center().y - 3.0..=rect.center().y + 3.0,
    );
    painter.rect_filled(groove, 3.0, Color32::from_gray(60));
    let elapsed = Rect::from_x_y_ranges(
        rect.min.x..=rect.min.x + rect.width() * value,
        rect.center().y - 3.0..=rect.center().y + 3.0,
    );
    painter.rect_filled(elapsed, 3.0, Color32::from_rgb(80, 160, 255));
    let handle_x = rect.min.x + rect.width() * value;
    painter.circle_filled(
        Pos2::new(handle_x, rect.center().y),
        6.0,
        Color32::WHITE,
    );
    if let Some((a, b)) = ab.and_then(|(a, b)| ab_markers(a, b, duration)) {
        for mark in [a, b] {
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
    if response.dragged() || response.clicked() {
        response
            .interact_pointer_pos()
            .map(|pos| position_from_fraction((pos.x - rect.min.x) / rect.width(), duration))
    } else {
        None
    }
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
    fn ab_markers_math() {
        assert_eq!(ab_markers(2.0, 8.0, 10.0), Some((0.2, 0.8)));
        assert_eq!(ab_markers(5.0, 5.0, 10.0), None);
        assert_eq!(ab_markers(2.0, 8.0, 0.0), None);
    }
}
