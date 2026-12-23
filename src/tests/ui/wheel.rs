//! Tests for `src/ui/wheel`.
use super::*;

#[test]
fn line_events_are_notches() {
    assert_eq!(
        event_notches(egui::MouseWheelUnit::Line, egui::vec2(0.0, 1.0)),
        1.0
    );
    assert_eq!(
        event_notches(egui::MouseWheelUnit::Line, egui::vec2(0.0, -2.0)),
        -2.0
    );
}

#[test]
fn point_events_accumulate_to_notches() {
    // Trackpads send many small point deltas that add up to one notch.
    let small = event_notches(egui::MouseWheelUnit::Point, egui::vec2(0.0, 10.0));
    assert_eq!(small, 0.2);
    assert_eq!(small * 5.0, 1.0);
}

#[test]
fn scroll_points_sum_the_frame_wheel_in_points() {
    let ctx = egui::Context::default();
    let wheel = |unit, delta| egui::Event::MouseWheel {
        unit,
        delta,
        modifiers: egui::Modifiers::default(),
        phase: egui::TouchPhase::Move,
    };
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(400.0, 300.0),
        )),
        events: vec![
            wheel(egui::MouseWheelUnit::Point, egui::vec2(0.0, -40.0)),
            wheel(egui::MouseWheelUnit::Point, egui::vec2(0.0, 10.0)),
        ],
        ..Default::default()
    };
    let mut total = 0.0;
    let mut output = ctx.run_ui(input, |ui| {
        total = scroll_points(ui);
    });
    output.textures_delta.clear();
    assert_eq!(total, -30.0);
}

#[test]
fn scroll_points_converts_line_events_with_egui_speed() {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(400.0, 300.0),
        )),
        events: vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            modifiers: egui::Modifiers::default(),
            phase: egui::TouchPhase::Move,
        }],
        ..Default::default()
    };
    let (mut total, mut speed) = (0.0, 0.0);
    let mut output = ctx.run_ui(input, |ui| {
        speed = ui
            .ctx()
            .options(|options| options.input_options.line_scroll_speed);
        total = scroll_points(ui);
    });
    output.textures_delta.clear();
    assert_eq!(total, speed);
}
