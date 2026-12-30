//! Audio visualizer for audio-only playback.
//!
//! The pipeline is: FFmpeg decodes the selected audio track to mono f32
//! (decoder) -> a worker thread windows and analyses it (analyzer) ->
//! timestamped band frames land in a bounded timeline (timeline) -> the UI
//! picks the frame for the audible position (clock) and paints it (render).
//!
//! This module root is the controller: it owns the worker, the timeline, the
//! playback clock and the bar animation state, and exposes one `update` per
//! frame plus `paint`. It never spawns work on the UI thread and never blocks
//! it: the worker thread reads FFmpeg's pipe.

pub mod analyzer;
pub mod clock;
pub mod config;
pub mod decoder;
pub mod effects;
pub mod render;
pub mod timeline;
pub mod waveform;
pub mod worker;

pub use config::VisualizerConfig;
pub use render::BarsState;

use std::time::{Duration, Instant};

use crate::settings::Settings;

use clock::PlaybackClock;
use decoder::AudioInput;
use effects::EffectsState;
use timeline::Timeline;
use worker::Worker;

/// Wait this long after the last seek before restarting the decoder.
pub const SEEK_DEBOUNCE: Duration = Duration::from_millis(100);
/// Polling period while data is being buffered or bars are decaying.
pub const POLL_INTERVAL: Duration = Duration::from_millis(16);
/// Window over which the FPS limit is counted.
pub const FPS_WINDOW: Duration = Duration::from_secs(1);

/// Caps the repaints the visualizer asks for. Frames the app paints anyway
/// (mpv events, input) pass through `update` too and count against the cap,
/// so a low limit really lowers the frame rate instead of adding to it.
#[derive(Debug, Default)]
struct RepaintBudget {
    window: Option<Instant>,
    frames: u32,
}

impl RepaintBudget {
    fn reset(&mut self) {
        self.window = None;
        self.frames = 0;
    }

    /// Count this frame; returns the repaint delay to request, if any.
    ///
    /// A frame is requested only while the observed rate is below the cap
    /// (`frames < cap * elapsed + 1`): once mpv's own repaints already keep
    /// the rate at the cap, the visualizer stops adding frames. The first
    /// frame of a window always asks for one.
    fn request(&mut self, now: Instant, cap: u32) -> Option<Duration> {
        let window = match self.window {
            Some(window) if now.saturating_duration_since(window) < FPS_WINDOW => window,
            _ => {
                self.window = Some(now);
                self.frames = 0;
                now
            }
        };
        let elapsed = now.saturating_duration_since(window).as_secs_f64();
        self.frames = self.frames.saturating_add(1);
        if cap == 0 {
            return Some(Duration::ZERO);
        }
        let allowed = f64::from(cap) * elapsed + 1.0;
        if self.frames == 1 || f64::from(self.frames) < allowed {
            Some(Duration::from_secs_f64(1.0 / f64::from(cap)))
        } else {
            None
        }
    }
}

/// What the visualizer shows this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// A real video is playing, or the user turned the visualizer off.
    Disabled,
    /// A file was just opened or seeked: bars fall while data arrives.
    Buffering,
    /// Band frames matching the audible position are available.
    Running,
    /// Playback is paused: bars fall and then hold still.
    Paused,
    /// No analysable audio (missing FFmpeg, decode error, network URL):
    /// static background and the song title.
    Fallback,
}

/// Media the visualizer analyses, resolved from the player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInput {
    /// Local media file path (or URL, which falls back).
    pub path: String,
    /// Selected audio track ff-index inside `path`.
    pub stream: Option<u32>,
    /// External audio file, when the selected track lives outside `path`.
    pub external: Option<String>,
    /// The file has a real video track (album art does not count).
    pub has_video: bool,
}

impl MediaInput {
    fn audio_input(&self) -> AudioInput {
        AudioInput {
            path: self.path.clone(),
            stream: self.stream,
            external: self.external.clone(),
        }
    }
}

/// Everything one `update` needs; the app reads it from the player.
#[derive(Debug, Clone)]
pub struct FrameInput {
    pub now: Instant,
    pub media: Option<MediaInput>,
    pub audio_pts: Option<f64>,
    pub position: f64,
    pub speed: f64,
    pub paused: bool,
    /// mpv has no file/playlist left (stopped or ended): the visualizer goes
    /// away like the video does.
    pub idle: bool,
    pub seeking: bool,
    /// Bumped by mpv on every file load.
    pub generation: u64,
}

/// Controller: state machine, worker ownership and bar animation.
pub struct Visualizer {
    config: VisualizerConfig,
    state: State,
    clock: PlaybackClock,
    timeline: Timeline,
    bars: BarsState,
    /// Animated ambience (flowing colors, glow, particles, ripples).
    effects: EffectsState,
    /// Waveform of the frame at the clock, for the waveform style.
    waveform: Vec<f32>,
    worker: Option<Worker>,
    media: Option<MediaInput>,
    generation: u64,
    /// Last time a seek or discontinuity was seen (debounce before restart).
    seek_activity: Option<Instant>,
    /// The failure was logged; no popup loop and no continuous retry.
    reported_failure: bool,
    /// The pipeline failed for this media: wait for a media/settings change.
    gave_up: bool,
    /// Avoid spawning ffmpeg repeatedly (process spawn can block on Windows).
    last_spawn_attempt: Option<Instant>,
    /// FPS cap accounting for the repaints requested while running.
    budget: RepaintBudget,
}

impl Visualizer {
    pub fn new(settings: &Settings) -> Self {
        Self {
            config: VisualizerConfig::read(settings),
            state: State::Disabled,
            clock: PlaybackClock::default(),
            timeline: Timeline::new(),
            bars: BarsState::default(),
            effects: EffectsState::default(),
            waveform: Vec::new(),
            worker: None,
            media: None,
            generation: 0,
            seek_activity: None,
            reported_failure: false,
            gave_up: false,
            last_spawn_attempt: None,
            budget: RepaintBudget::default(),
        }
    }

    /// Whether the visualizer owns the video area this frame.
    pub fn active(&self) -> bool {
        self.state != State::Disabled
    }

    /// One controller step per frame. Returns how long until the next repaint
    /// is needed (`None` = no repaint scheduled by the visualizer).
    pub fn update(&mut self, input: FrameInput, settings: &Settings) -> Option<Duration> {
        let now = input.now;
        let config = VisualizerConfig::read(settings);
        if config.bands != self.config.bands {
            // A new band count needs a new analyzer.
            self.stop_worker();
            self.timeline.clear();
            self.bars.reset();
        }
        if config != self.config {
            // A settings change is a reason to retry a given-up pipeline.
            self.gave_up = false;
            self.config = config;
        }

        self.clock.set_rate(input.speed, input.paused, now);
        let sampled = input.audio_pts.or(Some(input.position));
        let jump = match sampled {
            Some(pts) => self.clock.sample(pts, now),
            None => false,
        };

        if input.generation != self.generation {
            self.generation = input.generation;
            self.on_media_changed(now);
        }
        if input.media != self.media {
            self.media = input.media;
            self.on_media_changed(now);
        }

        let Some(media) = self.media.clone() else {
            return self.disable();
        };
        if !self.config.enabled || media.has_video || input.idle {
            return self.disable();
        }
        if is_network_media(&media.path) {
            self.stop_worker();
            self.timeline.clear();
            self.bars.reset();
            self.state = State::Fallback;
            return None;
        }

        // Seek, A-B loop jump or track switch: drop the session. A drag on
        // the seek bar restarts only once the position settles.
        if input.seeking || jump {
            self.stop_worker();
            self.timeline.clear();
            self.seek_activity = if input.seeking { Some(now) } else { None };
        }
        if input.seeking {
            self.seek_activity = Some(now);
        }
        if let Some(activity) = self.seek_activity {
            if now.saturating_duration_since(activity) < SEEK_DEBOUNCE {
                self.state = State::Buffering;
                self.bars.update(&[], now, &self.config);
                return Some(POLL_INTERVAL);
            }
            self.seek_activity = None;
        }

        let Some(time) = self.clock.time(now) else {
            self.state = State::Buffering;
            self.bars.update(&[], now, &self.config);
            return Some(POLL_INTERVAL);
        };

        // The window was hidden: the backlog is useless, restart here.
        if self.timeline.drifted(time) {
            self.stop_worker();
            self.timeline.clear();
        }

        if self.worker.is_none() && !self.gave_up {
            let can_spawn = self
                .last_spawn_attempt
                .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(2));
            if !can_spawn {
                self.state = State::Buffering;
                self.bars.update(&[], now, &self.config);
                return Some(POLL_INTERVAL);
            }
            self.last_spawn_attempt = Some(now);
            match Worker::spawn(&media.audio_input(), time, self.config.bands) {
                Ok(worker) => {
                    self.worker = Some(worker);
                    self.reported_failure = false;
                }
                Err(error) => {
                    self.gave_up = true;
                    self.state = State::Fallback;
                    self.report_failure(format_args!("cannot start FFmpeg: {error}"));
                    self.bars.update(&[], now, &self.config);
                    return None;
                }
            }
        }

        let mut exhausted = false;
        if let Some(worker) = self.worker.as_mut() {
            while self.timeline.needs_data(time) {
                match worker.try_recv() {
                    Some(frame) => self.timeline.push(frame),
                    None => break,
                }
            }
            exhausted = worker.finished() && self.timeline.frame_at(time).is_none();
        }
        self.timeline.drop_before(time);
        if exhausted {
            // The decoder ended before the clock: nothing left to show.
            self.state = State::Fallback;
            self.report_failure(format_args!("no audio could be decoded"));
            self.bars.update(&[], now, &self.config);
            return None;
        }

        let frame = if input.paused {
            None
        } else {
            self.timeline.frame_at(time)
        };
        self.waveform.clear();
        if let Some(frame) = frame {
            self.waveform.extend_from_slice(&frame.waveform);
        }
        let target: &[f32] = frame.map(|frame| frame.bands.as_slice()).unwrap_or(&[]);
        let animating = self.bars.update(target, now, &self.config);
        self.effects.update(target, now, self.config.effects);
        self.state = if input.paused {
            State::Paused
        } else if frame.is_some() {
            State::Running
        } else {
            State::Buffering
        };
        if input.paused {
            return animating.then_some(POLL_INTERVAL);
        }
        match self.state {
            State::Running => self.budget.request(now, self.config.fps_limit),
            State::Buffering => Some(POLL_INTERVAL),
            _ => None,
        }
    }

    /// Draw the visualizer into `area` (the video surface).
    pub fn paint(&mut self, ui: &egui::Ui, area: egui::Rect, title: &str) {
        if !self.active() {
            return;
        }
        let painter = ui.painter().with_clip_rect(area);
        match self.state {
            State::Disabled => {}
            State::Fallback => {
                render::draw_fallback(&painter, area, title, &self.config.theme);
            }
            _ => {
                let view = render::SpectrumView {
                    levels: self.bars.levels(),
                    peaks: self.bars.peaks(),
                    waveform: &self.waveform,
                    peak_hold: self.config.peak_hold,
                    theme: &self.config.theme,
                    effects: self.config.effects.then_some(&self.effects),
                };
                render::draw(&painter, area, self.config.style, &view);
            }
        }
    }

    /// Release the FFmpeg child and the worker thread (app exit).
    pub fn shutdown(&mut self) {
        self.stop_worker();
        self.state = State::Disabled;
    }

    fn on_media_changed(&mut self, now: Instant) {
        self.stop_worker();
        self.timeline.clear();
        self.bars.reset();
        self.effects.reset();
        self.waveform.clear();
        self.clock.reset();
        self.budget.reset();
        self.seek_activity = Some(now);
        self.gave_up = false;
        self.reported_failure = false;
        self.last_spawn_attempt = None;
    }

    fn disable(&mut self) -> Option<Duration> {
        if matches!(self.state, State::Disabled) && self.worker.is_none() {
            return None;
        }
        self.stop_worker();
        self.timeline.clear();
        self.bars.reset();
        self.effects.reset();
        self.budget.reset();
        self.state = State::Disabled;
        None
    }

    fn stop_worker(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            worker.stop();
        }
    }

    /// Log one line per failed session (stderr is the app's only log).
    fn report_failure(&mut self, message: std::fmt::Arguments<'_>) {
        if self.reported_failure {
            return;
        }
        self.reported_failure = true;
        eprintln!("vidcraft: audio visualizer: {message}");
    }
}

impl Drop for Visualizer {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

/// Whether the media is a network URL (no local seeking/decoding).
fn is_network_media(path: &str) -> bool {
    match path.split_once("://") {
        Some((scheme, _)) => !scheme.eq_ignore_ascii_case("file"),
        None => false,
    }
}

#[cfg(test)]
#[path = "../tests/visualizer/mod.rs"]
mod tests;
