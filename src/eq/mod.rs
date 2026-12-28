//! Audio equalizer: pure-Rust model/DSP/filter graph, mpv worker and JSON
//! store.

// Phased rollout: core API is complete before worker/UI callers land.
#![allow(dead_code, unused_imports)]

pub mod dsp;
pub mod graph;
pub mod model;
pub mod store;
pub mod worker;

pub use dsp::{auto_preamp, response_curve, response_db};
pub use graph::{filter_spec, preview_band_args, preview_preamp_args};
pub use model::{Band, EqState, DEFAULT_BANDS, MAX_BANDS, MIN_BANDS};
