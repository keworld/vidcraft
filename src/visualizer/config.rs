//! Visualizer settings and themes, read from the flat settings store.
//!
//! Every value has a registered default (settings.rs) and is clamped to the
//! range the UI offers, so a hand-edited config file can never break the
//! analysis or the drawing.

use egui::Color32;

use crate::settings::{keys, Settings};

pub const MIN_BANDS: usize = 8;
pub const MAX_BANDS: usize = 128;
pub const MIN_SMOOTHING: f32 = 0.25;
pub const MAX_SMOOTHING: f32 = 2.0;
pub const MIN_FPS: u32 = 10;
pub const MAX_FPS: u32 = 240;

/// One bar theme: a background and a gradient across the band index.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub id: &'static str,
    pub label: &'static str,
    pub background: Color32,
    /// Gradient stops from the lowest to the highest band (2 or 3).
    pub stops: &'static [Color32],
}

/// All themes offered by the preferences dialog.
pub const THEMES: &[Theme] = &[
    Theme {
        id: "aurora",
        label: "Aurora",
        background: Color32::from_rgb(8, 10, 20),
        stops: &[
            Color32::from_rgb(0, 224, 184),
            Color32::from_rgb(122, 92, 255),
            Color32::from_rgb(255, 92, 158),
        ],
    },
    Theme {
        id: "sunset",
        label: "Sunset",
        background: Color32::from_rgb(20, 8, 10),
        stops: &[
            Color32::from_rgb(255, 196, 0),
            Color32::from_rgb(255, 94, 58),
            Color32::from_rgb(199, 0, 90),
        ],
    },
    Theme {
        id: "ocean",
        label: "Ocean",
        background: Color32::from_rgb(4, 12, 24),
        stops: &[
            Color32::from_rgb(144, 224, 239),
            Color32::from_rgb(0, 150, 199),
            Color32::from_rgb(3, 4, 94),
        ],
    },
    Theme {
        id: "mono",
        label: "Mono",
        background: Color32::from_rgb(12, 12, 14),
        stops: &[
            Color32::from_rgb(255, 255, 255),
            Color32::from_rgb(150, 150, 158),
        ],
    },
];

impl Theme {
    /// The theme with this id, else the first one (never panics on a stale
    /// config value).
    pub fn find(id: &str) -> Theme {
        THEMES
            .iter()
            .find(|theme| theme.id == id)
            .copied()
            .unwrap_or(THEMES[0])
    }

    /// Gradient color at `fraction` in 0..=1 across the stops.
    pub fn color(&self, fraction: f32) -> Color32 {
        let stops = self.stops;
        if stops.is_empty() {
            return Color32::WHITE;
        }
        if stops.len() == 1 {
            return stops[0];
        }
        let fraction = fraction.clamp(0.0, 1.0);
        let span = (stops.len() - 1) as f32;
        let scaled = fraction * span;
        let index = (scaled.floor() as usize).min(stops.len() - 2);
        let t = scaled - index as f32;
        lerp_color(stops[index], stops[index + 1], t)
    }
}

/// Linear interpolation between two opaque sRGB colors.
fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Effective visualizer settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisualizerConfig {
    pub enabled: bool,
    pub style: Style,
    /// Animated ambience (flowing colors, glow, particles, ripples).
    pub effects: bool,
    pub theme: Theme,
    pub bands: usize,
    /// Time-constant multiplier: > 1 is smoother (slower), < 1 snappier.
    pub smoothing: f32,
    /// Repaint cap while running; 0 = unlimited.
    pub fps_limit: u32,
    pub peak_hold: bool,
}

impl VisualizerConfig {
    pub fn read(settings: &Settings) -> Self {
        let fps = settings.int_setting(keys::VISUALIZER_FPS);
        let fps = u32::try_from(fps).unwrap_or(0);
        Self {
            enabled: settings.bool_setting(keys::VISUALIZER_ENABLED),
            style: Style::find(settings.str_setting(keys::VISUALIZER_STYLE)),
            effects: settings.bool_setting(keys::VISUALIZER_EFFECTS),
            theme: Theme::find(settings.str_setting(keys::VISUALIZER_THEME)),
            bands: (settings.int_setting(keys::VISUALIZER_BANDS).max(0) as usize)
                .clamp(MIN_BANDS, MAX_BANDS),
            smoothing: (settings.f64_setting(keys::VISUALIZER_SMOOTHING) as f32)
                .clamp(MIN_SMOOTHING, MAX_SMOOTHING),
            fps_limit: if fps == 0 {
                0
            } else {
                fps.clamp(MIN_FPS, MAX_FPS)
            },
            peak_hold: settings.bool_setting(keys::VISUALIZER_PEAK_HOLD),
        }
    }
}

/// How the analyzed spectrum is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// Frequency bars, one per band (the MVP default).
    #[default]
    Bars,
    /// Time-domain waveform line.
    Waveform,
    /// Bands arranged around a circle.
    Radial,
}

impl Style {
    /// Every style, in menu order.
    pub const ALL: &'static [Style] = &[Style::Bars, Style::Waveform, Style::Radial];

    /// Stable settings id.
    pub fn id(self) -> &'static str {
        match self {
            Style::Bars => "bars",
            Style::Waveform => "waveform",
            Style::Radial => "radial",
        }
    }

    /// Human label for menus.
    pub fn label(self) -> &'static str {
        match self {
            Style::Bars => "Bars",
            Style::Waveform => "Waveform",
            Style::Radial => "Radial",
        }
    }

    /// Parse a settings value, falling back to the default style.
    pub fn find(id: &str) -> Style {
        Self::ALL
            .iter()
            .copied()
            .find(|style| style.id() == id)
            .unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "../tests/visualizer/config.rs"]
mod tests;
