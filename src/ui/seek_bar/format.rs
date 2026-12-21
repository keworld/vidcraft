//! Time labels and chapter marks of the seek bar.

/// Format seconds as mm:ss (or h:mm:ss for long media).
pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".to_string();
    }
    let total = seconds as u64;
    let secs = total % 60;
    let minutes = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Fixed-width time label: `MM:SS` under an hour, `H:MM:SS` from an hour.
pub fn format_time_fixed(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "00:00".to_string();
    }
    let total = seconds as u64;
    let secs = total % 60;
    let minutes = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

/// Time left, as the toggled label shows it (`-MM:SS`).
pub fn format_remaining(position: f64, duration: f64) -> String {
    let remaining = (duration - position).max(0.0);
    format!("-{}", format_time_fixed(remaining))
}

/// One chapter marker on the bar. `time` is in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterMark {
    pub time: f64,
    pub title: String,
}

/// Chapter ticks closer than this on screen are merged (spec §5).
pub const CHAPTER_MERGE_PX: f32 = 4.0;

/// Merge marker fractions closer than `min_px` on a track `width` px wide.
pub fn group_markers(fractions: &[f32], width: f32, min_px: f32) -> Vec<f32> {
    let mut sorted: Vec<f32> = fractions
        .iter()
        .copied()
        .filter(|f| f.is_finite())
        .map(|f| f.clamp(0.0, 1.0))
        .collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<f32> = Vec::new();
    let mut last_seen: Option<f32> = None;
    for fraction in sorted {
        let close = last_seen.is_some_and(|last| (fraction - last) * width < min_px);
        last_seen = Some(fraction);
        if !close {
            out.push(fraction);
        }
    }
    out
}

/// Chapter containing `time` (the last chapter starting at or before it).
pub fn chapter_at(chapters: &[ChapterMark], time: f64) -> Option<&ChapterMark> {
    chapters
        .iter()
        .filter(|chapter| chapter.time <= time + f64::EPSILON)
        .max_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal))
}
