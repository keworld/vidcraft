//! Spectrum drawing styles (bars, waveform, radial), per-band smoothing and
//! peak hold.
//!
//! Smoothing and peak state are frame-rate independent: every step uses the
//! elapsed time, so a 30 fps and a 120 fps display animate the same.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

use egui::{pos2, vec2, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke};

use super::config::{Style, Theme, VisualizerConfig};
use super::effects::EffectsState;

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
    /// Animated ambience; `None` draws the plain static style.
    pub effects: Option<&'a EffectsState>,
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
            view.effects,
        ),
        Style::Waveform => draw_waveform(painter, area, view.waveform, view.theme, view.effects),
        Style::Radial => draw_radial(
            painter,
            area,
            view.levels,
            view.peaks,
            view.peak_hold,
            view.theme,
            view.effects,
        ),
    }
}

/// Color of band `index` of `count`: the theme gradient, flowing with time
/// when effects are on.
fn band_color(
    theme: &Theme,
    index: usize,
    count: usize,
    effects: Option<&EffectsState>,
) -> Color32 {
    let base = band_fraction(index, count);
    match effects {
        Some(effects) => theme.color(effects.color_fraction(base)),
        None => theme.color(base),
    }
}

/// Soft glow and expanding rings behind the content.
fn draw_ambience(
    painter: &Painter,
    area: Rect,
    origin: Pos2,
    effects: &EffectsState,
    theme: &Theme,
) {
    let radius = area.width().max(area.height()) * (0.45 + effects.pulse() * 0.15);
    painter.circle_filled(
        origin,
        radius,
        theme
            .color(effects.color_fraction(0.5))
            .gamma_multiply(0.08 + effects.pulse() * 0.10),
    );
    let max_radius = area.width().min(area.height()) * 0.5;
    for ripple in effects.ripples() {
        let alpha = 0.7 * (1.0 - ripple.fade());
        let color = theme
            .color(effects.color_fraction(ripple.strength))
            .gamma_multiply(alpha);
        painter.circle_stroke(origin, ripple.radius * max_radius, Stroke::new(2.5, color));
    }
}

/// Floating particles on top of the content.
fn draw_particles(painter: &Painter, area: Rect, effects: &EffectsState, theme: &Theme) {
    for particle in effects.particles() {
        let position = pos2(
            area.left() + particle.x * area.width(),
            area.top() + particle.y * area.height(),
        );
        let color = theme
            .color(effects.color_fraction(particle.x))
            .gamma_multiply(particle.alpha());
        // Soft halo plus a bright core: a glowing ember, not a pixel.
        painter.circle_filled(position, particle.size * 2.0, color.gamma_multiply(0.25));
        painter.circle_filled(position, particle.size, color);
    }
}

/// Sample points of the beat-driven surface line.
pub const SURFACE_POINTS: usize = 96;

/// A wavy surface across the bottom, driven by the beat: the "water" the
/// bars stand in.
fn draw_surface(painter: &Painter, area: Rect, effects: &EffectsState, theme: &Theme) {
    let points: Vec<Pos2> = (0..=SURFACE_POINTS)
        .map(|index| {
            let t = index as f32 / SURFACE_POINTS as f32;
            let wave = (t * 12.0 + effects.time() * 2.0).sin() * 0.5
                + (t * 27.0 - effects.time() * 3.0).sin() * 0.5;
            let amplitude = area.height() * 0.02 * (0.2 + effects.pulse());
            pos2(
                area.left() + t * area.width(),
                area.bottom() - 14.0 - wave.abs() * amplitude,
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        Stroke::new(
            1.5,
            theme.color(effects.color_fraction(0.7)).gamma_multiply(0.5),
        ),
    ));
}

/// Paint the bar spectrum filling `area`.
pub fn draw_bars(
    painter: &Painter,
    area: Rect,
    levels: &[f32],
    peaks: &[f32],
    peak_hold: bool,
    theme: &Theme,
    effects: Option<&EffectsState>,
) {
    painter.rect_filled(area, 0.0, theme.background);
    if levels.is_empty() || area.width() <= 0.0 || area.height() <= 0.0 {
        return;
    }
    if let Some(effects) = effects {
        draw_ambience(
            painter,
            area,
            pos2(area.center().x, area.bottom()),
            effects,
            theme,
        );
    }
    let slot = area.width() / levels.len() as f32;
    let gap = (slot * 0.15).clamp(0.5, 6.0);
    for (index, &value) in levels.iter().enumerate() {
        let x = area.left() + index as f32 * slot;
        let color = band_color(theme, index, levels.len(), effects);
        let height =
            (value.clamp(0.0, 1.0) * area.height() * BAR_HEIGHT_FRACTION).max(BAR_MIN_HEIGHT);
        let bar = Rect::from_min_max(
            pos2(x + gap, area.bottom() - height),
            pos2(x + slot - gap, area.bottom()),
        );
        if effects.is_some() {
            // Soft halo around the bar.
            painter.rect_filled(bar.expand(1.5), 3.0, color.gamma_multiply(0.22));
        }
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
    if let Some(effects) = effects {
        draw_surface(painter, area, effects, theme);
        draw_particles(painter, area, effects, theme);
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

/// One waveform polyline pass at the given width and opacity.
fn waveform_polyline(
    painter: &Painter,
    area: Rect,
    waveform: &[f32],
    theme: &Theme,
    effects: Option<&EffectsState>,
    width: f32,
    alpha: f32,
) {
    let mut previous = waveform_point(area, 0, waveform.len(), waveform[0]);
    for (index, &value) in waveform.iter().enumerate().skip(1) {
        let point = waveform_point(area, index, waveform.len(), value);
        let color = band_color(theme, index, waveform.len(), effects).gamma_multiply(alpha);
        painter.line_segment([previous, point], Stroke::new(width, color));
        previous = point;
    }
}

/// Paint the time-domain waveform: one gradient polyline around the center
/// (a soft glow line behind it when effects are on).
pub fn draw_waveform(
    painter: &Painter,
    area: Rect,
    waveform: &[f32],
    theme: &Theme,
    effects: Option<&EffectsState>,
) {
    painter.rect_filled(area, 0.0, theme.background);
    if waveform.len() < 2 || area.width() <= 0.0 || area.height() <= 0.0 {
        return;
    }
    if let Some(effects) = effects {
        draw_ambience(painter, area, area.center(), effects, theme);
    }
    painter.line_segment(
        [
            pos2(area.left(), area.center().y),
            pos2(area.right(), area.center().y),
        ],
        Stroke::new(1.0, theme.color(0.5).gamma_multiply(0.15)),
    );
    if effects.is_some() {
        waveform_polyline(
            painter,
            area,
            waveform,
            theme,
            effects,
            WAVE_LINE_WIDTH * 3.0,
            0.12,
        );
    }
    waveform_polyline(
        painter,
        area,
        waveform,
        theme,
        effects,
        WAVE_LINE_WIDTH,
        1.0,
    );
    if let Some(effects) = effects {
        draw_surface(painter, area, effects, theme);
        draw_particles(painter, area, effects, theme);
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
    effects: Option<&EffectsState>,
) {
    painter.rect_filled(area, 0.0, theme.background);
    if levels.is_empty() || area.width() <= 0.0 || area.height() <= 0.0 {
        return;
    }
    if let Some(effects) = effects {
        draw_ambience(painter, area, area.center(), effects, theme);
    }
    let (inner, _) = radial_ray(area, 0, levels.len(), 0.0);
    let inner_radius = inner.distance(area.center());
    let pulse = effects.map(EffectsState::pulse).unwrap_or(0.0);
    painter.circle_stroke(
        area.center(),
        inner_radius,
        Stroke::new(
            1.0,
            band_color(theme, 0, levels.len(), effects).gamma_multiply(0.25 + pulse * 0.25),
        ),
    );
    for (index, &value) in levels.iter().enumerate() {
        let color = band_color(theme, index, levels.len(), effects);
        let (from, to) = radial_ray(area, index, levels.len(), value);
        if effects.is_some() {
            // Soft halo around the ray.
            painter.line_segment(
                [from, to],
                Stroke::new(RADIAL_LINE_WIDTH * 3.0, color.gamma_multiply(0.12)),
            );
        }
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
    if let Some(effects) = effects {
        // Breathing core.
        painter.circle_filled(
            area.center(),
            inner_radius * 0.12 * (1.0 + pulse),
            band_color(theme, 0, levels.len(), Some(effects)).gamma_multiply(0.25 + pulse * 0.4),
        );
        draw_particles(painter, area, effects, theme);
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
