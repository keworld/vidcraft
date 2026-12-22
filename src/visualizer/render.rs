//! Bars rendering, per-band smoothing and peak hold.
//!
//! Smoothing and peak state are frame-rate independent: every step uses the
//! elapsed time, so a 30 fps and a 120 fps display animate the same.

use std::time::Instant;

use egui::{pos2, Align2, Color32, FontId, Painter, Rect};

use super::config::{Theme, VisualizerConfig};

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
