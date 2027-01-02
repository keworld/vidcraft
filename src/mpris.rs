//! MPRIS server: VidCraft as a media player that desktop controls can drive
//! (Cinnamon/KDE sound applets, media keys, Bluetooth headsets, playerctl).
//!
//! Linux-only: on Linux, `mpris-server` is async and runs on its own thread with
//! an async-io executor. The UI thread only exchanges messages: state goes out
//! through an async channel, commands come back through a std channel.
//! On other platforms this module compiles to a no-op stub.

#[cfg(target_os = "linux")]
use std::sync::mpsc::{self, Receiver, Sender};

#[cfg(target_os = "linux")]
use mpris_server::{
    zbus, LoopStatus as MprisLoop, Metadata, PlaybackStatus, Player, Time, Volume,
};

/// Playback state as MPRIS sees it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Playback {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// Loop mode as MPRIS sees it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Loop {
    #[default]
    None,
    Track,
    Playlist,
}

/// Snapshot of what the UI is playing, published when it changes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NowPlaying {
    pub title: String,
    /// D-Bus object path identifying the current track.
    pub track_id: String,
    pub playback: Playback,
    /// Media duration in seconds, when known.
    pub length: Option<f64>,
    /// 0..=1, as MPRIS expects.
    pub volume: f64,
    pub loop_status: Loop,
    pub shuffle: bool,
}

/// A command sent by a desktop media control.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum Command {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// Relative seek in seconds.
    Seek(f64),
    /// Absolute position in seconds.
    SetPosition(f64),
    /// 0..=1.
    SetVolume(f64),
    SetLoop(Loop),
    SetShuffle(bool),
    Raise,
    Quit,
}

/// UI-side handle of the MPRIS server.
#[cfg(target_os = "linux")]
pub struct Mpris {
    updates: async_channel::Sender<Update>,
    commands: Receiver<Command>,
    /// Last published snapshot: identical states are not re-sent.
    published: Option<NowPlaying>,
    /// Last position sent to MPRIS (it is throttled, not a property change).
    position: f64,
    /// Current now-playing artwork URI, written next to the temp dir.
    art_url: Option<String>,
    /// Throttle for artwork retries while none is available yet.
    last_art_attempt: Option<std::time::Instant>,
    /// Serial of the artwork file: a new URL per track defeats applet caching.
    art_serial: u64,
}

#[cfg(target_os = "linux")]
enum Update {
    State(NowPlaying, Option<String>),
    Position(f64),
    Seeked(f64),
}

/// Position updates are throttled: MPRIS clients poll `Position`, it has no
/// change signal, so a coarse update is enough and D-Bus stays quiet.
#[cfg(target_os = "linux")]
const POSITION_STEP: f64 = 0.25;

#[cfg(target_os = "linux")]
impl Mpris {
    /// Start the MPRIS server thread. `None` only when the thread cannot be
    /// spawned; a missing D-Bus session disables the server with a log line.
    pub fn start() -> Option<Self> {
        // Remove leftover artwork files from previous runs that exited
        // abnormally (kill/crash) and therefore could not clean up.
        cleanup_stale_art_in(&std::env::temp_dir(), std::process::id());
        let (updates, update_rx) = async_channel::unbounded();
        let (command_tx, commands) = mpsc::channel();
        std::thread::Builder::new()
            .name("mpris".into())
            .spawn(move || {
                if let Err(error) = serve(update_rx, command_tx) {
                    eprintln!("vidcraft: MPRIS disabled: {error}");
                }
            })
            .ok()?;
        Some(Self {
            updates,
            commands,
            published: None,
            position: f64::NEG_INFINITY,
            art_url: None,
            last_art_attempt: None,
            art_serial: 0,
        })
    }

    /// Whether the caller should try to provide artwork now: on a track
    /// change, else at most once a second until one is available.
    pub fn art_needed(&mut self, state: &NowPlaying) -> bool {
        if self.art_url.is_some() {
            return self
                .published
                .as_ref()
                .is_none_or(|published| published.title != state.title);
        }
        let due = self
            .last_art_attempt
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1));
        if due {
            self.last_art_attempt = Some(std::time::Instant::now());
        }
        due
    }

    /// Publish the current state; unchanged snapshots are dropped. `art` is a
    /// keyframe JPEG used as the desktop now-playing artwork.
    pub fn publish(&mut self, state: NowPlaying, art: Option<Vec<u8>>) {
        let title_changed = self
            .published
            .as_ref()
            .is_none_or(|published| published.title != state.title);
        if !title_changed && art.is_none() && self.published.as_ref() == Some(&state) {
            return;
        }
        if title_changed {
            // Never show the previous track's artwork.
            self.drop_art();
        }
        if let Some(art) = art {
            if let Some(png) = square_png(&art) {
                self.art_serial += 1;
                self.drop_art();
                self.art_url = write_art(&png, self.art_serial);
            }
        }
        self.published = Some(state.clone());
        let _ = self
            .updates
            .try_send(Update::State(state, self.art_url.clone()));
    }

    /// Keep MPRIS's `Position` roughly current (throttled).
    pub fn position(&mut self, position: f64) {
        if (position - self.position).abs() < POSITION_STEP {
            return;
        }
        self.position = position;
        let _ = self.updates.try_send(Update::Position(position));
    }

    /// Tell MPRIS that the player seeked to `position` seconds.
    pub fn seeked(&self, position: f64) {
        let _ = self.updates.try_send(Update::Seeked(position));
    }

    /// Commands received since the last call.
    pub fn drain(&mut self) -> Vec<Command> {
        self.commands.try_iter().collect()
    }

    /// Remove the artwork file of the previous track.
    fn drop_art(&mut self) {
        if let Some(url) = self.art_url.take() {
            if let Some(path) = url.strip_prefix("file://") {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

// The app drops the Mpris handle when it exits; removing the artwork file
// here also covers a normal exit (files were only removed on track change).
#[cfg(target_os = "linux")]
impl Drop for Mpris {
    fn drop(&mut self) {
        self.drop_art();
        // Also sweep stale leftovers from previous crashed/killed runs.
        cleanup_stale_art_in(&std::env::temp_dir(), std::process::id());
    }
}

/// Server thread: build the player, wire its callbacks and run its D-Bus
/// service while applying UI updates.
#[cfg(target_os = "linux")]
fn serve(
    updates: async_channel::Receiver<Update>,
    commands: Sender<Command>,
) -> zbus::Result<()> {
    async_io::block_on(async move {
        let player = Player::builder("vidcraft")
            .identity("VidCraft")
            .desktop_entry("vidcraft")
            .can_quit(true)
            .can_raise(true)
            .can_play(true)
            .can_pause(true)
            .can_seek(true)
            .can_go_next(true)
            .can_go_previous(true)
            .build()
            .await?;
        connect(&player, &commands);
        let run = player.run();
        let pump = async {
            while let Ok(update) = updates.recv().await {
                match update {
                    Update::State(state, art_url) => {
                        apply(&player, &state, art_url.as_deref()).await
                    }
                    Update::Position(position) => player.set_position(time(position)),
                    Update::Seeked(position) => {
                        player.set_position(time(position));
                        let _ = player.seeked(time(position)).await;
                    }
                }
            }
        };
        futures_lite::future::or(run, pump).await;
        Ok::<(), zbus::Error>(())
    })
}

/// Send a command to the UI and wake it: it may be idle or minimized, and
/// nothing else would repaint it (the command would sit unread).
#[cfg(target_os = "linux")]
fn send(tx: &Sender<Command>, command: Command) {
    let _ = tx.send(command);
    crate::player::event_loop::request_repaint();
}

/// Route the player's method calls and property setters to the UI thread.
#[cfg(target_os = "linux")]
fn connect(player: &Player, commands: &Sender<Command>) {
    macro_rules! connect {
        ($method:ident, $command:expr) => {{
            let tx = commands.clone();
            player.$method(move |_| send(&tx, $command));
        }};
    }
    connect!(connect_play, Command::Play);
    connect!(connect_pause, Command::Pause);
    connect!(connect_play_pause, Command::PlayPause);
    connect!(connect_stop, Command::Stop);
    connect!(connect_next, Command::Next);
    connect!(connect_previous, Command::Previous);
    connect!(connect_raise, Command::Raise);
    connect!(connect_quit, Command::Quit);
    {
        let tx = commands.clone();
        player.connect_seek(move |_, offset| {
            send(&tx, Command::Seek(micros_to_secs(offset)));
        });
    }
    {
        let tx = commands.clone();
        player.connect_set_position(move |player, track, position| {
            // Spec: ignore the request when it names another track.
            if player.metadata().trackid().as_ref() == Some(track) {
                send(&tx, Command::SetPosition(micros_to_secs(position)));
            }
        });
    }
    {
        let tx = commands.clone();
        player.connect_set_volume(move |_, volume: Volume| {
            send(&tx, Command::SetVolume(volume));
        });
    }
    {
        let tx = commands.clone();
        player.connect_set_loop_status(move |_, status| {
            send(
                &tx,
                Command::SetLoop(match status {
                    MprisLoop::None => Loop::None,
                    MprisLoop::Track => Loop::Track,
                    MprisLoop::Playlist => Loop::Playlist,
                }),
            );
        });
    }
    {
        let tx = commands.clone();
        player.connect_set_shuffle(move |_, shuffle| {
            send(&tx, Command::SetShuffle(shuffle));
        });
    }
}

/// Push one UI snapshot to the MPRIS properties.
#[cfg(target_os = "linux")]
async fn apply(player: &Player, state: &NowPlaying, art_url: Option<&str>) {
    let _ = player.set_playback_status(playback_status(state.playback)).await;
    let _ = player.set_loop_status(loop_status(state.loop_status)).await;
    let _ = player.set_shuffle(state.shuffle).await;
    let _ = player.set_volume(state.volume).await;
    let mut metadata = Metadata::builder().title(state.title.clone());
    if let Ok(track_id) = mpris_server::TrackId::try_from(state.track_id.as_str()) {
        metadata = metadata.trackid(track_id);
    }
    if let Some(length) = state.length {
        metadata = metadata.length(time(length));
    }
    if let Some(art_url) = art_url {
        metadata = metadata.art_url(art_url);
    }
    let _ = player.set_metadata(metadata.build()).await;
}

/// Map the UI playback state to the MPRIS enum.
#[cfg(target_os = "linux")]
pub fn playback_status(playback: Playback) -> PlaybackStatus {
    match playback {
        Playback::Stopped => PlaybackStatus::Stopped,
        Playback::Playing => PlaybackStatus::Playing,
        Playback::Paused => PlaybackStatus::Paused,
    }
}

/// Map the UI loop mode to the MPRIS enum.
#[cfg(target_os = "linux")]
pub fn loop_status(loop_status: Loop) -> MprisLoop {
    match loop_status {
        Loop::None => MprisLoop::None,
        Loop::Track => MprisLoop::Track,
        Loop::Playlist => MprisLoop::Playlist,
    }
}

/// Write the artwork PNG to the temp dir and return its `file://` URI.
#[cfg(target_os = "linux")]
fn write_art(png: &[u8], serial: u64) -> Option<String> {
    let path = std::env::temp_dir().join(format!(
        "vidcraft-art-{}-{serial}.png",
        std::process::id()
    ));
    std::fs::write(&path, png).ok()?;
    Some(format!("file://{}", path.display()))
}

/// Remove leftover `vidcraft-art-<pid>-<serial>.png` files in `dir` that belong
/// to dead processes. Files owned by the current process or a still-running
/// process are left alone.
#[cfg(target_os = "linux")]
fn cleanup_stale_art_in(dir: &std::path::Path, current_pid: u32) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix("vidcraft-art-") else { continue };
        let Some(rest) = rest.strip_suffix(".png") else { continue };
        let Some((pid_str, _serial)) = rest.rsplit_once('-') else { continue };
        let Ok(pid) = pid_str.parse::<u32>() else { continue };
        if pid == current_pid {
            continue;
        }
        // Linux: a live process has /proc/<pid>. Leave other running instances'
        // artwork alone; remove only files whose owner is no longer running.
        if std::path::Path::new("/proc").join(pid.to_string()).exists() {
            continue;
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

/// Center RGB pixels on a square RGBA canvas (opaque black bars).
#[cfg(target_os = "linux")]
fn letterbox(width: usize, height: usize, rgb: &[u8]) -> (usize, Vec<u8>) {
    let side = width.max(height);
    let mut canvas = vec![0u8; side * side * 4];
    for pixel in canvas.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    let (offset_x, offset_y) = ((side - width) / 2, (side - height) / 2);
    for y in 0..height {
        for x in 0..width {
            let source = (y * width + x) * 3;
            let target = ((offset_y + y) * side + offset_x + x) * 4;
            canvas[target..target + 3].copy_from_slice(&rgb[source..source + 3]);
        }
    }
    (side, canvas)
}

/// Letterbox one keyframe JPEG into a square RGBA PNG: the desktop applet
/// draws the artwork in a square, so a 16:9 frame would be stretched.
#[cfg(target_os = "linux")]
fn square_png(jpeg: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(jpeg));
    let rgb = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (width, height) = (info.width as usize, info.height as usize);
    if width == 0 || height == 0 || rgb.len() != width * height * 3 {
        return None;
    }
    let (side, canvas) = letterbox(width, height, &rgb);
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, side as u32, side as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&canvas).ok()?;
    }
    Some(out)
}

/// Seconds to MPRIS microsecond time, saturating instead of panicking.
#[cfg(target_os = "linux")]
fn time(seconds: f64) -> Time {
    let micros = (seconds * 1_000_000.0).clamp(i64::MIN as f64, i64::MAX as f64) as i64;
    Time::from_micros(micros)
}

#[cfg(target_os = "linux")]
fn micros_to_secs(time: Time) -> f64 {
    time.as_micros() as f64 / 1_000_000.0
}

#[cfg(all(test, target_os = "linux"))]
#[path = "tests/mpris.rs"]
mod tests;

#[cfg(not(target_os = "linux"))]
pub struct Mpris;

#[cfg(not(target_os = "linux"))]
impl Mpris {
    pub fn start() -> Option<Self> {
        None
    }
    pub fn art_needed(&mut self, _state: &NowPlaying) -> bool {
        false
    }
    pub fn publish(&mut self, _state: NowPlaying, _art: Option<Vec<u8>>) {}
    pub fn position(&mut self, _position: f64) {}
    pub fn seeked(&self, _position: f64) {}
    pub fn drain(&mut self) -> Vec<Command> {
        Vec::new()
    }
}
