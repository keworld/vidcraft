//! Tests for `src/visualizer/effects.rs`.
use super::*;
use std::time::Duration;

fn loud() -> Vec<f32> {
    vec![1.0; 64]
}

fn quiet() -> Vec<f32> {
    vec![0.0; 64]
}

/// Feed frames and return the final instant.
fn run(effects: &mut EffectsState, levels: &[f32], frames: usize, enabled: bool) -> Instant {
    let mut now = Instant::now();
    for _ in 0..frames {
        now += Duration::from_millis(16);
        effects.update(levels, now, enabled);
    }
    now
}

#[test]
fn silence_never_beats() {
    let mut effects = EffectsState::default();
    run(&mut effects, &quiet(), 120, true);
    assert!(effects.particles().is_empty());
    assert!(effects.ripples().is_empty());
    assert_eq!(effects.pulse(), 0.0);
}

#[test]
fn a_bass_surge_spawns_particles_and_a_ripple() {
    let mut effects = EffectsState::default();
    run(&mut effects, &quiet(), 10, true);
    run(&mut effects, &loud(), 10, true);
    assert!(!effects.particles().is_empty());
    assert!(!effects.ripples().is_empty());
    assert!(effects.ripples().len() <= MAX_RIPPLES);
    assert!(effects.pulse() > 0.0);
}

#[test]
fn particles_float_up_and_die() {
    let mut effects = EffectsState::default();
    run(&mut effects, &loud(), 20, true);
    let before: f32 = effects
        .particles()
        .iter()
        .map(|particle| particle.y)
        .sum::<f32>()
        / effects.particles().len() as f32;
    // y grows downwards: rising means a smaller y.
    run(&mut effects, &quiet(), 10, true);
    let after: f32 = effects
        .particles()
        .iter()
        .map(|particle| particle.y)
        .sum::<f32>()
        / effects.particles().len() as f32;
    assert!(after < before, "{after} !< {before}");
    run(&mut effects, &quiet(), 250, true);
    assert!(effects.particles().is_empty());
}

#[test]
fn the_caps_are_enforced() {
    let mut effects = EffectsState::default();
    let mut now = Instant::now();
    for step in 0..600 {
        now += Duration::from_millis(16);
        // Alternate loud/silent so the beat detector keeps firing.
        let levels = if step % 4 < 2 { loud() } else { quiet() };
        effects.update(&levels, now, true);
    }
    assert!(effects.particles().len() <= MAX_PARTICLES);
    assert!(effects.ripples().len() <= MAX_RIPPLES);
}

#[test]
fn the_color_phase_advances_and_stays_wrapped() {
    let mut effects = EffectsState::default();
    run(&mut effects, &loud(), 50, true);
    assert!(effects.phase > 0.0);
    assert!((0.0..1.0).contains(&effects.phase));
    assert!((0.0..1.0).contains(&effects.color_fraction(0.5)));
    effects.phase = 0.3;
    assert!((effects.color_fraction(0.9) - 0.2).abs() < 1e-6);
}

#[test]
fn the_pulse_decays() {
    let mut effects = EffectsState::default();
    run(&mut effects, &loud(), 3, true);
    let peak = effects.pulse();
    assert!(peak > 0.0);
    run(&mut effects, &quiet(), 20, true);
    assert!(effects.pulse() < peak);
}

#[test]
fn non_finite_levels_are_safe() {
    let mut effects = EffectsState::default();
    let levels = [f32::NAN, f32::INFINITY, -1.0, 0.5];
    run(&mut effects, &levels, 30, true);
    assert!(effects.pulse().is_finite());
    assert!(effects.phase.is_finite());
}

#[test]
fn disabled_effects_do_nothing() {
    let mut effects = EffectsState::default();
    run(&mut effects, &loud(), 50, false);
    assert!(effects.particles().is_empty());
    assert!(effects.ripples().is_empty());
    assert_eq!(effects.time, 0.0);
}

#[test]
fn the_rng_is_deterministic_and_in_range() {
    let mut a = Rng::new(7);
    let mut b = Rng::new(7);
    for _ in 0..100 {
        let value = a.range(-2.0, 5.0);
        assert_eq!(value, b.range(-2.0, 5.0));
        assert!((-2.0..5.0).contains(&value));
    }
    assert!(Rng::new(0).next() != 0);
}

#[test]
fn particle_opacity_holds_then_fades() {
    let mut particle = Particle {
        x: 0.5,
        y: 0.5,
        vx: 0.0,
        vy: 0.0,
        age: 0.0,
        life: 2.0,
        size: 2.0,
    };
    particle.age = 0.1;
    assert!((particle.alpha() - 1.0).abs() < 1e-6);
    // The bright hold covers most of the life...
    particle.age = 1.2;
    assert_eq!(particle.alpha(), 1.0);
    // ...and only the last third fades out.
    particle.age = 1.9;
    assert!(particle.alpha() < 0.2);
    particle.age = 2.0;
    assert_eq!(particle.alpha(), 0.0);
}

#[test]
fn reset_forgets_the_animation() {
    let mut effects = EffectsState::default();
    run(&mut effects, &loud(), 20, true);
    effects.reset();
    assert!(effects.particles().is_empty());
    assert!(effects.ripples().is_empty());
    assert_eq!(effects.pulse(), 0.0);
    assert_eq!(effects.time, 0.0);
}
