//! Tests for `src/ui/playlist_panel`.
use super::grid::{
    image_height, remove_button_rect, CAPTION_HEIGHT, CELL_ZOOM_STEP, DEFAULT_CELL_WIDTH,
    IMAGE_ASPECT, MAX_CELL_WIDTH, MIN_CELL_WIDTH, PREVIEW_PERSIST_DELAY,
};
use super::*;

#[test]
fn repeat_cycles_like_the_source_button() {
    assert_eq!(next_repeat(RepeatMode::Off), RepeatMode::All);
    assert_eq!(next_repeat(RepeatMode::All), RepeatMode::One);
    assert_eq!(next_repeat(RepeatMode::One), RepeatMode::Off);
    assert_eq!(repeat_label(RepeatMode::All), "Repeat: Playlist");
}

#[test]
fn repeat_icon_uses_the_one_variant_only_for_repeat_one() {
    assert_eq!(repeat_icon(RepeatMode::Off), "repeat");
    assert_eq!(repeat_icon(RepeatMode::All), "repeat");
    assert_eq!(repeat_icon(RepeatMode::One), "repeat-1");
}

#[test]
fn remove_button_sits_in_the_top_right_corner_with_a_4px_margin() {
    let item = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(120.0, 90.0));
    let button = remove_button_rect(item, 18.0);
    assert_eq!(button.size(), egui::vec2(18.0, 18.0));
    assert!((item.right() - button.right() - 4.0).abs() < f32::EPSILON);
    assert!((button.top() - item.top() - 4.0).abs() < f32::EPSILON);
    // Overlaps the preview area (the image starts at the item top).
    assert!(button.intersects(item));
}

#[test]
fn panel_runs_headless_and_reports_no_requests() {
    let ctx = egui::Context::default();
    let mut playlist = Playlist::new();
    playlist.append_item("/media/a.mp4", "", None);
    let mut order = PlaybackOrder::new(1);
    let mut state = PlaylistPanelState::default();
    let mut requests = Vec::new();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        requests = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
    });
    output.textures_delta.clear();
    assert!(requests.is_empty());

    // The collapsed strip is drawn by the app as a floating toggle, not
    // by this panel; the panel itself only runs expanded.
}

#[test]
fn the_minimum_width_fits_the_action_row_on_one_line() {
    let ctx = egui::Context::default();
    let mut playlist = Playlist::new();
    playlist.append_item("/media/a.mp4", "", None);
    let mut order = PlaybackOrder::new(1);
    let mut state = PlaylistPanelState::default();
    let mut run = |state: &mut PlaylistPanelState, width: f32| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(width);
            ui.set_height(600.0);
            let _ = playlist_panel(ui, &mut playlist, &mut order, state, 0.85);
        });
        output.textures_delta.clear();
    };
    run(&mut state, 900.0);
    let min = state.min_width;
    assert!(min > 100.0, "min = {min}");
    // At exactly the minimum the row still fits: the measurement is
    // stable instead of shrinking (a wrap would make it smaller).
    run(&mut state, min);
    assert_eq!(state.min_width, min);
}

/// Manual probe: does the measured minimum stay put when squeezed?
/// Run: cargo test probe_min_width_sweep -- --ignored --nocapture
#[test]
#[ignore = "manual probe"]
fn probe_min_width_sweep() {
    let ctx = egui::Context::default();
    let mut playlist = Playlist::new();
    playlist.append_item("/media/a.mp4", "", None);
    let mut order = PlaybackOrder::new(1);
    let mut state = PlaylistPanelState::default();
    for width in [
        300.0, 260.0, 240.0, 230.0, 222.0, 216.0, 212.0, 210.0, 206.0, 200.0,
    ] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(width);
            ui.set_height(600.0);
            let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
        });
        output.textures_delta.clear();
        eprintln!("width {width:5.1} -> min_width {:5.1}", state.min_width);
    }
}

#[test]
fn filter_matches_title_and_path_case_insensitively() {
    let mut playlist = Playlist::new();
    playlist.append_item("/media/Holiday.mp4", "", None);
    playlist.append_item("/media/work.mp4", "", None);
    assert!(matches_filter(&playlist, 0, "holi"));
    assert!(matches_filter(&playlist, 0, "/MEDIA/"));
    assert!(!matches_filter(&playlist, 1, "holiday"));
    assert!(matches_filter(&playlist, 1, ""));
}

#[test]
fn resizing_only_changes_the_column_count() {
    // The cell geometry is constant whatever the dock width.
    let width = DEFAULT_CELL_WIDTH;
    assert_eq!(cell_height(width), image_height(width) + CAPTION_HEIGHT);
    assert!((width / image_height(width) - IMAGE_ASPECT).abs() < 1e-4);
    // Only how many fixed cells fit changes.
    assert_eq!(grid_columns(50.0, width), 1);
    // Two 112 px cells plus the spacing need 230 px.
    assert_eq!(grid_columns(229.0, width), 1);
    assert_eq!(grid_columns(230.0, width), 2);
    assert_eq!(grid_columns(1000.0, width), 8);
    assert!(grid_columns(2000.0, width) > grid_columns(1000.0, width));
    // Bigger cells (Ctrl+wheel) mean fewer columns in the same width.
    assert_eq!(grid_columns(1000.0, 2.0 * width), 4);
}

#[test]
fn ctrl_wheel_zooms_the_previews_and_clamps() {
    let now = std::time::Instant::now();
    let mut state = PlaylistPanelState::default();
    assert_eq!(state.preview_width, DEFAULT_CELL_WIDTH);
    state.zoom_previews(1, now);
    assert_eq!(state.preview_width, DEFAULT_CELL_WIDTH + CELL_ZOOM_STEP);
    state.zoom_previews(-3, now);
    assert_eq!(
        state.preview_width,
        DEFAULT_CELL_WIDTH - 2.0 * CELL_ZOOM_STEP
    );
    state.zoom_previews(100, now);
    assert_eq!(state.preview_width, MAX_CELL_WIDTH);
    state.zoom_previews(-100, now);
    assert_eq!(state.preview_width, MIN_CELL_WIDTH);
    // A restored value is clamped too.
    assert_eq!(
        PlaylistPanelState::with_preview_width(Some(9999.0)).preview_width,
        MAX_CELL_WIDTH
    );
    assert_eq!(
        PlaylistPanelState::with_preview_width(None).preview_width,
        DEFAULT_CELL_WIDTH
    );
}

#[test]
fn the_zoomed_width_is_persisted_only_after_the_wheel_stops() {
    let now = std::time::Instant::now();
    let mut state = PlaylistPanelState::default();
    state.zoom_previews(2, now);
    assert_eq!(
        state.settled_preview_width(now + PREVIEW_PERSIST_DELAY / 2),
        None
    );
    assert_eq!(
        state.settled_preview_width(now + PREVIEW_PERSIST_DELAY),
        Some(DEFAULT_CELL_WIDTH + 2.0 * CELL_ZOOM_STEP)
    );
    // Taken once: the app saves it a single time.
    assert_eq!(
        state.settled_preview_width(now + PREVIEW_PERSIST_DELAY),
        None
    );
}

#[test]
fn ctrl_wheel_over_the_grid_resizes_the_cells() {
    let ctx = egui::Context::default();
    let mut playlist = Playlist::new();
    playlist.append_item("/media/a.mp4", "", None);
    let mut order = PlaybackOrder::new(1);
    let mut state = PlaylistPanelState::default();
    let base = state.preview_width;
    let mut run = |state: &mut PlaylistPanelState, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(400.0);
            ui.set_height(800.0);
            let _ = playlist_panel(ui, &mut playlist, &mut order, state, 0.85);
        });
        output.textures_delta.clear();
    };
    run(
        &mut state,
        vec![egui::Event::PointerMoved(egui::pos2(200.0, 400.0))],
    );
    let ctrl = egui::Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let wheel = |modifiers| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::Vec2::new(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        modifiers,
    };
    // Ctrl+wheel over the grid zooms.
    run(
        &mut state,
        vec![egui::Event::ModifiersChanged(ctrl), wheel(ctrl)],
    );
    assert!(state.preview_width > base);
    // Plain wheel does not.
    let before = state.preview_width;
    run(
        &mut state,
        vec![
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            wheel(egui::Modifiers::NONE),
        ],
    );
    assert_eq!(state.preview_width, before);
}

#[test]
fn preview_capacity_covers_the_whole_visible_grid() {
    // A small dock stays at the default budget.
    assert_eq!(preview_capacity(2, 400.0, 84.0), 64);
    // A wide dock needs more than the old fixed 64.
    let wide = preview_capacity(9, 1000.0, 54.0);
    assert!(wide > 64, "wide = {wide}");
    assert!(preview_capacity(9, 2000.0, 54.0) > wide);
    assert!(wide >= 9 * (1000.0f32 / 54.0).ceil() as usize);
}

#[test]
fn grid_drop_target_uses_cell_halves() {
    let cell = |index: usize, x: f32, y: f32| {
        (
            index,
            egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(100.0, 60.0)),
        )
    };
    let cells = vec![
        cell(10, 0.0, 0.0),
        cell(11, 106.0, 0.0),
        cell(12, 0.0, 66.0),
    ];
    // Left half inserts before the cell, right half after it.
    assert_eq!(grid_drop_target(&cells, egui::pos2(10.0, 30.0)), 10);
    assert_eq!(grid_drop_target(&cells, egui::pos2(90.0, 30.0)), 11);
    assert_eq!(grid_drop_target(&cells, egui::pos2(180.0, 30.0)), 12);
    // Outside the visible grid: after the last visible cell.
    assert_eq!(grid_drop_target(&cells, egui::pos2(500.0, 500.0)), 13);
    assert_eq!(grid_drop_target(&[], egui::pos2(1.0, 1.0)), 0);
}

/// Performance probe: width sweep like dragging the dock edge.
/// Run: cargo test playlist_resize_benchmark -- --ignored --nocapture
#[test]
#[ignore = "performance benchmark"]
fn playlist_resize_benchmark() {
    use std::time::Instant;
    let mut playlist = Playlist::new();
    for index in 0..2000 {
        let _ = playlist.append_item(&format!("/tmp/clip{index}.mp4"), "", None);
    }
    let mut order = PlaybackOrder::new(1);
    let mut state = PlaylistPanelState::default();
    let ctx = egui::Context::default();
    let mut times = Vec::new();
    for width in (200..=900).step_by(5) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            ..Default::default()
        };
        let start = Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(width as f32);
            ui.set_height(700.0);
            let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
        });
        output.textures_delta.clear();
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let mut sorted = times;
    sorted.sort_by(|a, b| a.total_cmp(b));
    println!(
        "playlist resize sweep (2000 items, 200..900 px): p50={:.2} ms p95={:.2} ms max={:.2} ms",
        crate::perf::percentile(&sorted, 0.5),
        crate::perf::percentile(&sorted, 0.95),
        sorted.last().copied().unwrap_or(0.0)
    );
}

/// Performance probe (Phase 10): lays out a 10 000-item playlist.
/// Run: cargo test --release playlist_layout_benchmark -- --ignored --nocapture
#[test]
#[ignore = "performance benchmark"]
fn playlist_layout_benchmark_10k() {
    use std::time::Instant;
    let mut playlist = Playlist::new();
    for index in 0..10_000 {
        let _ = playlist.append_item(&format!("/tmp/clip{index}.mp4"), "", None);
    }
    let mut order = PlaybackOrder::new(1);
    let mut state = PlaylistPanelState::default();
    let ctx = egui::Context::default();
    let mut times = Vec::new();
    for frame in 0..12 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 800.0),
            )),
            ..Default::default()
        };
        let start = Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(400.0);
            let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
        });
        output.textures_delta.clear();
        if frame >= 2 {
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let mut sorted = times;
    sorted.sort_by(|a, b| a.total_cmp(b));
    println!(
        "playlist 10k rows: p50={:.2} ms p95={:.2} ms max={:.2} ms",
        crate::perf::percentile(&sorted, 0.5),
        crate::perf::percentile(&sorted, 0.95),
        sorted.last().copied().unwrap_or(0.0)
    );
}

#[test]
fn filmstrip_geometry_matches_35mm_film() {
    let geometry = grid::film_geometry(350.0).expect("standard geometry");
    // 1 mm of film = 10 px, at two thirds of the physical scale.
    let mm = 10.0 * 2.0 / 3.0;
    assert!((geometry.hole.x - 2.794 * mm).abs() < 0.01);
    assert!((geometry.hole.y - 1.854 * mm).abs() < 0.01);
    assert!((geometry.pitch - 4.7498 * mm).abs() < 0.01);
    assert!((geometry.strip - 4.794 * mm).abs() < 0.01);
    // Too small to read as film.
    assert!(grid::film_geometry(8.0).is_none());
}

#[test]
fn filmstrip_holes_are_centered_and_never_touch_the_edges() {
    let (height, hole, pitch) = (63.0, 5.9, 15.2);
    let offsets = grid::hole_offsets(height, hole, pitch);
    assert!(offsets.len() >= 3);
    let first = offsets[0];
    let last = offsets[offsets.len() - 1] + hole;
    // Equal margins top and bottom, both inside the strip.
    assert!(first >= 0.0);
    assert!((first - (height - last)).abs() < 0.01);
    // A strip shorter than one hole has no holes.
    assert!(grid::hole_offsets(4.0, hole, pitch).is_empty());
}

/// Performance probe: wheel scrolling through a 10 000-item playlist.
/// Run: cargo test --release playlist_scroll_benchmark -- --ignored --nocapture
#[test]
#[ignore = "performance benchmark"]
fn playlist_scroll_benchmark_10k() {
    use std::time::Instant;
    let mut playlist = Playlist::new();
    for index in 0..10_000 {
        let _ = playlist.append_item(
            &format!("/tmp/clip{index}.mp4"),
            &format!("Video clip number {index} with a fairly long title"),
            None,
        );
    }
    let mut order = PlaybackOrder::new(1);
    let mut state = PlaylistPanelState::default();
    let ctx = egui::Context::default();
    let mut times = Vec::new();
    for frame in 0..300 {
        // The pointer rests over the grid; every frame after warm-up turns
        // the wheel one notch.
        let mut events = vec![egui::Event::PointerMoved(egui::pos2(200.0, 400.0))];
        if frame >= 30 {
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -40.0),
                modifiers: egui::Modifiers::default(),
                phase: egui::TouchPhase::Move,
            });
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let start = Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(400.0);
            let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
        });
        output.textures_delta.clear();
        if frame >= 30 {
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    times.sort_by(|a, b| a.total_cmp(b));
    println!(
        "playlist scroll 10k (wheel): p50={:.2} ms p95={:.2} ms max={:.2} ms",
        crate::perf::percentile(&times, 0.5),
        crate::perf::percentile(&times, 0.95),
        times.last().copied().unwrap_or(0.0)
    );
}
