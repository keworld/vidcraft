//! Tests for `src/ui/seek_bar`.
use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect, Vec2};

use super::tooltip::{golden_radius, show_seek_tooltip, tooltip_image_rect, tooltip_rect, SeekTooltip};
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
    assert!(!should_emit(
        Some(now),
        now + Duration::from_millis(100),
        Duration::from_millis(250)
    ));
    assert!(should_emit(
        Some(now),
        now + Duration::from_millis(250),
        Duration::from_millis(250)
    ));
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
    let (a, b) = ab_markers(
        AbLoop {
            a: 2.0,
            b: Some(8.0),
        },
        10.0,
    );
    assert_eq!((a, b), (Some(0.2), Some(0.8)));
    // Invalid points are not drawn.
    let (a, b) = ab_markers(
        AbLoop {
            a: 8.0,
            b: Some(5.0),
        },
        10.0,
    );
    assert_eq!((a, b), (Some(0.8), None));
    assert_eq!(
        ab_markers(
            AbLoop {
                a: 2.0,
                b: Some(8.0)
            },
            0.0
        ),
        (None, None)
    );
}

#[test]
fn fixed_time_formatting_is_zero_padded_and_stable() {
    assert_eq!(format_time_fixed(0.0), "00:00");
    assert_eq!(format_time_fixed(9.9), "00:09");
    assert_eq!(format_time_fixed(65.0), "01:05");
    assert_eq!(format_time_fixed(3599.0), "59:59");
    assert_eq!(format_time_fixed(3661.0), "1:01:01");
    assert_eq!(format_time_fixed(-1.0), "00:00");
    assert_eq!(format_time_fixed(f64::NAN), "00:00");
    // The label keeps its width between the two forms.
    assert_eq!(format_time_fixed(59.5).len(), format_time_fixed(60.0).len());
    assert_eq!(format_remaining(10.0, 60.0), "-00:50");
    assert_eq!(format_remaining(70.0, 60.0), "-00:00");
}

#[test]
fn pointer_mapping_is_clamped_and_one_pixel_tolerant() {
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 26.0));
    // Middle of the bar -> 50 % of a 100 s file, within one frame/one px.
    let middle = target_from_pointer(500.0, rect, 100.0);
    assert!((middle - 50.0).abs() <= 100.0 / 1000.0);
    let one_px = target_from_pointer(501.0, rect, 100.0);
    assert!((one_px - middle).abs() <= 0.1 + f64::EPSILON);
    // Out-of-bounds pointers clamp to the ends.
    assert_eq!(target_from_pointer(-50.0, rect, 100.0), 0.0);
    assert_eq!(target_from_pointer(2000.0, rect, 100.0), 100.0);
    assert_eq!(pointer_fraction(500.0, 0.0, 0.0), 0.0);
}

#[test]
fn thumb_position_survives_a_resize() {
    // The same time maps to the same fraction at any track width.
    let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 26.0));
    let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 26.0));
    let at = |rect: Rect, seconds: f64| fraction(seconds, 300.0) * rect.width();
    assert_eq!(at(narrow, 150.0), 100.0);
    assert_eq!(at(wide, 150.0), 600.0);
    assert_eq!(
        target_from_pointer(600.0, wide, 300.0),
        target_from_pointer(100.0, narrow, 300.0)
    );
}

#[test]
fn seeking_to_the_end_keeps_the_last_frame() {
    assert_eq!(clamp_seek_target(60.0, 60.0), 60.0 - END_GUARD_SECONDS);
    assert_eq!(clamp_seek_target(100.0, 60.0), 60.0 - END_GUARD_SECONDS);
    assert_eq!(clamp_seek_target(10.0, 60.0), 10.0);
    assert_eq!(clamp_seek_target(-4.0, 60.0), 0.0);
    // Unknown duration: only the lower bound applies.
    assert_eq!(clamp_seek_target(10.0, 0.0), 10.0);
    assert_eq!(clamp_seek_target(f64::NAN, 60.0), 0.0);
}

#[test]
fn five_quick_arrow_steps_advance_25_seconds() {
    let mut queue = SeekQueue::default();
    let mut last = 0.0;
    for _ in 0..5 {
        last = queue.request_step(0.0, 5.0, 1000.0);
    }
    assert_eq!(last, 25.0);
    assert_eq!(queue.target(), Some(25.0));
    // A running seek counts as the base too: the presses add up from it.
    let now = Instant::now();
    assert_eq!(
        queue.poll(false, now, Duration::ZERO),
        Some((25.0, SeekKind::Exact))
    );
    assert_eq!(queue.request_step(0.0, 5.0, 1000.0), 30.0);
}

#[test]
fn seek_queue_keeps_one_target_and_drops_intermediates() {
    let mut queue = SeekQueue::default();
    let now = Instant::now();
    queue.request(5.0, SeekKind::Fast);
    assert_eq!(
        queue.poll(false, now, Duration::ZERO),
        Some((5.0, SeekKind::Fast))
    );
    queue.request(10.0, SeekKind::Exact);
    queue.request(15.0, SeekKind::Exact);
    assert_eq!(queue.target(), Some(15.0));
    // Still busy with 5 s: nothing is sent, the older 10 s is gone.
    assert_eq!(queue.poll(true, now, Duration::ZERO), None);
    // The engine settles (playback restart): the newest target goes.
    assert_eq!(
        queue.poll(false, now + Duration::from_millis(1), Duration::ZERO),
        Some((15.0, SeekKind::Exact))
    );
    // A seek that never reports a restart is released by the fallback.
    assert_eq!(
        queue.poll(true, now + Duration::from_millis(2), Duration::ZERO),
        None
    );
    queue.request(20.0, SeekKind::Fast);
    assert_eq!(
        queue.poll(true, now + Duration::from_millis(300), Duration::ZERO),
        Some((20.0, SeekKind::Fast))
    );
    queue.cancel();
    assert_eq!(queue.target(), None);
}

#[test]
fn settled_preview_snaps_to_the_cursor() {
    let start = Instant::now();
    let mut state = SeekBarState::default();
    state.begin(0.0);
    state.update(Some(Pos2::new(400.0, 13.0)), geometry(), 100.0, start);
    // A jump is glided, not teleported.
    let jumped = state
        .update(
            Some(Pos2::new(800.0, 13.0)),
            geometry(),
            100.0,
            start + Duration::from_millis(16),
        )
        .unwrap();
    assert!(
        jumped.time > 40.0 && jumped.time < 80.0,
        "gliding: {}",
        jumped.time
    );
    // The cursor stops: after PREVIEW_SETTLE the thumb snaps exactly.
    let settled = state
        .update(
            Some(Pos2::new(800.0, 13.0)),
            geometry(),
            100.0,
            start + Duration::from_millis(16) + PREVIEW_SETTLE + Duration::from_millis(1),
        )
        .unwrap();
    assert!((settled.time - 80.0).abs() < 1e-3);
    assert_eq!(state.shown(), Some(0.8));
}

#[test]
fn wheel_scrub_accumulates_and_releases_after_idle() {
    let start = Instant::now();
    let mut state = SeekBarState::default();
    // First notch starts the session from the current position.
    assert!(state.wheel_notch(10.0, 100.0, 5.0, start));
    assert!(state.is_scrubbing());
    assert!(!state.is_dragging());
    // Later notches accumulate from the session target, not the display.
    assert!(state.wheel_notch(10.0, 100.0, 5.0, start + Duration::from_millis(50)));
    let update = state
        .update(None, geometry(), 100.0, start + Duration::from_millis(100))
        .unwrap();
    assert!(!update.released);
    // Idle for WHEEL_SETTLE: the session is released for an exact commit.
    let update = state
        .update(
            None,
            geometry(),
            100.0,
            start + Duration::from_millis(50) + WHEEL_SETTLE + Duration::from_millis(1),
        )
        .unwrap();
    assert!(update.released);
    assert_eq!(state.finish(), Some(20.0));
    assert!(!state.is_scrubbing());
}

#[test]
fn wheel_reversal_does_not_overshoot_its_target() {
    let start = Instant::now();
    let mut state = SeekBarState::default();
    state.wheel_notch(50.0, 100.0, 5.0, start);
    for i in 1..=5 {
        state.update(
            None,
            geometry(),
            100.0,
            start + Duration::from_millis(16 * i),
        );
    }
    // Reverse past the painted position: momentum must not carry it.
    state.wheel_notch(50.0, 100.0, -10.0, start + Duration::from_millis(80));
    for i in 6..=40 {
        state.update(
            None,
            geometry(),
            100.0,
            start + Duration::from_millis(16 * i),
        );
    }
    let shown = state.shown().unwrap();
    assert!(shown >= 0.45 - 1e-4, "overshot below the target: {shown}");
}

#[test]
fn wheel_is_ignored_while_a_pointer_drag_owns_the_bar() {
    let start = Instant::now();
    let mut state = SeekBarState::default();
    state.begin(10.0);
    assert!(!state.wheel_notch(10.0, 100.0, 5.0, start));
    assert!(state.is_dragging());
}

fn geometry() -> TrackGeometry {
    TrackGeometry {
        left: 0.0,
        width: 1000.0,
    }
}

#[test]
fn ten_second_drag_follows_the_cursor_and_stops_on_release() {
    let start = Instant::now();
    let mut state = SeekBarState::default();
    state.begin(10.0);
    assert!(state.is_dragging());
    assert_eq!(state.preview(), Some(10.0));
    let mut last = None;
    for i in 1..=100 {
        let now = start + Duration::from_millis(100 * i);
        let pointer = Some(Pos2::new(500.0 + i as f32, 13.0));
        last = state.update(pointer, geometry(), 100.0, now);
    }
    assert!(last.is_some(), "every drag frame publishes a preview");
    let target = state.finish().unwrap();
    // Absolute mapping: 600 px on a 1000 px track is exactly 60 s.
    assert!((target - 60.0).abs() < 1e-3);
    assert!(!state.is_dragging());
    // After release nothing is previewed anymore.
    assert_eq!(
        state.update(Some(Pos2::new(900.0, 13.0)), geometry(), 100.0, start),
        None
    );
}

#[test]
fn drag_thumb_lands_on_the_cursor_fast_or_slow() {
    let start = Instant::now();
    let mut slow = SeekBarState::default();
    slow.begin(0.0);
    let mut fast = SeekBarState::default();
    fast.begin(0.0);
    for (i, x) in (200..=700).step_by(5).enumerate() {
        slow.update(
            Some(Pos2::new(x as f32, 13.0)),
            geometry(),
            100.0,
            start + Duration::from_millis(16 * i as u64),
        );
    }
    fast.update(Some(Pos2::new(700.0, 13.0)), geometry(), 100.0, start);
    // Hold the cursor still: both converge to the same absolute x.
    for i in 0..10 {
        let now = start + Duration::from_millis(2000 + 16 * i);
        slow.update(Some(Pos2::new(700.0, 13.0)), geometry(), 100.0, now);
        fast.update(Some(Pos2::new(700.0, 13.0)), geometry(), 100.0, now);
    }
    assert_eq!(slow.shown(), fast.shown());
    assert!((slow.shown().unwrap() - 0.7).abs() < 1e-6);
}

#[test]
fn preview_time_is_the_single_value_for_seek_and_tooltip() {
    let start = Instant::now();
    let mut state = SeekBarState::default();
    state.begin(0.0);
    // While moving, the seek target is exactly the painted thumb time.
    let moving = state
        .update(Some(Pos2::new(500.0, 13.0)), geometry(), 100.0, start)
        .unwrap();
    let painted = position_from_fraction(state.shown().unwrap(), 100.0);
    assert!((moving.time - painted).abs() < 1e-4);
    // Once settled, both snap to the absolute cursor target.
    let settled = state
        .update(
            Some(Pos2::new(500.0, 13.0)),
            geometry(),
            100.0,
            start + PREVIEW_SETTLE + Duration::from_millis(1),
        )
        .unwrap();
    assert_eq!(settled.time, 50.0);
    assert_eq!(state.shown().unwrap(), 0.5);
}

#[test]
fn drag_keeps_the_last_cursor_when_it_leaves_the_window() {
    let now = Instant::now();
    let mut state = SeekBarState::default();
    state.begin(0.0);
    state.update(Some(Pos2::new(700.0, 13.0)), geometry(), 100.0, now);
    // Pointer disappears (outside the window): the thumb stays put.
    state.update(None, geometry(), 100.0, now);
    assert!((state.preview().unwrap() - 70.0).abs() < 1e-3);
    assert_eq!(state.cursor_x(), Some(700.0));
}

#[test]
fn escape_cancels_the_drag_back_to_its_origin() {
    let mut state = SeekBarState::default();
    state.begin(42.0);
    let _ = state.update(
        Some(Pos2::new(600.0, 13.0)),
        geometry(),
        100.0,
        Instant::now(),
    );
    assert_ne!(state.preview(), Some(42.0));
    assert_eq!(state.cancel(), Some(42.0));
    assert!(!state.is_dragging());
    assert_eq!(state.finish(), None);
}

#[test]
fn thumb_glides_to_the_cursor_without_teleporting() {
    let start = Instant::now();
    let mut state = SeekBarState::default();
    state.begin(0.0);
    // First frame snaps.
    state.update(Some(Pos2::new(500.0, 13.0)), geometry(), 100.0, start);
    assert!((state.shown().unwrap() - 0.5).abs() < 1e-6);
    // A jump to 900 px is seen sliding: a few frames later it is on its
    // way, neither stuck nor teleported, and it never overshoots.
    let mut previous = state.shown().unwrap();
    let mut early = None;
    for i in 1..=90 {
        let now = start + Duration::from_millis(16 * i);
        state.update(Some(Pos2::new(900.0, 13.0)), geometry(), 100.0, now);
        let shown = state.shown().unwrap();
        assert!(shown >= previous, "the thumb must not jump back");
        assert!(shown <= 0.9 + f32::EPSILON, "no overshoot: {shown}");
        if i == 5 {
            early = Some(shown);
        }
        previous = shown;
    }
    let early = early.unwrap();
    assert!(early > 0.5 && early < 0.9, "the thumb glides: {early}");
    // Once the cursor stops it settles exactly on the cursor x.
    assert!((state.shown().unwrap() - 0.9).abs() < 1e-6);
}

#[test]
fn chapter_markers_merge_below_four_pixels() {
    // On a 1000 px bar 0.002 is 2 px apart, 0.01 is 10 px.
    let merged = group_markers(&[0.10, 0.102, 0.104, 0.20], 1000.0, 4.0);
    assert_eq!(merged, vec![0.10, 0.20]);
    let kept = group_markers(&[0.10, 0.12], 1000.0, 4.0);
    assert_eq!(kept, vec![0.10, 0.12]);
    assert!(group_markers(&[], 1000.0, 4.0).is_empty());
}

#[test]
fn chapter_lookup_and_percent_jumps() {
    let chapters = vec![
        ChapterMark {
            time: 0.0,
            title: "Intro".into(),
        },
        ChapterMark {
            time: 30.0,
            title: "Main".into(),
        },
    ];
    assert_eq!(
        chapter_at(&chapters, 12.0).map(|c| c.title.as_str()),
        Some("Intro")
    );
    assert_eq!(
        chapter_at(&chapters, 45.0).map(|c| c.title.as_str()),
        Some("Main")
    );
    assert_eq!(percent_target(0, 100.0), Some(0.0));
    assert_eq!(percent_target(5, 100.0), Some(50.0));
    assert_eq!(percent_target(9, 100.0), Some(90.0));
    assert_eq!(percent_target(9, 0.0), None);
    assert_eq!(percent_target(10, 100.0), None);
}

fn drive(
    ctx: &egui::Context,
    state: &mut SeekBarState,
    events: Vec<egui::Event>,
    duration: f64,
) -> SeekBarOutput {
    drive_with(ctx, state, events, duration, None)
}

fn drive_with(
    ctx: &egui::Context,
    state: &mut SeekBarState,
    events: Vec<egui::Event>,
    duration: f64,
    preview_image: Option<TooltipImage<'_>>,
) -> SeekBarOutput {
    drive_at(ctx, state, events, duration, preview_image, Instant::now())
}

fn drive_at(
    ctx: &egui::Context,
    state: &mut SeekBarState,
    events: Vec<egui::Event>,
    duration: f64,
    preview_image: Option<TooltipImage<'_>>,
    now: Instant,
) -> SeekBarOutput {
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 200.0))),
        events,
        ..egui::RawInput::default()
    };
    let mut output = SeekBarOutput::default();
    let mut full = ctx.run_ui(raw, |ui| {
        output = seek_bar_ui_ex(
            ui,
            state,
            SeekBarInput {
                position: 0.0,
                duration,
                ab: None,
                chapters: &[],
                config: SeekBarConfig::default(),
                enabled: true,
                disabled_hint: None,
                show_remaining: false,
                preview_image,
                video_rect: None,
                tooltip_bottom: None,
                now,
            },
        );
    });
    full.textures_delta.clear();
    output
}

fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn track_rect_is_recorded_for_the_app_hover_lookup() {
    let ctx = egui::Context::default();
    let mut state = SeekBarState::default();
    assert_eq!(state.track_rect(), None);
    let _ = drive(&ctx, &mut state, Vec::new(), 100.0);
    let rect = state.track_rect().expect("track rect recorded");
    assert!(rect.width() > 0.0 && rect.height() > 0.0);
    // The app turns a pointer x over this rect into the same time the bar uses.
    let t = target_from_pointer(rect.center().x, rect, 100.0);
    assert!(
        (t - 50.0).abs() < 1.0,
        "center of the track is mid-video: {t}"
    );
}

#[test]
fn widget_click_commits_exact_and_stops_after_release() {
    let ctx = egui::Context::default();
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    drive(&ctx, &mut state, vec![], 100.0);
    drive(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(at(600.0)),
            button(at(600.0), true),
        ],
        100.0,
    );
    let output = drive(&ctx, &mut state, vec![button(at(600.0), false)], 100.0);
    let target = output.commit.expect("a click commits an exact seek");
    assert!(target > 50.0 && target <= 100.0, "target = {target}");
    // No further seek after the release (hover may still show a tooltip).
    let idle = drive(&ctx, &mut state, vec![], 100.0);
    assert_eq!((idle.commit, idle.cancel_restore), (None, None));
}

#[test]
fn widget_drag_previews_then_commits_once() {
    let ctx = egui::Context::default();
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    drive(&ctx, &mut state, vec![], 100.0);
    drive(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(at(300.0)),
            button(at(300.0), true),
        ],
        100.0,
    );
    let output = drive(
        &ctx,
        &mut state,
        vec![egui::Event::PointerMoved(at(500.0))],
        100.0,
    );
    assert!(state.is_dragging(), "moving with the button down drags");
    assert!(
        output.drag_started,
        "the drag start is reported so the app can pause"
    );
    assert!(
        output.preview.is_some(),
        "dragging previews a keyframe seek"
    );
    // Contract: while dragging the tooltip and the overlay show the same
    // time (hence the same thumbnail).
    assert_eq!(
        output.preview.map(|preview| preview.time),
        output.cursor_time
    );
    let output = drive(&ctx, &mut state, vec![button(at(500.0), false)], 100.0);
    assert!(output.commit.is_some(), "release commits the exact seek");
    assert!(
        output.drag_released,
        "the release is reported so playback can resume"
    );
    assert!(!state.is_dragging());
    let idle = drive(&ctx, &mut state, vec![], 100.0);
    assert_eq!((idle.commit, idle.cancel_restore), (None, None));
}

fn test_texture(ctx: &egui::Context) -> egui::TextureHandle {
    ctx.load_texture(
        "seek-tooltip-test",
        egui::ColorImage::from_rgba_unmultiplied([1, 1], &[255, 255, 255, 255]),
        egui::TextureOptions::NEAREST,
    )
}

#[test]
fn widget_click_commits_to_the_shown_image_time() {
    let ctx = egui::Context::default();
    let texture = test_texture(&ctx);
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    drive(&ctx, &mut state, vec![], 100.0);
    drive(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(at(600.0)),
            button(at(600.0), true),
        ],
        100.0,
    );
    // The exact tooltip image is at 76.5 s: the click goes there, not to
    // the cursor's ~76.9 s.
    let output = drive_with(
        &ctx,
        &mut state,
        vec![button(at(600.0), false)],
        100.0,
        Some(TooltipImage {
            time: 76.5,
            current: true,
            texture: &texture,
        }),
    );
    assert_eq!(output.commit, Some(76.5));
    // Regression: cursor_time must stay the REAL pointer time, not the
    // image time, or the app would keep requesting the same image forever.
    let cursor = output.cursor_time.unwrap();
    assert!((cursor - 76.5).abs() > 0.1, "cursor_time = {cursor}");
}

#[test]
fn widget_click_ignores_a_stale_image_time() {
    let ctx = egui::Context::default();
    let texture = test_texture(&ctx);
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    drive(&ctx, &mut state, vec![], 100.0);
    drive(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(at(600.0)),
            button(at(600.0), true),
        ],
        100.0,
    );
    // A stale image is still drawn (no blinking) but cannot decide the
    // click: the cursor wins.
    let output = drive_with(
        &ctx,
        &mut state,
        vec![button(at(600.0), false)],
        100.0,
        Some(TooltipImage {
            time: 5.0,
            current: false,
            texture: &texture,
        }),
    );
    let target = output.commit.unwrap();
    assert!(target > 50.0, "target = {target}");
}

#[test]
fn widget_wheel_moves_the_overlay_away_from_the_tooltip() {
    let ctx = egui::Context::default();
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    drive(&ctx, &mut state, vec![], 100.0);
    drive(
        &ctx,
        &mut state,
        vec![egui::Event::PointerMoved(at(600.0))],
        100.0,
    );
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::Vec2::new(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };
    let output = drive(&ctx, &mut state, vec![wheel], 100.0);
    assert!(output.wheel_started, "the first notch starts a scrub");
    let preview = output.preview.expect("the overlay gets a preview").time;
    let cursor = output.cursor_time.expect("the tooltip follows the cursor");
    // Contract: wheeling keeps the tooltip on the pointer while the
    // overlay follows the wheel target (~76 s pointer vs 0-5 s target).
    assert!(
        (preview - cursor).abs() > 1.0,
        "preview {preview} vs cursor {cursor}"
    );
}

#[test]
fn widget_wheel_release_commits_the_wheel_target_not_the_cursor() {
    let ctx = egui::Context::default();
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    let start = Instant::now();
    drive_at(&ctx, &mut state, vec![], 100.0, None, start);
    drive_at(
        &ctx,
        &mut state,
        vec![egui::Event::PointerMoved(at(600.0))],
        100.0,
        None,
        start,
    );
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::Vec2::new(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };
    let output = drive_at(
        &ctx,
        &mut state,
        vec![wheel],
        100.0,
        None,
        start + Duration::from_millis(10),
    );
    let cursor = output.cursor_time.expect("tooltip follows the cursor");
    let preview = output.preview.expect("overlay follows the wheel").time;
    assert!(
        (preview - cursor).abs() > 1.0,
        "wheel moved away from the cursor"
    );
    // Stop wheeling: the session settles and commits.
    let release = drive_at(
        &ctx,
        &mut state,
        vec![],
        100.0,
        None,
        start + Duration::from_millis(10) + WHEEL_SETTLE + Duration::from_millis(1),
    );
    assert!(release.wheel_released);
    // Regression: on the release frame the app turns the preview into the
    // WYSIWYG commit target (via the overlay image), so it must still be
    // the wheel position, never the cursor.
    let release_preview = release.preview.expect("preview on release").time;
    assert!(
        (release_preview - cursor).abs() > 1.0,
        "release preview {release_preview} jumped to the cursor {cursor}"
    );
    let committed = release.commit.expect("the wheel session commits");
    assert!(committed < 10.0, "committed {committed}");
}

#[test]
fn widget_escape_cancels_a_drag() {
    let ctx = egui::Context::default();
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    drive(&ctx, &mut state, vec![], 100.0);
    drive(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(at(300.0)),
            button(at(300.0), true),
        ],
        100.0,
    );
    drive(
        &ctx,
        &mut state,
        vec![egui::Event::PointerMoved(at(500.0))],
        100.0,
    );
    let output = drive(
        &ctx,
        &mut state,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        100.0,
    );
    assert_eq!(output.cancel_restore, Some(0.0));
    assert_eq!(output.commit, None);
    assert!(!state.is_dragging());
}

#[test]
fn widget_with_unknown_duration_emits_nothing() {
    let ctx = egui::Context::default();
    let mut state = SeekBarState::default();
    let at = |x: f32| Pos2::new(x, 13.0);
    drive(&ctx, &mut state, vec![], 0.0);
    drive(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(at(600.0)),
            button(at(600.0), true),
        ],
        0.0,
    );
    let output = drive(&ctx, &mut state, vec![button(at(600.0), false)], 0.0);
    assert_eq!(
        (output.preview, output.commit, output.cancel_restore),
        (None, None, None)
    );
    assert!(!state.is_dragging());
}

#[test]
fn ab_region_needs_both_valid_marks() {
    assert_eq!(ab_region(AbLoop { a: 2.0, b: None }, 10.0), None);
    assert_eq!(
        ab_region(
            AbLoop {
                a: 2.0,
                b: Some(8.0)
            },
            10.0
        ),
        Some((0.2, 0.8))
    );
    // B before A is not a region.
    assert_eq!(
        ab_region(
            AbLoop {
                a: 8.0,
                b: Some(2.0)
            },
            10.0
        ),
        None
    );
    assert_eq!(
        ab_region(
            AbLoop {
                a: 2.0,
                b: Some(8.0)
            },
            0.0
        ),
        None
    );
}

#[test]
fn ab_key_cycles_a_then_b_then_clear() {
    assert_eq!(ab_cycle_step(None), AbCycleStep::SetA);
    assert_eq!(
        ab_cycle_step(Some(AbLoop { a: 2.0, b: None })),
        AbCycleStep::SetB
    );
    assert_eq!(
        ab_cycle_step(Some(AbLoop {
            a: 2.0,
            b: Some(8.0)
        })),
        AbCycleStep::Clear
    );
}

#[test]
fn tooltip_is_a_fifth_of_the_video_surface_above_the_panel() {
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    let video = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1000.0, 500.0));
    let bottom = 700.0;
    let rect = tooltip_rect(video, 500.0, bottom, screen);
    assert_eq!(rect.size(), video.size() / 5.0);
    assert_eq!(rect.bottom(), bottom);
    assert_eq!(rect.center().x, 500.0);
    // Near the right edge it stays inside the screen.
    let rect = tooltip_rect(video, 1199.0, bottom, screen);
    assert!(screen.contains_rect(rect));
    // Portrait surface: the size budget still follows the surface; the
    // painted frame hugs the image inside it (tooltip_image_rect).
    let portrait = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 800.0));
    let rect = tooltip_rect(portrait, 300.0, bottom, screen);
    assert_eq!(rect.size(), portrait.size() / 5.0);
}

#[test]
fn tooltip_image_frame_hugs_the_image_and_scales_with_the_surface() {
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    let video = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1000.0, 500.0));
    let image = Vec2::new(1920.0, 1080.0); // the video's own aspect
    let rect = tooltip_image_rect(video, 500.0, 700.0, screen, image);
    assert_eq!(rect.bottom(), 700.0);
    assert_eq!(rect.center().x, 500.0);
    // No black bars: the frame has the image aspect.
    assert!((rect.width() / rect.height() - image.x / image.y).abs() < 1e-4);
    // It never exceeds the 1:5 surface budget.
    assert!(rect.width() <= video.width() / 5.0 + 0.01);
    assert!(rect.height() <= video.height() / 5.0 + 0.01);
    // Proportional to the video surface: doubling it doubles the frame.
    let big_video = Rect::from_min_size(video.min, video.size() * 2.0);
    let big = tooltip_image_rect(big_video, 500.0, 700.0, screen, image);
    assert!((big.width() - 2.0 * rect.width()).abs() < 0.5);
    assert!((big.height() - 2.0 * rect.height()).abs() < 0.5);
    // Near the right edge it stays inside the screen.
    let edge = tooltip_image_rect(video, 1199.0, 700.0, screen, image);
    assert!(screen.contains_rect(edge));
}

#[test]
fn tooltip_shadow_matches_muffin_and_border_is_one_pixel() {
    let ctx = egui::Context::default();
    let texture = ctx.load_texture(
        "thumb",
        egui::ColorImage::filled([16, 9], Color32::RED),
        egui::TextureOptions::LINEAR,
    );
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        },
        |_ui| {
            show_seek_tooltip(
                &ctx,
                SeekTooltip {
                    anchor: Pos2::new(400.0, 100.0),
                    time: 5.0,
                    chapters: &[],
                    thumbnail: Some(&texture),
                    video_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 450.0))),
                    bottom: 200.0,
                    accent: Color32::WHITE,
                },
            );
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
    // Muffin focused window shadow: 10 px blur, 3 px down, half opacity.
    let shadow_index = rects
        .iter()
        .position(|rect| rect.blur_width > 0.0)
        .expect("shadow");
    let shadow = &rects[shadow_index];
    assert_eq!(shadow.blur_width, 10.0);
    assert_eq!(shadow.fill.a(), 128);
    assert!(shadow.brush.is_none());
    // The opaque image is painted after the shadow, hugging it.
    let image_index = rects
        .iter()
        .position(|rect| rect.brush.is_some())
        .expect("image");
    assert!(shadow_index < image_index);
    // The border around the image is 1 px.
    let border = rects
        .iter()
        .find(|rect| rect.stroke.width > 0.0)
        .expect("border");
    assert_eq!(border.stroke.width, 1.0);
}

#[test]
fn golden_radius_is_a_small_scaled_fraction() {
    // Proportional to the size...
    let small = golden_radius(Vec2::new(200.0, 100.0));
    let large = golden_radius(Vec2::new(400.0, 200.0));
    assert!((large - 2.0 * small).abs() < 1e-3);
    // ...based on the short side...
    assert_eq!(
        golden_radius(Vec2::new(300.0, 100.0)),
        golden_radius(Vec2::new(100.0, 300.0))
    );
    // ...subtle (a few percent, not a pill)...
    assert!(
        small > 100.0 * 0.03 && small < 100.0 * 0.1,
        "radius = {small}"
    );
    // ...and exactly the golden fraction.
    let expected = 216.0 * std::f32::consts::GOLDEN_RATIO.powi(-6);
    assert!((golden_radius(Vec2::new(216.0, 216.0)) - expected).abs() < 1e-2);
    assert_eq!(golden_radius(Vec2::ZERO), 0.0);
}

fn wheel_target(position: f64, duration: f64, step: f64, notches: i32) -> f64 {
    (position + notches as f64 * step).clamp(0.0, duration.max(0.0))
}

impl SeekBarState {
    /// Last known cursor x, kept even when the pointer leaves the window.
    fn cursor_x(&self) -> Option<f32> {
        self.cursor.last().map(|cursor| cursor.x)
    }
}
