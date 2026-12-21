//! Tests for `src/ui/icons`.
use super::*;
use crate::actions::ACTIONS;

#[test]
fn every_embedded_icon_parses() {
    for (name, _) in ICONS {
        let geometry = geometry(name).unwrap_or_else(|| panic!("{name} did not parse"));
        assert!(!geometry.polylines.is_empty(), "{name} has no paths");
        assert!(geometry.stroke_width > 0.0, "{name} has no stroke width");
    }
}

#[test]
fn every_action_has_an_icon() {
    for action in ACTIONS {
        let name = action_icon(action.id, true, true);
        assert!(geometry(name).is_some(), "{}: {name}", action.id);
    }
}

#[test]
fn repeat_one_has_its_own_icon() {
    assert_eq!(action_icon("playback.repeatOne", false, false), "repeat-1");
    assert_eq!(action_icon("playback.repeatAll", false, false), "repeat");
}

#[test]
fn play_pause_swaps_icon() {
    assert_eq!(action_icon("playback.playPause", false, false), "play");
    assert_eq!(action_icon("playback.playPause", true, false), "pause");
    assert_eq!(action_icon("audio.mute", false, false), "volume-2");
    assert_eq!(action_icon("audio.mute", false, true), "volume-x");
}

/// Performance probe (Phase 10): 1000 icon draws per frame.
/// Run: cargo test --release icon_draw_benchmark -- --ignored --nocapture
#[test]
#[ignore = "performance benchmark"]
fn icon_draw_benchmark() {
    use std::time::Instant;
    let ctx = egui::Context::default();
    let mut times = Vec::new();
    for frame in 0..12 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        };
        let start = Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            for index in 0..1000 {
                let x = (index % 40) as f32 * 18.0;
                let y = (index / 40) as f32 * 18.0;
                draw_icon(
                    ui,
                    "play",
                    Rect::from_min_size(Pos2::new(x, y), Vec2::splat(16.0)),
                    Color32::WHITE,
                );
            }
        });
        output.textures_delta.clear();
        if frame >= 2 {
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let mut sorted = times;
    sorted.sort_by(|a, b| a.total_cmp(b));
    println!(
        "1000 icon draws: p50={:.2} ms p95={:.2} ms max={:.2} ms",
        crate::perf::percentile(&sorted, 0.5),
        crate::perf::percentile(&sorted, 0.95),
        sorted.last().copied().unwrap_or(0.0)
    );
}
