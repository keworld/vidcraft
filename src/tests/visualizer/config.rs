//! Tests for `src/visualizer/config.rs`.
use super::*;

fn settings() -> Settings {
    Settings::with_defaults()
}

#[test]
fn reads_the_registered_defaults() {
    let config = VisualizerConfig::read(&settings());
    assert!(config.enabled);
    assert_eq!(config.theme.id, "aurora");
    assert_eq!(config.bands, 64);
    assert!((config.smoothing - 1.0).abs() < 1e-6);
    assert_eq!(config.fps_limit, 60);
    assert!(config.peak_hold);
}

#[test]
fn clamps_hand_edited_values() {
    let mut settings = settings();
    settings.set(keys::VISUALIZER_BANDS, 1000);
    settings.set(keys::VISUALIZER_SMOOTHING, 99.0);
    settings.set(keys::VISUALIZER_FPS, 1);
    let config = VisualizerConfig::read(&settings);
    assert_eq!(config.bands, MAX_BANDS);
    assert_eq!(config.smoothing, MAX_SMOOTHING);
    assert_eq!(config.fps_limit, MIN_FPS);

    settings.set(keys::VISUALIZER_BANDS, -5);
    settings.set(keys::VISUALIZER_SMOOTHING, 0.0);
    let config = VisualizerConfig::read(&settings);
    assert_eq!(config.bands, MIN_BANDS);
    assert_eq!(config.smoothing, MIN_SMOOTHING);
}

#[test]
fn zero_fps_means_unlimited() {
    let mut settings = settings();
    settings.set(keys::VISUALIZER_FPS, 0);
    assert_eq!(VisualizerConfig::read(&settings).fps_limit, 0);
}

#[test]
fn an_unknown_theme_falls_back_to_the_first() {
    let mut settings = settings();
    settings.set(keys::VISUALIZER_THEME, "does-not-exist");
    assert_eq!(VisualizerConfig::read(&settings).theme, THEMES[0]);
}

#[test]
fn the_default_style_is_bars() {
    assert_eq!(VisualizerConfig::read(&settings()).style, Style::Bars);
}

#[test]
fn every_style_round_trips_and_an_unknown_one_falls_back() {
    for style in Style::ALL {
        assert_eq!(Style::find(style.id()), *style);
        assert!(!style.label().is_empty());
    }
    assert_eq!(Style::find("does-not-exist"), Style::Bars);
}

#[test]
fn the_style_setting_is_read() {
    let mut settings = settings();
    for style in Style::ALL {
        settings.set(keys::VISUALIZER_STYLE, style.id());
        assert_eq!(VisualizerConfig::read(&settings).style, *style);
    }
}

#[test]
fn effects_are_on_by_default_and_follow_the_setting() {
    assert!(VisualizerConfig::read(&settings()).effects);
    let mut settings = settings();
    settings.set(keys::VISUALIZER_EFFECTS, false);
    assert!(!VisualizerConfig::read(&settings).effects);
}

#[test]
fn theme_gradient_hits_both_ends() {
    let theme = THEMES[0];
    assert_eq!(theme.color(0.0), theme.stops[0]);
    assert_eq!(theme.color(1.0), *theme.stops.last().unwrap());
    // Clamped outside 0..=1 and finite in between.
    assert_eq!(theme.color(-1.0), theme.stops[0]);
    assert_eq!(theme.color(2.0), *theme.stops.last().unwrap());
    for step in 0..=10 {
        let color = theme.color(step as f32 / 10.0);
        assert!(color.a() > 0);
    }
}

#[test]
fn every_theme_is_well_formed() {
    let mut ids = std::collections::HashSet::new();
    for theme in THEMES {
        assert!(ids.insert(theme.id), "duplicate theme id {}", theme.id);
        assert!(!theme.label.is_empty());
        assert!(theme.stops.len() >= 2);
        assert_eq!(Theme::find(theme.id), *theme);
    }
}
