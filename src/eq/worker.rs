//! EQ worker: owns the mpv handle on a dedicated thread, coalesces slider
//! previews and commits through the hand-written FFI (`crate::player::mpv`).
//!
//! The UI thread only sends [`EqMsg`] over an mpsc channel and drains
//! [`EqEvent`]; it never calls libmpv for EQ (NOTES N172).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::eq::dsp;
use crate::eq::graph::{filter_spec, preview_band_args, preview_preamp_args};
use crate::eq::model::{clamp_gain, EqState};
use crate::player::mpv;

/// Maximum preview rate while dragging: at most 30 commands/second (spec §5.1).
pub const PREVIEW_INTERVAL: Duration = Duration::from_millis(34);
/// Default sample rate before mpv reports `audio-params/samplerate`.
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// Messages from the UI to the worker.
#[derive(Debug, Clone)]
pub enum EqMsg {
    /// Slider drag preview for one band.
    Preview { band: usize, gain_db: f32 },
    /// Slider drag preview for the effective preamp.
    PreviewPreamp(f32),
    /// Full state commit (slider release, preset, band count, bypass, load).
    Commit(EqState),
    /// Re-read sample rate / passthrough and re-apply if they changed.
    Sync,
    /// Join cleanly before the mpv handle is destroyed.
    Shutdown,
}

/// Status/errors from the worker back to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EqEvent {
    Applied,
    Error(String),
    Passthrough(bool),
}

/// Minimal mpv operations the worker needs; boxed so tests can use a mock.
pub trait MpvBackend: Send {
    fn command(&self, args: &[&str]) -> i32;
    fn get_int64(&self, name: &str) -> Option<i64>;
    fn get_double(&self, name: &str) -> Option<f64>;
    fn get_string(&self, name: &str) -> Option<String>;
    fn error_string(&self, rc: i32) -> String {
        format!("mpv error {rc}")
    }
}

/// Raw libmpv handle wrapper. Only the worker thread ever touches it.
struct Handle(*mut c_void);
// libmpv's client API (mpv_command / mpv_get_property) is thread-safe.
unsafe impl Send for Handle {}

impl MpvBackend for Handle {
    fn command(&self, args: &[&str]) -> i32 {
        mpv::command(self.0, args)
    }
    fn get_int64(&self, name: &str) -> Option<i64> {
        let mut value = 0_i64;
        (mpv::get_property_int64(self.0, name, &mut value) >= 0).then_some(value)
    }
    fn get_double(&self, name: &str) -> Option<f64> {
        let mut value = 0.0;
        (mpv::get_property_double(self.0, name, &mut value) >= 0).then_some(value)
    }
    fn get_string(&self, name: &str) -> Option<String> {
        mpv::get_property_string(self.0, name)
    }
    fn error_string(&self, rc: i32) -> String {
        mpv::error_string(rc).unwrap_or_else(|| format!("mpv error {rc}"))
    }
}

/// Owner of the worker thread and its channels. Drop shuts the thread down,
/// so field order in `VidCraftApp` must place this before `Player`.
pub struct Worker {
    tx: Option<Sender<EqMsg>>,
    events: Receiver<EqEvent>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Spawn the worker for a live libmpv handle.
    pub fn spawn(handle: *mut c_void) -> Self {
        Self::spawn_backend(Box::new(Handle(handle)))
    }

    /// Spawn with an injected backend (used by unit tests).
    pub fn spawn_backend(backend: Box<dyn MpvBackend>) -> Self {
        let (tx, rx) = mpsc::channel();
        let (events_tx, events) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("eq-worker".to_string())
            .spawn(move || run(backend, rx, events_tx))
            .expect("spawn eq worker");
        Self {
            tx: Some(tx),
            events,
            thread: Some(thread),
        }
    }

    /// Send a message; a dead worker is ignored rather than panicking.
    pub fn send(&self, msg: EqMsg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(msg);
        }
    }

    /// Drain all pending status/error events.
    pub fn drain_events(&mut self) -> Vec<EqEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            out.push(event);
        }
        out
    }

    /// Stop the worker and join its thread before mpv is destroyed.
    pub fn shutdown(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// State kept private to the worker thread.
struct Runner {
    backend: Box<dyn MpvBackend>,
    events: Sender<EqEvent>,
    state: Option<EqState>,
    sample_rate: u32,
    passthrough: bool,
    last_preview: Option<Instant>,
}

impl Runner {
    fn new(backend: Box<dyn MpvBackend>, events: Sender<EqEvent>) -> Self {
        Self {
            backend,
            events,
            state: None,
            sample_rate: DEFAULT_SAMPLE_RATE,
            passthrough: false,
            last_preview: None,
        }
    }

    fn report(&self, message: impl Into<String>) {
        let _ = self.events.send(EqEvent::Error(message.into()));
    }

    fn ok(&self, rc: i32, action: &str) -> Result<(), String> {
        if rc < 0 {
            Err(format!("EQ {action}: {}", self.backend.error_string(rc)))
        } else {
            Ok(())
        }
    }

    /// Read mpv's sample rate and passthrough state; returns whether the
    /// sample rate changed.
    fn sync(&mut self) -> bool {
        let rate = self
            .backend
            .get_int64("audio-params/samplerate")
            .and_then(|v| u32::try_from(v).ok())
            .or_else(|| {
                self.backend.get_double("audio-params/samplerate").and_then(|v| {
                    (v.is_finite() && v > 0.0 && v <= u32::MAX as f64).then_some(v as u32)
                })
            })
            .filter(|&v| v >= 8_000)
            .unwrap_or(self.sample_rate);
        let passthrough = self
            .backend
            .get_string("audio-spdif")
            .is_some_and(|v| !v.trim().is_empty());
        let sample_rate_changed = rate != self.sample_rate;
        self.sample_rate = rate;
        if passthrough != self.passthrough {
            self.passthrough = passthrough;
            let _ = self.events.send(EqEvent::Passthrough(passthrough));
        }
        sample_rate_changed
    }

    fn effective_spec(&self, state: &EqState) -> String {
        let mut effective = state.clone();
        effective.enabled = state.enabled && !self.passthrough;
        let preamp = state.effective_preamp_db(self.sample_rate);
        filter_spec(&effective, preamp, self.sample_rate)
    }

    fn commit_state(&mut self, state: EqState) {
        let spec = self.effective_spec(&state);
        // Replace the labeled filter instead of stacking duplicates. Removing a
        // missing filter is harmless (error ignored); this keeps the graph clean
        // across file loads and avoids repeated add-on-seek regressions.
        let _ = self.backend.command(&["af", "remove", crate::eq::graph::FILTER_LABEL]);
        match self.ok(self.backend.command(&["af", "add", &spec]), "apply failed") {
            Ok(()) => {
                self.state = Some(state);
                let _ = self.events.send(EqEvent::Applied);
            }
            Err(message) => {
                // Keep the last valid state; never stop playback (N-03).
                self.report(message);
            }
        }
    }

    fn commit_last(&mut self) {
        if let Some(state) = self.state.clone() {
            self.commit_state(state);
        }
    }

    fn apply_previews(
        &mut self,
        bands: HashMap<usize, f32>,
        preamp: Option<f32>,
        now: Instant,
    ) {
        let Some(last) = self.state.clone() else {
            // No committed graph yet: a commit creates it.
            self.commit_last();
            return;
        };
        if self.passthrough || !last.enabled {
            return;
        }
        if let Some(previous) = self.last_preview {
            if now.saturating_duration_since(previous) < PREVIEW_INTERVAL {
                return;
            }
        }
        self.last_preview = Some(now);

        let mut preview = last.clone();
        let mut changed_bands: Vec<(usize, f32)> = bands.into_iter().collect();
        changed_bands.sort_by_key(|(i, _)| *i);
        for (index, gain) in &changed_bands {
            if let Some(band) = preview.bands.get_mut(*index) {
                band.gain_db = clamp_gain(*gain);
            }
        }
        preview.source_curve = preview.bands.clone();

        let mut commands: Vec<Vec<String>> = Vec::new();
        let effective_preamp = if let Some(value) = preamp {
            value
        } else if preview.auto_preamp {
            dsp::auto_preamp(&preview, self.sample_rate)
        } else {
            preview.effective_preamp_db(self.sample_rate)
        };
        if preview.auto_preamp || preamp.is_some() {
            commands.push(preview_preamp_args(effective_preamp));
        }
        for (index, _) in &changed_bands {
            if let Some(band) = preview.bands.get(*index) {
                commands.push(preview_band_args(*index, band.gain_db));
            }
        }
        for args in commands {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            if let Err(err) = self.ok(self.backend.command(&refs), "preview failed") {
                // Preview error -> commit restores the full configuration.
                self.report(err);
                self.commit_last();
                return;
            }
        }
    }
}

/// One drained batch of UI messages, coalesced per spec §5.4.
#[derive(Debug, Default)]
struct Batch {
    shutdown: bool,
    sync: bool,
    commit: Option<EqState>,
    bands: HashMap<usize, f32>,
    preamp: Option<f32>,
}

fn drain_batch(first: EqMsg, rx: &Receiver<EqMsg>) -> Batch {
    let mut batch = Batch::default();
    let mut pending = Some(first);
    while let Some(msg) = pending.take().or_else(|| rx.try_recv().ok()) {
        match msg {
            EqMsg::Preview { band, gain_db } => {
                batch.bands.insert(band, gain_db);
            }
            EqMsg::PreviewPreamp(db) => batch.preamp = Some(db),
            EqMsg::Commit(state) => {
                batch.commit = Some(state);
                batch.bands.clear();
                batch.preamp = None;
            }
            EqMsg::Sync => batch.sync = true,
            EqMsg::Shutdown => {
                batch.shutdown = true;
                break;
            }
        }
    }
    batch
}

fn run(backend: Box<dyn MpvBackend>, rx: Receiver<EqMsg>, events: Sender<EqEvent>) {
    let mut runner = Runner::new(backend, events);
    loop {
        let Ok(first) = rx.recv() else {
            return;
        };
        let mut batch = drain_batch(first, &rx);
        if batch.shutdown {
            return;
        }
        if batch.sync {
            let rate_changed = runner.sync();
            if rate_changed {
                if let Some(state) = batch.commit.clone().or_else(|| runner.state.clone()) {
                    runner.commit_state(state);
                }
            }
        }
        if let Some(state) = batch.commit.take() {
            runner.commit_state(state);
        } else if !batch.bands.is_empty() || batch.preamp.is_some() {
            runner.apply_previews(batch.bands, batch.preamp, Instant::now());
        }
    }
}
