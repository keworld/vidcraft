//! Pure-Rust equalizer state, band layout, presets and curve interpolation.
//! No dependency on mpv or egui.

pub const MIN_BANDS: usize = 3;
pub const MAX_BANDS: usize = 31;
pub const DEFAULT_BANDS: usize = 10;

pub const MIN_GAIN_DB: f32 = -12.0;
pub const MAX_GAIN_DB: f32 = 12.0;
pub const GAIN_STEP_DB: f32 = 0.5;
pub const MIN_PREAMP_DB: f32 = -24.0;
pub const MAX_PREAMP_DB: f32 = 12.0;
pub const MIN_FREQ_HZ: f32 = 20.0;
pub const MAX_FREQ_HZ: f32 = 20_000.0;

/// Canonical center frequencies (spec §4.1).
pub const FREQS_5: [f32; 5] = [62.0, 250.0, 1000.0, 4000.0, 16000.0];
pub const FREQS_10: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const FREQS_15: [f32; 15] = [
    25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0,
    6300.0, 10000.0, 16000.0,
];
pub const FREQS_31: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0,
    6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

/// Reference frequencies for built-in presets (10-band layout).
pub const REFERENCE_FREQS: [f32; 10] = FREQS_10;

/// Built-in presets: gains at the 10 reference frequencies, interpolated to
/// the active band count (spec §7.1).
pub const PRESETS: &[(&str, [f32; 10])] = &[
    ("Flat", [0.0; 10]),
    ("Classical", [3.0, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 2.5]),
    ("Dance", [5.0, 4.5, 2.5, 0.0, -1.0, -1.0, 1.0, 2.5, 3.5, 3.0]),
    ("Rock", [4.0, 3.0, 2.0, 0.0, -1.5, -1.0, 1.0, 2.5, 3.0, 3.0]),
    ("Pop", [-1.0, 0.0, 1.0, 2.5, 3.0, 2.5, 1.0, 0.0, -0.5, -1.0]),
    ("Jazz", [2.5, 2.0, 1.0, 1.5, -1.0, -1.0, 0.0, 1.0, 2.0, 2.5]),
    ("Live", [-3.0, -1.0, 0.0, 1.0, 2.0, 2.5, 2.5, 2.0, 1.5, 1.0]),
    ("Hall", [2.0, 2.0, 2.5, 1.5, 0.0, -0.5, -1.0, -0.5, 0.0, 0.5]),
    (
        "Rõ lời thoại",
        [-3.0, -2.0, -1.0, -1.0, 0.0, 1.5, 3.0, 2.5, 0.0, 0.0],
    ),
    ("Tăng bass", [5.0, 4.0, 3.0, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Tăng treble", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.5, 3.5, 4.0]),
    (
        "Nghe khuya",
        [-6.0, -5.0, -3.0, -1.0, 0.0, 1.0, 2.0, 1.0, 0.0, -1.0],
    ),
];

/// One peaking band.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub freq_hz: f32,
    pub gain_db: f32,
}

/// Complete equalizer state.
#[derive(Clone, Debug, PartialEq)]
pub struct EqState {
    pub enabled: bool,
    pub auto_preamp: bool,
    /// Manual preamp in dB (used when `auto_preamp` is false).
    pub preamp_db: f32,
    /// Active bands, ascending in frequency, length in MIN_BANDS..=MAX_BANDS.
    pub bands: Vec<Band>,
    /// Original curve the active bands were sampled from when the band count
    /// changed (spec §4.1). Only slider, preset and file loads update it, so
    /// 10 → 5 → 10 restores the exact original gains.
    pub source_curve: Vec<Band>,
}

impl EqState {
    /// Flat EQ with `count` bands.
    pub fn flat(count: usize) -> Self {
        let bands = band_layout(count);
        Self {
            enabled: false,
            auto_preamp: true,
            preamp_db: 0.0,
            source_curve: bands.clone(),
            bands,
        }
    }

    /// Validate state invariants (returns a human-readable error, never panics).
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_BANDS..=MAX_BANDS).contains(&self.bands.len()) {
            return Err("số band phải nằm trong 3–31".to_string());
        }
        if !self.preamp_db.is_finite() {
            return Err("preamp không hợp lệ".to_string());
        }
        for band in &self.bands {
            if !band.freq_hz.is_finite()
                || !(MIN_FREQ_HZ..=MAX_FREQ_HZ).contains(&band.freq_hz)
                || !band.gain_db.is_finite()
            {
                return Err("tần số hoặc gain không hợp lệ".to_string());
            }
        }
        if self
            .bands
            .windows(2)
            .any(|w| w[1].freq_hz < w[0].freq_hz * 1.1)
        {
            return Err("tần số band không tăng dần".to_string());
        }
        Ok(())
    }

    /// Change the band count, resampling from the original curve so the
    /// operation is reversible without editing.
    pub fn set_band_count(&mut self, count: usize) {
        let count = count.clamp(MIN_BANDS, MAX_BANDS);
        if count == self.bands.len() {
            return;
        }
        let freqs = band_frequencies(count);
        self.bands = freqs
            .into_iter()
            .map(|freq_hz| Band {
                freq_hz,
                gain_db: clamp_gain(sample_curve(&self.source_curve, freq_hz)),
            })
            .collect();
    }

    /// Set one slider gain (clamped, quantized to 0.5 dB) and update the
    /// source curve. Returns the applied gain.
    pub fn set_band_gain(&mut self, index: usize, gain_db: f32) -> Option<f32> {
        let band = self.bands.get_mut(index)?;
        let gain = quantize_gain(gain_db);
        band.gain_db = gain;
        self.source_curve = self.bands.clone();
        Some(gain)
    }

    /// Replace all gains by sampling `curve` on the current band layout, and
    /// make `curve` the new source curve (used by preset selection).
    pub fn apply_curve(&mut self, curve: &[Band]) {
        let mut curve = curve.to_vec();
        for band in &mut curve {
            band.gain_db = clamp_gain(band.gain_db);
        }
        self.source_curve = curve.clone();
        for band in &mut self.bands {
            band.gain_db = clamp_gain(sample_curve(&curve, band.freq_hz));
        }
    }

    /// Replace the entire state from a loaded JSON band list: the file decides
    /// the number of bands and their frequencies (spec §7.2).
    pub fn replace_from_bands(&mut self, bands: Vec<Band>) {
        let mut bands = bands;
        for band in &mut bands {
            band.gain_db = clamp_gain(band.gain_db);
        }
        self.source_curve = bands.clone();
        self.bands = bands;
    }

    /// Apply a built-in preset by name (resamples its 10 reference gains).
    pub fn apply_preset(&mut self, name: &str) -> bool {
        let Some(gains) = preset_gains(name) else {
            return false;
        };
        let curve: Vec<Band> = REFERENCE_FREQS
            .iter()
            .zip(gains.iter())
            .map(|(&freq_hz, &gain_db)| Band { freq_hz, gain_db })
            .collect();
        self.apply_curve(&curve);
        true
    }

    /// Effective preamp for a given sample rate: automatic peak compensation
    /// or the clamped manual value.
    pub fn effective_preamp_db(&self, sample_rate: u32) -> f32 {
        if self.auto_preamp {
            crate::eq::dsp::auto_preamp(self, sample_rate)
        } else {
            clamp_preamp(self.preamp_db)
        }
    }
}

/// Center frequencies for `count` bands (spec §4.1).
pub fn band_frequencies(count: usize) -> Vec<f32> {
    let count = count.clamp(MIN_BANDS, MAX_BANDS);
    match count {
        5 => FREQS_5.to_vec(),
        10 => FREQS_10.to_vec(),
        15 => FREQS_15.to_vec(),
        31 => FREQS_31.to_vec(),
        _ => {
            let ratio = (16000.0_f32 / 31.0).ln() / (count - 1) as f32;
            (0..count)
                .map(|i| 31.0 * (ratio * i as f32).exp())
                .collect()
        }
    }
}

/// Flat band layout with `count` bands.
pub fn band_layout(count: usize) -> Vec<Band> {
    band_frequencies(count)
        .into_iter()
        .map(|freq_hz| Band { freq_hz, gain_db: 0.0 })
        .collect()
}

/// Linear gain interpolation on a log-frequency axis (spec §4.1).
pub fn sample_curve(curve: &[Band], freq: f32) -> f32 {
    let Some(first) = curve.first() else { return 0.0 };
    if freq <= first.freq_hz {
        return first.gain_db;
    }
    for w in curve.windows(2) {
        let (a, b) = (w[0], w[1]);
        if freq <= b.freq_hz {
            let t = (freq / a.freq_hz).ln() / (b.freq_hz / a.freq_hz).ln();
            return a.gain_db + t * (b.gain_db - a.gain_db);
        }
    }
    curve[curve.len() - 1].gain_db
}

/// Q derived from the distance to neighboring bands (spec §4 / §5.2).
pub fn band_q(bands: &[Band], index: usize) -> f32 {
    if bands.len() < 2 {
        return 1.0;
    }
    let i = index.min(bands.len() - 1);
    let lo = i.saturating_sub(1);
    let hi = (i + 1).min(bands.len() - 1);
    if hi == lo {
        return 1.0;
    }
    let bw = (bands[hi].freq_hz / bands[lo].freq_hz).log2() / (hi - lo) as f32;
    let r = 2f32.powf(bw);
    let q = r.sqrt() / (r - 1.0);
    if q.is_finite() && q > 0.0 { q } else { 1.0 }
}

pub fn clamp_gain(gain_db: f32) -> f32 {
    if gain_db.is_finite() {
        gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB)
    } else {
        0.0
    }
}

pub fn clamp_preamp(preamp_db: f32) -> f32 {
    if preamp_db.is_finite() {
        preamp_db.clamp(MIN_PREAMP_DB, MAX_PREAMP_DB)
    } else {
        0.0
    }
}

/// Snap to the 0.5 dB slider step and clamp to ±12 dB.
pub fn quantize_gain(gain_db: f32) -> f32 {
    let clamped = clamp_gain(gain_db);
    let snapped = (clamped / GAIN_STEP_DB).round() * GAIN_STEP_DB;
    clamp_gain(snapped)
}

/// Built-in preset gains at the 10 reference frequencies.
pub fn preset_gains(name: &str) -> Option<[f32; 10]> {
    PRESETS
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, gains)| *gains)
}

#[cfg(test)]
#[path = "../tests/eq/model.rs"]
mod tests;
