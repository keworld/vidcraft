//! Animated ambience for the visualizer: flowing colors, a beat pulse,
//! floating particles and expanding ripples.
//!
//! Pure state plus small update rules; coordinates are normalized to the
//! drawing area (0..1) so the renderer only maps them to screen space. No
//! dependency: a tiny xorshift PRNG keeps the motion varied but deterministic.

use std::time::Instant;

/// Bands averaged for the bass level (the lowest ones).
pub const BASS_BANDS: usize = 6;
/// A bass rise of at least this much in one frame is an onset (a kick)...
pub const BEAT_RISE: f32 = 0.12;
/// ...once the bass passes this absolute floor (silence never beats).
pub const BEAT_FLOOR: f32 = 0.08;
/// Minimum time between two beats, in seconds.
pub const BEAT_COOLDOWN: f32 = 0.18;
/// Pulse decay time constant.
pub const PULSE_TAU: f32 = 0.22;
/// Base color drift, in gradient cycles per second.
pub const COLOR_SPEED: f32 = 0.12;
/// Extra color drift at full bass.
pub const COLOR_BASS_BOOST: f32 = 0.60;
/// Hard caps: memory and per-frame shape budget.
pub const MAX_PARTICLES: usize = 96;
pub const MAX_RIPPLES: usize = 6;
/// Particles spawned per beat at full bass.
pub const SPAWN_PER_BEAT: usize = 16;
/// Longest frame step the animation follows (a stalled UI must not jump).
pub const MAX_STEP_S: f32 = 0.1;

/// One floating particle in normalized area coordinates (y grows downwards).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Particle {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub age: f32,
    pub life: f32,
    /// Radius in points.
    pub size: f32,
}

impl Particle {
    /// 0 at birth -> 1 at death.
    pub fn fade(&self) -> f32 {
        if self.life <= 0.0 {
            1.0
        } else {
            (self.age / self.life).clamp(0.0, 1.0)
        }
    }

    /// Opacity: a quick fade-in, a long bright hold, then a fade-out over the
    /// last third of the life (a linear fade is invisible for most of the
    /// travel).
    pub fn alpha(&self) -> f32 {
        let fade = self.fade();
        (fade / 0.05).clamp(0.0, 1.0) * ((1.0 - fade) / 0.35).clamp(0.0, 1.0)
    }

    pub fn alive(&self) -> bool {
        self.age < self.life
    }
}

/// One expanding ring: normalized radius, fading with age.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ripple {
    pub radius: f32,
    pub age: f32,
    pub life: f32,
    /// Bass strength at birth (0..=1, drives color and radius).
    pub strength: f32,
}

impl Ripple {
    /// 0 at birth -> 1 at death.
    pub fn fade(&self) -> f32 {
        if self.life <= 0.0 {
            1.0
        } else {
            (self.age / self.life).clamp(0.0, 1.0)
        }
    }
}

/// Small deterministic PRNG (xorshift32): no dependency, reproducible tests.
#[derive(Debug, Clone)]
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in 0..1.
    fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / 16_777_216.0
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.unit()
    }
}

/// Animated ambience state, updated once per frame from the displayed bands.
#[derive(Debug)]
pub struct EffectsState {
    last: Option<Instant>,
    /// Seconds of animation time.
    time: f32,
    /// Color drift in 0..1 (one full gradient cycle).
    phase: f32,
    /// Beat pulse in 0..=1.
    pulse: f32,
    /// Bass of the previous frame (onset detection).
    last_bass: f32,
    cooldown: f32,
    particles: Vec<Particle>,
    ripples: Vec<Ripple>,
    rng: Rng,
}

impl Default for EffectsState {
    fn default() -> Self {
        Self {
            last: None,
            time: 0.0,
            phase: 0.0,
            pulse: 0.0,
            last_bass: 0.0,
            cooldown: 0.0,
            particles: Vec::new(),
            ripples: Vec::new(),
            rng: Rng::new(0x9E37_79B9),
        }
    }
}

impl EffectsState {
    /// Forget everything (new media, disabled).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Advance one frame with the displayed band levels.
    pub fn update(&mut self, levels: &[f32], now: Instant, enabled: bool) {
        let dt = self
            .last
            .map(|last| now.saturating_duration_since(last).as_secs_f32())
            .unwrap_or(0.0)
            .min(MAX_STEP_S);
        self.last = Some(now);
        if !enabled || dt <= 0.0 {
            // A duplicate pass of the same frame must not consume an onset.
            return;
        }
        self.time += dt;
        let bass = bass_level(levels);
        self.pulse *= (-dt / PULSE_TAU).exp();
        self.cooldown = (self.cooldown - dt).max(0.0);
        self.phase = (self.phase + dt * (COLOR_SPEED + bass * COLOR_BASS_BOOST)).fract();
        // An onset is a fast rise of the bass, not a level: a steady tone
        // never beats twice, a kick does on every hit.
        let beat = dt > 0.0
            && bass >= BEAT_FLOOR
            && bass - self.last_bass > BEAT_RISE
            && self.cooldown <= 0.0;
        self.last_bass = bass;
        if beat {
            self.pulse = 1.0;
            self.cooldown = BEAT_COOLDOWN;
            self.spawn(bass);
        }
        self.advance(dt);
    }

    /// Gradient offset: `base` shifted by the drifting phase, wrapped.
    pub fn color_fraction(&self, base: f32) -> f32 {
        (base + self.phase).rem_euclid(1.0)
    }

    /// Animation time in seconds (surface motion).
    pub fn time(&self) -> f32 {
        self.time
    }

    /// Beat pulse in 0..=1.
    pub fn pulse(&self) -> f32 {
        self.pulse.clamp(0.0, 1.0)
    }

    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    pub fn ripples(&self) -> &[Ripple] {
        &self.ripples
    }

    fn spawn(&mut self, bass: f32) {
        let count = ((bass * SPAWN_PER_BEAT as f32).round() as usize).max(1);
        for _ in 0..count {
            if self.particles.len() >= MAX_PARTICLES {
                break;
            }
            self.particles.push(Particle {
                x: self.rng.range(0.02, 0.98),
                y: 1.0,
                vx: self.rng.range(-0.04, 0.04),
                vy: -self.rng.range(0.12, 0.30),
                age: 0.0,
                life: self.rng.range(1.5, 3.5),
                size: self.rng.range(2.5, 6.0),
            });
        }
        if self.ripples.len() < MAX_RIPPLES {
            self.ripples.push(Ripple {
                radius: 0.0,
                age: 0.0,
                life: 1.3,
                strength: bass,
            });
        }
    }

    fn advance(&mut self, dt: f32) {
        for particle in &mut self.particles {
            particle.age += dt;
            particle.x += particle.vx * dt;
            particle.y += particle.vy * dt;
        }
        self.particles.retain(Particle::alive);
        for ripple in &mut self.ripples {
            ripple.age += dt;
            ripple.radius = (ripple.age / ripple.life).clamp(0.0, 1.0);
        }
        self.ripples.retain(|ripple| ripple.age < ripple.life);
    }
}

/// Average of the lowest bands, ignoring non-finite values.
fn bass_level(levels: &[f32]) -> f32 {
    let count = BASS_BANDS.min(levels.len());
    if count == 0 {
        return 0.0;
    }
    let sum: f32 = levels[..count]
        .iter()
        .map(|value| {
            if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .sum();
    sum / count as f32
}

#[cfg(test)]
#[path = "../tests/visualizer/effects.rs"]
mod tests;
