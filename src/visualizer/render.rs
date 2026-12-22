//! Spectrum drawing styles (bars, waveform, radial), per-band smoothing and
//! peak hold.
//!
//! Smoothing and peak state are frame-rate independent: every step uses the
//! elapsed time, so a 30 fps and a 120 fps display animate the same.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

use egui::{pos2, vec2, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke};

use super::config::{Style, Theme, VisualizerConfig};

/// Attack time constant (rising bar) at smoothing 1.0.
pub const TAU_ATTACK: f32 = 0.015;
/// Release time constant (falling bar) at smoothing 1.0.
pub const TAU_RELEASE: f32 = 0.150;
/// Peak hold time before the peak marker decays.
pub const PEAK_HOLD_S: f32 = 0.6;
/// Peak decay speed (levels per second) after the hold.
pub const PEAK_DECAY: f32 = 1.2;
/// Bars this close to their target are snapped (stops the repaint loop).
pub const SNAP: f32 = 0.002;
/// Tallest bar, as a fraction of the area height.
pub const BAR_HEIGHT_FRACTION: f32 = 0.75;
/// Minimum painted bar height so silence still shows a baseline.
pub const BAR_MIN_HEIGHT: f32 = 2.0;
/// Peak marker line height.
const PEAK_LINE_HEIGHT: f32 = 2.0;

/// One exponential-approach step: fast rise, slow fall (spec §7).
pub fn smooth(current: f32, target: f32, dt: f32, smoothing: f32) -> f32 {
    if dt <= 0.0 {
        return current;
    }
    let tau = if target > current {
        TAU_ATTACK
    } else {
        TAU_RELEASE
    } * smoothing.max(0.01);
    let next = current + (target - current) * (1.0 - (-dt / tau).exp());
    if (next - target).abs() < SNAP {
        target
    } else {
        next
    }
}

/// Animated bar state: displayed levels, held peaks and their timers.
#[derive(Debug, Default)]
pub struct BarsState {
    levels: Vec<f32>,
    peaks: Vec<f32>,
    hold_left: Vec<f32>,
    last: Option<Instant>,
}

impl BarsState {
    /// Forget everything (new media, disabled).
    pub fn reset(&mut self) {
        self.levels.clear();
        self.peaks.clear();
        self.hold_left.clear();
        self.last = None;
    }

    /// Follow `target` for this frame. Returns whether anything still moves
    /// (the caller keeps repainting until it settles).
    pub fn update(&mut self, target: &[f32], now: Instant, config: &VisualizerConfig) -> bool {
        let dt = self
            .last
            .map(|last| now.saturating_duration_since(last).as_secs_f32())
            .unwrap_or(0.0)
            .min(0.1);
        self.last = Some(now);
        // An empty target means "everything falls to the floor" at the
        // current band count; only a non-empty target can change the count.
        if !target.is_empty() && self.levels.len() != target.len() {
            self.levels = vec![0.0; target.len()];
            self.peaks = vec![0.0; target.len()];
            self.hold_left = vec![0.0; target.len()];
        }
        for index in 0..self.levels.len() {
            let target = target.get(index).copied().unwrap_or(0.0).clamp(0.0, 1.0);
            let level = smooth(self.levels[index], target, dt, config.smoothing);
            self.levels[index] = level;
            if !config.peak_hold {
                self.peaks[index] = level;
                continue;
            }
            if level >= self.peaks[index] {
                self.peaks[index] = level;
                self.hold_left[index] = PEAK_HOLD_S;
            } else if self.hold_left[index] > 0.0 {
                self.hold_left[index] -= dt;
            } else {
                self.peaks[index] = (self.peaks[index] - PEAK_DECAY * dt).max(level);
            }
        }
        !self.settled()
    }

    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    pub fn peaks(&self) -> &[f32] {
        &self.peaks
    }

    /// Everything is at the bottom: no repaint needed.
    pub fn settled(&self) -> bool {
        self.levels.iter().all(|&value| value < SNAP)
            && self.peaks.iter().all(|&value| value < SNAP)
    }
}

/// Gradient position of bar `index` of `count`.
fn band_fraction(index: usize, count: usize) -> f32 {
    if count <= 1 {
        0.0
    } else {
        index as f32 / (count - 1) as f32
    }
}

/// Everything one style draws from.
pub struct SpectrumView<'a> {
    pub levels: &'a [f32],
    pub peaks: &'a [f32],
    pub waveform: &'a [f32],
    pub peak_hold: bool,
    pub theme: &'a Theme,
}

/// Paint the configured style.
pub fn draw(painter: &Painter, area: Rect, style: Style, view: &SpectrumView<'_>) {
    match style {
        Style::Bars => draw_bars(
            painter,
            area,
            view.levels,
            view.peaks,
            view.peak_hold,
            view.theme,
        ),
        Style::Waveform => draw_waveform(painter, area, view.waveform, view.theme),
        Style::Radial => draw_radial(
            painter,
            area,
            view.levels,
            view.peaks,
            view.peak_hold,
            view.theme,
        ),
    }
}

/// Paint the bar spectrum filling `area`.
pub fn draw_bars(
    painter: &Painter,
    area: Rect,
    levels: &[f32],
    peaks: &[f32],
    peak_hold: bool,
    theme: &Theme,
) {
    painter.rect_filled(area, 0.0, theme.background);
    if levels.is_empty() || area.width() <= 0.0 || area.height() <= 0.0 {
        return;
    }
    let slot = area.width() / levels.len() as f32;
    let gap = (slot * 0.15).clamp(0.5, 6.0);
    for (index, &value) in levels.iter().enumerate() {
        let x = area.left() + index as f32 * slot;
        let color = theme.color(band_fraction(index, levels.len()));
        let height =
            (value.clamp(0.0, 1.0) * area.height() * BAR_HEIGHT_FRACTION).max(BAR_MIN_HEIGHT);
        let bar = Rect::from_min_max(
            pos2(x + gap, area.bottom() - height),
            pos2(x + slot - gap, area.bottom()),
        );
        painter.rect_filled(bar, 2.0, color);
        if !peak_hold {
            continue;
        }
        let peak = peaks.get(index).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        if peak <= SNAP {
            continue;
        }
        let y = area.bottom() - (peak * area.height() * BAR_HEIGHT_FRACTION).max(BAR_MIN_HEIGHT);
        let line = Rect::from_min_max(pos2(x + gap, y - PEAK_LINE_HEIGHT), pos2(x + slot - gap, y));
        painter.rect_filled(line, 1.0, color.gamma_multiply(0.8));
    }
}

/// Waveform amplitude, as a fraction of half the area height.
pub const WAVE_HEIGHT_FRACTION: f32 = 0.8;
/// Waveform line width.
pub const WAVE_LINE_WIDTH: f32 = 2.0;
/// Radial inner radius, as a fraction of the outer radius.
pub const RADIAL_INNER_FRACTION: f32 = 0.35;
/// Radial outer radius, as a fraction of half the smaller side.
pub const RADIAL_OUTER_FRACTION: f32 = 0.9;
/// Radial bar width.
const RADIAL_LINE_WIDTH: f32 = 3.0;

/// Screen point of waveform column `index` of `count` (`value` in -1..=1).
pub fn waveform_point(area: Rect, index: usize, count: usize, value: f32) -> Pos2 {
    let x = if count <= 1 {
        area.center().x
    } else {
        area.left() + area.width() * index as f32 / (count - 1) as f32
    };
    let y = area.center().y - value.clamp(-1.0, 1.0) * area.height() * 0.5 * WAVE_HEIGHT_FRACTION;
    pos2(x, y)
}

/// Inner and outer point of band `index`'s ray in the radial style.
/// Band 0 points up and the bands run clockwise around the circle.
pub fn radial_ray(area: Rect, index: usize, count: usize, level: f32) -> (Pos2, Pos2) {
    let outer = area.size().min_elem() * 0.5 * RADIAL_OUTER_FRACTION;
    let inner = outer * RADIAL_INNER_FRACTION;
    let angle = if count == 0 {
        -FRAC_PI_2
    } else {
        -FRAC_PI_2 + TAU * index as f32 / count as f32
    };
    let dir = vec2(angle.cos(), angle.sin());
    let center = area.center();
    (
        center + dir * inner,
        center + dir * (inner + level.clamp(0.0, 1.0) * (outer - inner)),
    )
}

/// Paint the time-domain waveform: one gradient polyline around the center.
pub fn draw_waveform(painter: &Painter, area: Rect, waveform: &[f32], theme: &Theme) {
    painter.rect_filled(area, 0.0, theme.background);
    if waveform.len() < 2 || area.width() <= 0.0 || area.height() <= 0.0 {
        return;
    }
    painter.line_segment(
        [
            pos2(area.left(), area.center().y),
            pos2(area.right(), area.center().y),
        ],
        Stroke::new(1.0, theme.color(0.5).gamma_multiply(0.15)),
    );
    let mut previous = waveform_point(area, 0, waveform.len(), waveform[0]);
    for (index, &value) in waveform.iter().enumerate().skip(1) {
        let point = waveform_point(area, index, waveform.len(), value);
        let color = theme.color(band_fraction(index, waveform.len()));
        painter.line_segment([previous, point], Stroke::new(WAVE_LINE_WIDTH, color));
        previous = point;
    }
}

/// Paint the spectrum as rays around a circle.
pub fn draw_radial(
    painter: &Painter,
    area: Rect,
    levels: &[f32],
    peaks: &[f32],
    peak_hold: bool,
    theme: &Theme,
) {
    painter.rect_filled(area, 0.0, theme.background);
    if levels.is_empty() || area.width() <= 0.0 || area.height() <= 0.0 {
        return;
    }
    let (inner, _) = radial_ray(area, 0, levels.len(), 0.0);
    painter.circle_stroke(
        area.center(),
        inner.distance(area.center()),
        Stroke::new(1.0, theme.color(0.0).gamma_multiply(0.25)),
    );
    for (index, &value) in levels.iter().enumerate() {
        let color = theme.color(band_fraction(index, levels.len()));
        let (from, to) = radial_ray(area, index, levels.len(), value);
        painter.line_segment([from, to], Stroke::new(RADIAL_LINE_WIDTH, color));
        if !peak_hold {
            continue;
        }
        let peak = peaks.get(index).copied().unwrap_or(0.0);
        if peak <= SNAP {
            continue;
        }
        let (_, peak_point) = radial_ray(area, index, levels.len(), peak);
        painter.circle_filled(peak_point, 1.5, color.gamma_multiply(0.8));
    }
}

/// Paint the fallback panel: static background and the song title.
pub fn draw_fallback(painter: &Painter, area: Rect, title: &str, theme: &Theme) {
    painter.rect_filled(area, 0.0, theme.background);
    let title = shorten(title, 80);
    painter.text(
        area.center(),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(24.0),
        theme.color(0.5),
    );
    painter.text(
        area.center() + egui::vec2(0.0, 28.0),
        Align2::CENTER_CENTER,
        "Audio visualizer unavailable",
        FontId::proportional(13.0),
        Color32::from_gray(140),
    );
}

/// Truncate to `max` characters, marking the cut with an ellipsis.
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[path = "../tests/visualizer/render.rs"]
mod tests;
