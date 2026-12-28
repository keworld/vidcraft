//! Generate the mpv `@eq` lavfi chain and `af-command` preview arguments.

use crate::eq::model::{band_q, clamp_gain, clamp_preamp, EqState};

/// Label of the EQ audio filter; nothing else in `af` is touched (NOTES N171).
pub const FILTER_LABEL: &str = "@eq";
/// Bands at or above this fraction of the sample rate are omitted.
pub const MAX_BAND_FREQ_RATIO: f32 = 0.45;
/// Limiter ceiling (≈ -1 dBFS), with auto level disabled.
pub const LIMITER: &str = "alimiter@lim=limit=0.891:level=false";

/// Build the full filter spec committed via `af add <spec>` (spec §5.2).
///
/// `preamp_db` is the effective preamp (already resolved from auto/manual).
pub fn filter_spec(state: &EqState, preamp_db: f32, sample_rate: u32) -> String {
    let max_freq = MAX_BAND_FREQ_RATIO * sample_rate as f32;
    let preamp = clamp_preamp(preamp_db);
    let mut chain = vec![
        "aformat=sample_fmts=dblp".to_owned(),
        format!("volume@pre=volume={preamp:.1}dB"),
    ];
    for (i, band) in state.bands.iter().enumerate() {
        if band.freq_hz < max_freq {
            chain.push(format!(
                "equalizer@b{i}=f={:.1}:t=q:w={:.3}:g={:.1}",
                band.freq_hz,
                band_q(&state.bands, i),
                clamp_gain(band.gain_db)
            ));
        }
    }
    chain.push(LIMITER.to_owned());

    let off = if state.enabled { "" } else { "!" };
    format!("{FILTER_LABEL}:{off}lavfi=[{}]", chain.join(","))
}

/// Arguments for `af-command eq g <dB> equalizer@bN` (spec §5.1).
pub fn preview_band_args(band: usize, gain_db: f32) -> Vec<String> {
    vec![
        "af-command".to_owned(),
        FILTER_LABEL.trim_start_matches('@').to_owned(),
        "g".to_owned(),
        format!("{:.1}", clamp_gain(gain_db)),
        format!("equalizer@b{band}"),
    ]
}

/// Arguments for `af-command eq volume <x>dB volume@pre` (spec §5.1).
pub fn preview_preamp_args(preamp_db: f32) -> Vec<String> {
    vec![
        "af-command".to_owned(),
        FILTER_LABEL.trim_start_matches('@').to_owned(),
        "volume".to_owned(),
        format!("{:.1}dB", clamp_preamp(preamp_db)),
        "volume@pre".to_owned(),
    ]
}

#[cfg(test)]
#[path = "../tests/eq/graph.rs"]
mod tests;
