use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::eq::model::EqState;
use crate::eq::worker::{EqEvent, EqMsg, MpvBackend, Worker};

#[derive(Default)]
struct MockMpv {
    commands: Mutex<Vec<Vec<String>>>,
    samplerate: Mutex<i64>,
    spdif: Mutex<String>,
    fail_preview: AtomicBool,
    fail_commit: AtomicBool,
}

#[derive(Clone)]
struct Shared(Arc<MockMpv>);

impl Shared {
    fn new() -> (Self, Arc<MockMpv>) {
        let inner = Arc::new(MockMpv::default());
        (Self(inner.clone()), inner)
    }
    fn recorded(&self) -> Vec<Vec<String>> {
        self.0.commands.lock().unwrap().clone()
    }
}

impl MpvBackend for Shared {
    fn command(&self, args: &[&str]) -> i32 {
        self.0
            .commands
            .lock()
            .unwrap()
            .push(args.iter().map(|s| (*s).to_string()).collect());
        if args.first().map(|s| *s) == Some("af-command") && self.0.fail_preview.load(Ordering::SeqCst) {
            return -10;
        }
        if args.first().map(|s| *s) == Some("af") && self.0.fail_commit.load(Ordering::SeqCst) {
            return -10;
        }
        0
    }
    fn get_int64(&self, name: &str) -> Option<i64> {
        (name == "audio-params/samplerate").then(|| *self.0.samplerate.lock().unwrap())
    }
    fn get_double(&self, _name: &str) -> Option<f64> {
        None
    }
    fn get_string(&self, name: &str) -> Option<String> {
        (name == "audio-spdif").then(|| self.0.spdif.lock().unwrap().clone())
    }
    fn error_string(&self, _rc: i32) -> String {
        "error running command".to_string()
    }
}

fn wait_for<F: Fn() -> bool>(condition: F) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out waiting for worker state");
}

#[test]
fn coalesces_previews_to_latest_per_band() {
    let (backend, _mpv) = Shared::new();
    let mut worker = Worker::spawn_backend(Box::new(backend.clone()));
    worker.send(EqMsg::Commit(EqState::flat(10)));
    wait_for(|| !worker.drain_events().is_empty());

    for gain in [1.0, 2.0, 3.5] {
        worker.send(EqMsg::Preview { band: 0, gain_db: gain });
    }
    worker.send(EqMsg::Preview { band: 3, gain_db: -2.0 });
    worker.send(EqMsg::Sync);
    wait_for(|| backend.recorded().iter().any(|c| c.get(4).map(String::as_str) == Some("equalizer@b3")));

    let commands = backend.recorded();
    let band0: Vec<&Vec<String>> = commands
        .iter()
        .filter(|c| c.get(4).map(String::as_str) == Some("equalizer@b0"))
        .collect();
    assert_eq!(band0.len(), 1, "only the latest preview for band 0 must be sent: {commands:?}");
    assert_eq!(band0[0][3], "3.5");
    assert!(commands.iter().any(|c| c.get(3).map(String::as_str) == Some("-2.0")));
    worker.shutdown();
}

#[test]
fn commit_replaces_pending_previews() {
    let (backend, _mpv) = Shared::new();
    let mut worker = Worker::spawn_backend(Box::new(backend.clone()));
    let mut state = EqState::flat(10);
    state.set_band_gain(0, 5.0);
    worker.send(EqMsg::Preview { band: 0, gain_db: 9.0 });
    worker.send(EqMsg::Commit(state));
    wait_for(|| backend.recorded().iter().any(|c| c.first().map(String::as_str) == Some("af")));

    std::thread::sleep(Duration::from_millis(60));
    let commands = backend.recorded();
    assert!(commands.iter().all(|c| c.first().map(String::as_str) != Some("af-command")), "{commands:?}");
    assert!(commands.iter().any(|c| c.get(2).is_some_and(|s| s.contains("g=5.0"))));
    worker.shutdown();
}

#[test]
fn preview_error_falls_back_to_commit() {
    let (backend, mpv) = Shared::new();
    mpv.fail_preview.store(true, Ordering::SeqCst);
    let mut worker = Worker::spawn_backend(Box::new(backend.clone()));
    let mut state = EqState::flat(5);
    state.enabled = true;
    state.set_band_gain(1, 4.0);
    worker.send(EqMsg::Commit(state));
    wait_for(|| worker.drain_events().iter().any(|e| matches!(e, EqEvent::Applied)));

    worker.send(EqMsg::Preview { band: 1, gain_db: 6.0 });
    wait_for(|| backend.recorded().iter().filter(|c| c.first().map(String::as_str) == Some("af")).count() >= 2);
    let events = worker.drain_events();
    assert!(events.iter().any(|e| matches!(e, EqEvent::Error(_))), "{events:?}");
    let commits: Vec<_> = backend
        .recorded()
        .into_iter()
        .filter(|c| c.first().map(String::as_str) == Some("af"))
        .collect();
    assert!(commits.last().unwrap()[2].contains("g=4.0"), "commit must restore last state");
    worker.shutdown();
}

#[test]
fn commit_error_reports_without_panic() {
    let (backend, mpv) = Shared::new();
    mpv.fail_commit.store(true, Ordering::SeqCst);
    let mut worker = Worker::spawn_backend(Box::new(backend.clone()));
    worker.send(EqMsg::Commit(EqState::flat(10)));
    wait_for(|| worker.drain_events().iter().any(|e| matches!(e, EqEvent::Error(_))));

    mpv.fail_commit.store(false, Ordering::SeqCst);
    worker.send(EqMsg::Commit(EqState::flat(5)));
    wait_for(|| worker.drain_events().iter().any(|e| matches!(e, EqEvent::Applied)));
    worker.shutdown();
}

#[test]
fn sample_rate_change_recomputes_graph_and_passthrough_bypasses() {
    let (backend, mpv) = Shared::new();
    *mpv.samplerate.lock().unwrap() = 48_000;
    let mut worker = Worker::spawn_backend(Box::new(backend.clone()));
    let mut state = EqState::flat(31);
    state.enabled = true;
    for band in &mut state.bands {
        band.gain_db = 6.0;
    }
    state.source_curve = state.bands.clone();
    worker.send(EqMsg::Commit(state));
    wait_for(|| worker.drain_events().iter().any(|e| matches!(e, EqEvent::Applied)));
    let first = backend.recorded()[0][2].clone();
    assert_eq!(first.matches("equalizer@b").count(), 31);

    *mpv.samplerate.lock().unwrap() = 32_000;
    worker.send(EqMsg::Sync);
    wait_for(|| backend.recorded().len() >= 2);
    let second = backend.recorded()[1][2].clone();
    assert_eq!(second.matches("equalizer@b").count(), 29);
    let preamp = |spec: &str| {
        spec.split("volume@pre=volume=")
            .nth(1)
            .unwrap()
            .split(',')
            .next()
            .unwrap()
            .to_string()
    };
    assert_ne!(preamp(&first), preamp(&second), "auto preamp must follow sample rate");

    *mpv.spdif.lock().unwrap() = "ac3,eac3".to_string();
    worker.send(EqMsg::Sync);
    wait_for(|| worker.drain_events().iter().any(|e| matches!(e, EqEvent::Passthrough(true))));
    assert!(backend.recorded().last().unwrap()[2].starts_with("@eq:!lavfi=["));
    worker.shutdown();
}
