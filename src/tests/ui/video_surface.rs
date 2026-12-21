//! Tests for `src/ui/video_surface`.
use super::*;
use std::time::Duration;

fn recognizer() -> (ClickGestureRecognizer, Instant) {
    (ClickGestureRecognizer::new(), Instant::now())
}

#[test]
fn only_events_over_the_video_reach_the_recognizer() {
    let rect = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 80.0));
    let inside = Pos2::new(50.0, 40.0);
    let outside = Pos2::new(150.0, 40.0);
    let press = |pos| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    };
    let release = |pos| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    };
    let free = |_: Pos2| true;
    let no_block = egui::Rect::NOTHING;
    assert!(event_hits_video(
        rect,
        &press(inside),
        None,
        &free,
        no_block
    ));
    assert!(!event_hits_video(
        rect,
        &press(outside),
        None,
        &free,
        no_block
    ));
    // A release outside still ends the gesture that began inside.
    assert!(event_hits_video(
        rect,
        &release(outside),
        None,
        &free,
        no_block
    ));
    // A dialog over the video owns the pointer: no press reaches it.
    let covered = |pos: Pos2| !rect.contains(pos);
    assert!(!event_hits_video(
        rect,
        &press(inside),
        None,
        &covered,
        no_block
    ));
    // An overlay panel drawn over the video blocks presses even though the
    // video layer is underneath.
    let overlay = egui::Rect::from_min_size(Pos2::new(0.0, 60.0), Vec2::new(100.0, 20.0));
    assert!(!event_hits_video(
        rect,
        &press(Pos2::new(50.0, 70.0)),
        None,
        &free,
        overlay
    ));
    assert!(event_hits_video(
        rect,
        &press(Pos2::new(50.0, 20.0)),
        None,
        &free,
        overlay
    ));
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };
    assert!(event_hits_video(
        rect,
        &wheel,
        Some(inside),
        &free,
        no_block
    ));
    assert!(!event_hits_video(
        rect,
        &wheel,
        Some(outside),
        &free,
        no_block
    ));
}

#[test]
fn thumbnail_replaces_the_video_frame_without_moving_it() {
    let ctx = egui::Context::default();
    let texture = ctx.load_texture(
        "thumb",
        egui::ColorImage::filled([16, 9], egui::Color32::RED),
        egui::TextureOptions::LINEAR,
    );
    let mut surface = egui::Rect::NOTHING;
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(200.0, 100.0),
            )),
            ..Default::default()
        },
        |ui| {
            surface = ui.max_rect();
            paint_thumbnail(ui, &texture, None);
        },
    );
    let rects: Vec<egui::epaint::RectShape> = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect) => Some(rect.clone()),
            _ => None,
        })
        .collect();
    output.drop_without_applying_deltas();
    // The whole surface is black, exactly like mpv's letterbox bars.
    let backdrop = rects
        .iter()
        .find(|rect| rect.brush.is_none())
        .expect("black backdrop");
    assert_eq!(backdrop.rect, surface);
    assert_eq!(backdrop.fill, egui::Color32::BLACK);
    // The image sits exactly on the video picture rect, square corners.
    let image = rects
        .iter()
        .find(|rect| rect.brush.is_some())
        .expect("thumbnail");
    assert_eq!(image.rect, fit_contain(surface, texture.size_vec2()));
    assert_eq!(image.corner_radius, egui::CornerRadius::ZERO);
    assert_eq!(image.brush.as_ref().unwrap().fill_texture_id, texture.id());
}

fn mpv_picture() -> crate::player::VideoPicture {
    // Measured from mpv with a 901x555 surface and 16:9 video: the odd
    // remainder goes to the bottom margin.
    crate::player::VideoPicture {
        surface_width: 901,
        surface_height: 555,
        margin_top: 24,
        margin_bottom: 25,
        margin_left: 0,
        margin_right: 0,
    }
}

#[test]
fn picture_rect_uses_mpv_integer_margins() {
    let surface = Rect::from_min_size(Pos2::ZERO, Vec2::new(901.0, 555.0));
    let rect = picture_rect(surface, mpv_picture(), 1.0).unwrap();
    // Exactly mpv's 901x506, not a rounded 507.
    assert_eq!(
        rect,
        Rect::from_min_max(Pos2::new(0.0, 24.0), Pos2::new(901.0, 530.0))
    );
    // HiDPI: physical margins map to half the points at 2x.
    let hidpi = Rect::from_min_size(Pos2::ZERO, Vec2::new(450.5, 277.5));
    let rect = picture_rect(hidpi, mpv_picture(), 2.0).unwrap();
    assert_eq!(
        rect,
        Rect::from_min_max(Pos2::new(0.0, 12.0), Pos2::new(450.5, 265.0))
    );
    // Numbers from before a resize are rejected, not painted wrong.
    let resized = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 555.0));
    assert_eq!(picture_rect(resized, mpv_picture(), 1.0), None);
}

#[test]
fn thumbnail_uses_the_given_picture_rect() {
    let ctx = egui::Context::default();
    let texture = ctx.load_texture(
        "thumb",
        egui::ColorImage::filled([16, 9], egui::Color32::RED),
        egui::TextureOptions::LINEAR,
    );
    let picture = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(190.0, 80.0));
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0))),
            ..Default::default()
        },
        |ui| paint_thumbnail(ui, &texture, Some(picture)),
    );
    let image = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect),
            _ => None,
        });
    output.drop_without_applying_deltas();
    assert_eq!(image, Some(picture));
}

#[test]
fn single_click_toggles_immediately_on_release() {
    let (mut gesture, now) = recognizer();
    let pos = Pos2::new(10.0, 10.0);
    assert_eq!(gesture.press(MouseButton::Left, pos), None);
    // No waiting to rule out a double click: the toggle is immediate.
    assert_eq!(gesture.release(pos, now), Some(Gesture::TogglePlayPause));
}

#[test]
fn double_click_toggles_twice_and_goes_fullscreen() {
    let (mut gesture, now) = recognizer();
    let pos = Pos2::new(10.0, 10.0);
    gesture.press(MouseButton::Left, pos);
    assert_eq!(gesture.release(pos, now), Some(Gesture::TogglePlayPause));
    gesture.press(MouseButton::Left, pos);
    // The second toggle cancels the first: net play state unchanged.
    assert_eq!(
        gesture.release(pos, now + Duration::from_millis(100)),
        Some(Gesture::TogglePlayPause)
    );
    assert_eq!(gesture.double_click(), Some(Gesture::ToggleFullscreen));
}

#[test]
fn the_pause_indicator_eases_in_and_out() {
    let start = Instant::now();
    let mut indicator = PauseIndicator::default();
    // Playing: hidden.
    indicator.update(start, true);
    assert_eq!(indicator.alpha(), 0.0);
    assert!(!indicator.is_animating());
    // Pause: zooms in smoothly (monotonic, never past 1), then settles.
    let mut previous = indicator.alpha();
    for step in 1..=40 {
        indicator.update(start + Duration::from_millis(16 * step), false);
        let alpha = indicator.alpha();
        assert!(alpha >= previous, "step {step}: {alpha} < {previous}");
        assert!(alpha <= 1.0);
        previous = alpha;
    }
    assert_eq!(indicator.alpha(), 1.0);
    assert!(!indicator.is_animating());
    // Play: zooms out and disappears.
    for step in 41..=80 {
        indicator.update(start + Duration::from_millis(16 * step), true);
    }
    assert_eq!(indicator.alpha(), 0.0);
    // A reversal mid-way continues from the current value (no jump).
    let mut indicator = PauseIndicator::default();
    for step in 0..5 {
        indicator.update(start + Duration::from_millis(16 * step), false);
    }
    let mid = indicator.alpha();
    assert!(mid > 0.0 && mid < 1.0, "mid = {mid}");
    indicator.update(start + Duration::from_millis(80), true);
    let after = indicator.alpha();
    assert!(after < mid && after > 0.0, "after = {after}, mid = {mid}");
}

#[test]
fn drag_when_zoomed_pans() {
    let (mut gesture, _now) = recognizer();
    gesture.set_zoomed(true);
    let start = Pos2::new(10.0, 10.0);
    gesture.press(MouseButton::Left, start);
    assert_eq!(
        gesture.pointer_move(Pos2::new(30.0, 10.0)),
        Some(Gesture::Pan(20.0, 0.0))
    );
    assert_eq!(
        gesture.pointer_move(Pos2::new(35.0, 14.0)),
        Some(Gesture::Pan(5.0, 4.0))
    );
}

#[test]
fn drag_when_fit_does_not_pan() {
    let (mut gesture, _now) = recognizer();
    gesture.press(MouseButton::Left, Pos2::new(10.0, 10.0));
    assert_eq!(gesture.pointer_move(Pos2::new(30.0, 10.0)), None);
}

#[test]
fn ctrl_wheel_zooms_and_right_click_opens_menu() {
    let (mut gesture, _now) = recognizer();
    assert_eq!(gesture.wheel(1.0, true), Some(Gesture::ZoomStep(1.0)));
    assert_eq!(gesture.wheel(-1.0, true), Some(Gesture::ZoomStep(-1.0)));
    assert_eq!(gesture.wheel(1.0, false), None);
    assert_eq!(
        gesture.press(MouseButton::Right, Pos2::ZERO),
        Some(Gesture::ContextMenu)
    );
}

#[test]
fn thumbnail_is_letterboxed_inside_the_video_rect() {
    let area = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 500.0));
    // 16:9 inside a 2:1 area: limited by the height, centered horizontally.
    let fitted = fit_contain(area, Vec2::new(480.0, 270.0));
    assert!((fitted.height() - 500.0).abs() < 1e-3);
    assert!((fitted.width() - 888.888_9).abs() < 0.01);
    assert_eq!(fitted.center(), area.center());
    // A portrait image is limited by the height too.
    let tall = fit_contain(area, Vec2::new(270.0, 480.0));
    assert!((tall.height() - 500.0).abs() < 1e-3);
    // A tiny area keeps the image inside it.
    let small = fit_contain(
        egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 100.0)),
        Vec2::new(480.0, 270.0),
    );
    assert!(small.width() <= 100.0 && small.height() <= 100.0);
    // Degenerate input falls back to the whole area.
    assert_eq!(fit_contain(area, Vec2::ZERO), area);
}
