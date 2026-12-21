//! VLC-style seek bar: pure math + egui drawing (port of SeekSlider).
//! Groove 4/6 px, handle 12 px, drag throttle ~250 ms, hover bubble, A-B markers.
//!
//! `seek_bar_ui_ex` is the spec-compliant widget (track 4/8 px, 26 px hit area,
//! drag state machine, time labels, chapter ticks, A-B region, keyboard and
//! accessibility). The original helpers stay untouched for API compatibility.
//!
//! Split by responsibility: [`format`] (time labels, chapter marks),
//! [`geometry`] (fraction/target math, A-B marks), [`queue`] (throttled seeks),
//! [`scrub`] (drag/wheel state machine), [`widget`] (layout and painting) and
//! [`tooltip`] (floating time/thumbnail bubble).

mod format;
mod geometry;
mod queue;
mod scrub;
mod tooltip;
mod track;
mod widget;

pub use format::*;
pub use geometry::*;
pub use queue::*;
pub use scrub::*;
pub use track::paint_groove;
pub use widget::*;

#[cfg(test)]
#[path = "../../tests/ui/seek_bar.rs"]
mod tests;
