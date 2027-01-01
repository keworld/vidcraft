//! Auto-update orchestration: state machine, worker threads and skip policy.
//!
//! All network/disk work happens on worker threads; the UI thread only calls
//! [`Updater::check`], [`Updater::start_download`] and [`Updater::poll`].

use std::{
    path::PathBuf,
    sync::mpsc::{channel, Receiver, Sender},
    thread,
};

use semver::Version;
use vidcraft_update::{download, fetch, Kind, Release};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Auto,
    Manual,
}

#[derive(Debug)]
pub enum State {
    Idle,
    Checking(Trigger),
    UpToDate,
    Available(Release),
    Downloading(u8),
    /// Consumed by the install phase (P3).
    #[allow(dead_code)]
    Ready(PathBuf),
    /// Reached when the install command is spawned (install phase).
    #[allow(dead_code)]
    Installing,
    Failed(String),
}

impl State {
    /// Whether an update task is in flight (F6: no second task).
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking(_) | Self::Downloading(_) | Self::Ready(_) | Self::Installing
        )
    }
}

pub enum Msg {
    Checked(Result<Option<Release>, String>),
    Progress(u8),
    Downloaded(Result<PathBuf, String>),
    /// Result of the background install command (install phase).
    #[allow(dead_code)]
    Installed(Result<(), String>),
}

pub struct Updater {
    pub state: State,
    /// Trigger of the current (or most recently completed) check.
    pub trigger: Trigger,
    /// Signed release kept alongside the downloaded package for installation.
    pub current_release: Option<Release>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

/// Running package version used for the downgrade/uptodate comparison.
pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("package version must be semver")
}

/// Fetch the signed manifest and return the release only when it is newer.
pub fn latest(current: &Version) -> Result<Option<Release>, String> {
    let release = fetch().map_err(|e| e.to_string())?;
    Ok((release.manifest.version > *current).then_some(release))
}

/// Whether the update dialog should be shown on this frame (N4: automatic
/// dialogs are deferred while fullscreen; manual checks show immediately).
pub fn should_show_dialog(state: &State, trigger: Trigger, fullscreen: bool) -> bool {
    match state {
        State::Idle => false,
        State::Checking(t) => *t == Trigger::Manual,
        State::UpToDate | State::Failed(_) => trigger == Trigger::Manual,
        State::Available(_) | State::Downloading(_) | State::Ready(_) | State::Installing => {
            !fullscreen
        }
    }
}

impl Updater {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            state: State::Idle,
            trigger: Trigger::Auto,
            current_release: None,
            tx,
            rx,
        }
    }

    /// Start a background check. A manual check during an automatic one upgrades
    /// the trigger so its result is shown like a manual check (F6).
    pub fn check(&mut self, ctx: Option<egui::Context>, trigger: Trigger) {
        if self.state.is_busy() {
            if let State::Checking(current) = &mut self.state {
                if trigger == Trigger::Manual {
                    *current = Trigger::Manual;
                    self.trigger = Trigger::Manual;
                }
            }
            return;
        }
        self.trigger = trigger;
        self.state = State::Checking(trigger);
        let tx = self.tx.clone();
        let current = current_version();
        thread::spawn(move || {
            let _ = tx.send(Msg::Checked(latest(&current)));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Download the chosen release on a worker thread, reporting whole-percent
    /// progress as it arrives (F7).
    pub fn start_download(
        &mut self,
        ctx: Option<egui::Context>,
        release: Release,
        kind: Kind,
        dir: PathBuf,
    ) {
        self.current_release = Some(release.clone());
        self.state = State::Downloading(0);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = download(&release, kind, &dir, |percent| {
                let _ = tx.send(Msg::Progress(percent));
                if let Some(ctx) = &ctx {
                    ctx.request_repaint();
                }
            });
            let _ = tx.send(Msg::Downloaded(result.map_err(|e| e.to_string())));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Spawn the OS-specific install command on a worker thread (F7/F8).
    pub fn start_install(
        &mut self,
        ctx: Option<egui::Context>,
        dir: PathBuf,
        kind: Kind,
        release: Release,
    ) {
        self.state = State::Installing;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = crate::install::install(&dir, kind, &release);
            let _ = tx.send(Msg::Installed(result));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Drain worker messages once per frame.
    pub fn poll(&mut self, skipped: Option<&Version>) {
        while let Ok(msg) = self.rx.try_recv() {
            self.apply(msg, skipped);
        }
    }

    /// Apply one message; separated from `poll` so state transitions are tested
    /// deterministically without spawning network threads.
    pub fn apply(&mut self, msg: Msg, skipped: Option<&Version>) {
        match msg {
            Msg::Checked(result) => {
                let State::Checking(trigger) = self.state else {
                    return;
                };
                let manual = trigger == Trigger::Manual;
                self.state = match result {
                    Ok(Some(release))
                        if manual || skipped.is_none_or(|s| release.manifest.version > *s) =>
                    {
                        State::Available(release)
                    }
                    Ok(Some(_)) => State::Idle,
                    Ok(None) if manual => State::UpToDate,
                    Ok(None) => State::Idle,
                    Err(error) if manual => State::Failed(error),
                    Err(error) => {
                        // N2: automatic errors are logged only, never shown in the UI.
                        eprintln!("vidcraft: auto update check failed: {error}");
                        State::Idle
                    }
                };
            }
            Msg::Progress(percent) => {
                if matches!(self.state, State::Downloading(_)) {
                    self.state = State::Downloading(percent);
                }
            }
            Msg::Downloaded(Ok(path)) => {
                if matches!(self.state, State::Downloading(_)) {
                    self.state = State::Ready(path);
                }
            }
            Msg::Downloaded(Err(error)) | Msg::Installed(Err(error)) => {
                self.state = State::Failed(error);
            }
            Msg::Installed(Ok(())) => {
                self.current_release = None;
                self.state = State::Idle;
            }
        }
    }

    /// Version offered in the Available dialog (used by "Bỏ qua bản này").
    pub fn available_version(&self) -> Option<&Version> {
        match &self.state {
            State::Available(release) => Some(&release.manifest.version),
            _ => None,
        }
    }

    /// Reset to Idle (Remind later / dialog close).
    pub fn dismiss(&mut self) {
        self.state = State::Idle;
        self.current_release = None;
    }
}

#[cfg(test)]
#[path = "tests/update.rs"]
mod tests;
