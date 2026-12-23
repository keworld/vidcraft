//! Wheel-notch accumulation shared by the seek bar and the volume slider.
//!
//! A mouse wheel arrives as `Line` events (one notch = 1.0) while trackpads
//! send many small `Point` events. Summing a frame's events and keeping the
//! fractional remainder under the widget id gives exactly one step per
//! physical notch for both, instead of one step per smoothed frame.

/// Points in one wheel notch when the backend reports points.
const POINTS_PER_NOTCH: f32 = 50.0;

/// Notches carried by one wheel event (positive = up/forward).
pub fn event_notches(unit: egui::MouseWheelUnit, delta: egui::Vec2) -> f32 {
    match unit {
        egui::MouseWheelUnit::Line => delta.y,
        egui::MouseWheelUnit::Point => delta.y / POINTS_PER_NOTCH,
        egui::MouseWheelUnit::Page => delta.y,
    }
}

/// Whole wheel notches seen by the current frame under `id`, keeping the
/// fractional remainder for the next one. Positive = up/forward.
pub fn notches(ui: &egui::Ui, id: egui::Id) -> i32 {
    let mut delta = 0.0;
    ui.input(|input| {
        for event in &input.events {
            if let egui::Event::MouseWheel { unit, delta: d, .. } = event {
                delta += event_notches(*unit, *d);
            }
        }
    });
    if delta == 0.0 {
        return 0;
    }
    let key = id.with("wheel-remainder");
    let mut accumulated = delta + ui.data(|data| data.get_temp::<f32>(key).unwrap_or(0.0));
    let whole = accumulated.trunc() as i32;
    accumulated -= whole as f32;
    ui.data_mut(|data| data.insert_temp(key, accumulated));
    whole
}

/// Vertical wheel movement of the current frame in points, positive = up
/// (egui's scroll-delta sign). Line and page events are converted with
/// egui's own speeds, so the feel matches the rest of the app.
pub fn scroll_points(ui: &egui::Ui) -> f32 {
    let line_speed = ui
        .ctx()
        .options(|options| options.input_options.line_scroll_speed);
    ui.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                    egui::MouseWheelUnit::Line => delta.y * line_speed,
                    egui::MouseWheelUnit::Point => delta.y,
                    egui::MouseWheelUnit::Page => delta.y * input.viewport_rect().height(),
                }),
                _ => None,
            })
            .sum()
    })
}

#[cfg(test)]
#[path = "../tests/ui/wheel.rs"]
mod tests;
