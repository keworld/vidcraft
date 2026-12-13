//! Env-gated frame-performance recorder (`PV_PERF_LOG=1`).
//!
//! Disabled by default: the app holds an `Option<PerfRecorder>` and only pays an
//! `Option` check per stage. When enabled, one CSV row per egui pass is written
//! to `std::env::temp_dir()/vidcraft-perf-<pid>.csv` and a percentile summary is
//! printed when the recorder is dropped. This module only records; it never
//! changes rendering behavior.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Environment flag that enables recording (`PV_PERF_LOG=1`).
pub const ENV_FLAG: &str = "PV_PERF_LOG";

/// Rows between CSV flushes, so a killed process loses at most half a second.
const FLUSH_EVERY: usize = 30;

/// Cross-thread slot for the video paint-callback duration of one pass.
#[derive(Debug, Default)]
pub struct VideoTimer {
    nanos: AtomicU64,
}

impl VideoTimer {
    pub fn store(&self, elapsed: Duration) {
        let nanos = elapsed.as_nanos().min(u128::from(u64::MAX)) as u64;
        self.nanos.store(nanos, Ordering::Relaxed);
    }

    /// Read and clear the last stored duration.
    pub fn take(&self) -> Duration {
        Duration::from_nanos(self.nanos.swap(0, Ordering::Relaxed))
    }
}

/// One pass's measurements, in milliseconds.
#[derive(Debug, Clone, Copy)]
struct FrameSample {
    interval_ms: f64,
    events_ms: f64,
    panels_ms: f64,
    video_ms: f64,
    playlist_rows: usize,
}

/// Percentile summary of a set of measurements.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Linear-interpolated percentile of an ascending slice (`fraction` in [0, 1]).
pub fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let fraction = fraction.clamp(0.0, 1.0);
    let position = fraction * (sorted.len() - 1) as f64;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    if lower == upper {
        sorted[lower]
    } else {
        let t = position - lower as f64;
        sorted[lower] * (1.0 - t) + sorted[upper] * t
    }
}

/// Sort `values` and summarize them; `None` when there is nothing to measure.
pub fn summarize(values: &mut [f64]) -> Option<Summary> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    Some(Summary {
        p50: percentile(values, 0.50),
        p95: percentile(values, 0.95),
        p99: percentile(values, 0.99),
        max: values[values.len() - 1],
    })
}

/// Frame recorder. `None` from [`Self::from_env`] means disabled.
#[derive(Debug)]
pub struct PerfRecorder {
    writer: BufWriter<File>,
    path: std::path::PathBuf,
    video_timer: Arc<VideoTimer>,
    last_frame: Option<Instant>,
    frame_interval: Duration,
    pending_pass: u64,
    samples: Vec<FrameSample>,
    finished: bool,
}

impl PerfRecorder {
    /// Create a recorder when `PV_PERF_LOG=1`; otherwise `None`.
    pub fn from_env() -> Option<Self> {
        let enabled = matches!(std::env::var_os(ENV_FLAG), Some(value) if value == "1");
        Self::with_enabled(enabled)
    }

    fn with_enabled(enabled: bool) -> Option<Self> {
        if !enabled {
            return None;
        }
        let path = std::env::temp_dir().join(format!("vidcraft-perf-{}.csv", std::process::id()));
        let file = match File::create(&path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("vidcraft: perf log disabled ({}): {error}", path.display());
                return None;
            }
        };
        let mut writer = BufWriter::new(file);
        if writeln!(
            writer,
            "pass,interval_ms,events_ms,panels_ms,video_ms,playlist_rows"
        )
        .is_err()
        {
            return None;
        }
        Some(Self {
            writer,
            path,
            video_timer: Arc::new(VideoTimer::default()),
            last_frame: None,
            frame_interval: Duration::ZERO,
            pending_pass: 0,
            samples: Vec::new(),
            finished: false,
        })
    }

    /// Timer shared with the video paint callback.
    pub fn video_timer(&self) -> Arc<VideoTimer> {
        Arc::clone(&self.video_timer)
    }

    /// Start a pass. `pass` is egui's cumulative pass number.
    pub fn begin_frame(&mut self, pass: u64) {
        let now = Instant::now();
        self.frame_interval = self
            .last_frame
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        self.last_frame = Some(now);
        self.pending_pass = pass;
    }

    /// Finish a pass and write its row.
    pub fn end_frame(&mut self, events: Duration, panels: Duration, playlist_rows: usize) {
        let sample = FrameSample {
            interval_ms: milliseconds(self.frame_interval),
            events_ms: milliseconds(events),
            panels_ms: milliseconds(panels),
            video_ms: milliseconds(self.video_timer.take()),
            playlist_rows,
        };
        let _ = writeln!(
            self.writer,
            "{},{:.3},{:.3},{:.3},{:.3},{}",
            self.pending_pass,
            sample.interval_ms,
            sample.events_ms,
            sample.panels_ms,
            sample.video_ms,
            sample.playlist_rows
        );
        self.samples.push(sample);
        if self.samples.len().is_multiple_of(FLUSH_EVERY) {
            let _ = self.writer.flush();
        }
    }

    /// Flush and print the summary once.
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let _ = self.writer.flush();
        if self.samples.is_empty() {
            return;
        }
        let mut intervals: Vec<f64> = self.samples.iter().map(|s| s.interval_ms).collect();
        let count = intervals.len();
        let mean = |pick: fn(&FrameSample) -> f64| {
            self.samples.iter().map(pick).sum::<f64>() / count as f64
        };
        if let Some(summary) = summarize(&mut intervals) {
            eprintln!(
                "vidcraft perf: {count} passes -> {} | interval p50/p95/p99/max {:.2}/{:.2}/{:.2}/{:.2} ms | events {:.2} ms | panels {:.2} ms | video {:.2} ms",
                self.path.display(),
                summary.p50,
                summary.p95,
                summary.p99,
                summary.max,
                mean(|s| s.events_ms),
                mean(|s| s.panels_ms),
                mean(|s| s.video_ms)
            );
        }
    }
}

impl Drop for PerfRecorder {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_interpolate() {
        let values = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(percentile(&values, 0.0), 1.0);
        assert_eq!(percentile(&values, 0.5), 2.5);
        assert_eq!(percentile(&values, 1.0), 4.0);
        assert!((percentile(&values, 0.95) - 3.85).abs() < 1e-9);
        assert_eq!(percentile(&[], 0.5), 0.0);
    }

    #[test]
    fn summarize_sorts_and_handles_empty() {
        assert_eq!(summarize(&mut []), None);
        let mut values = [4.0, 1.0, 3.0, 2.0];
        let summary = summarize(&mut values).unwrap();
        assert_eq!(values, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(summary.p50, 2.5);
        assert_eq!(summary.max, 4.0);
    }

    #[test]
    fn disabled_recorder_is_none() {
        assert!(PerfRecorder::with_enabled(false).is_none());
    }

    #[test]
    fn video_timer_reads_and_clears() {
        let timer = VideoTimer::default();
        timer.store(Duration::from_millis(7));
        assert_eq!(timer.take(), Duration::from_millis(7));
        assert_eq!(timer.take(), Duration::ZERO);
    }
}
