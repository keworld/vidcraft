//! Single-instance guard for one-window mode.
//!
//! When the `multiInstance` setting is off, the first VidCraft process binds a
//! per-user local endpoint. Later launches (double-click, drag onto the
//! launcher) send their file paths to that endpoint and exit, so the running
//! window adds them to its playlist instead of opening a second window.
//!
//! Everything is best effort: if the endpoint cannot be created or reached,
//! the app still starts (playback must never depend on IPC).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

/// What happened when this process tried to become the one instance.
pub enum Acquire {
    /// This process owns the window; forwarded paths arrive on the receiver
    /// (an empty list means "bring the window to front").
    Primary(Receiver<Vec<PathBuf>>),
    /// Another instance was running and received our paths: exit now.
    Forwarded,
    /// No guard (multi-instance mode, or IPC unavailable).
    Unguarded,
}

/// Try to become the single instance, forwarding `paths` when one already
/// runs. `one_instance` is false in multi-window mode.
pub fn acquire(one_instance: bool, paths: &[PathBuf]) -> Acquire {
    if !one_instance {
        return Acquire::Unguarded;
    }
    acquire_at(&socket_path(), paths)
}

fn acquire_at(socket: &Path, paths: &[PathBuf]) -> Acquire {
    if forward(socket, paths) {
        return Acquire::Forwarded;
    }
    // No reachable instance: remove a stale endpoint and become primary.
    let _ = std::fs::remove_file(socket);
    let listener = match bind_listener(socket) {
        Ok(listener) => listener,
        Err(_) => {
            // Another process won the bind race: hand it our paths.
            return if forward(socket, paths) {
                Acquire::Forwarded
            } else {
                Acquire::Unguarded
            };
        }
    };
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut payload = Vec::new();
            if stream.read_to_end(&mut payload).is_err() {
                continue;
            }
            // A closed peer with no payload still means "focus".
            let paths = decode(&payload);
            if tx.send(paths).is_err() {
                break;
            }
        }
    });
    Acquire::Primary(rx)
}

/// Send paths (possibly none) to the running instance. `true` when a live
/// instance accepted them.
fn forward(socket: &Path, paths: &[PathBuf]) -> bool {
    let mut stream = match connect_listener(socket) {
        Ok(stream) => stream,
        Err(_) => return false,
    };
    if stream.write_all(&encode(paths)).is_err() {
        return false;
    }
    // The peer reads to EOF; a failed shutdown still delivered the payload.
    let _ = stream.shutdown(std::net::Shutdown::Write);
    true
}

/// Paths are NUL-separated so any file name round-trips.
fn encode(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        if index > 0 {
            out.push(0);
        }
        out.extend_from_slice(path.to_string_lossy().as_bytes());
    }
    out
}

fn decode(payload: &[u8]) -> Vec<PathBuf> {
    if payload.is_empty() {
        return Vec::new();
    }
    payload
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| PathBuf::from(String::from_utf8_lossy(part).into_owned()))
        .collect()
}

/// Per-user endpoint path for the single-instance handshake.
fn socket_path() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            return PathBuf::from(dir).join("vidcraft.sock");
        }
        use std::hash::{Hash, Hasher};
        let home = std::env::var_os("HOME").unwrap_or_default();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        home.hash(&mut hasher);
        std::env::temp_dir().join(format!("vidcraft-{:016x}.sock", hasher.finish()))
    }
    #[cfg(windows)]
    {
        use std::hash::{Hash, Hasher};
        let user = std::env::var_os("USERNAME")
            .or_else(|| std::env::var_os("USER"))
            .unwrap_or_default();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        user.hash(&mut hasher);
        std::env::temp_dir().join(format!("vidcraft-{:016x}.sock", hasher.finish()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::env::temp_dir().join("vidcraft.sock")
    }
}

#[cfg(unix)]
fn bind_listener(path: &Path) -> std::io::Result<std::os::unix::net::UnixListener> {
    std::os::unix::net::UnixListener::bind(path)
}

#[cfg(unix)]
fn connect_listener(path: &Path) -> std::io::Result<std::os::unix::net::UnixStream> {
    std::os::unix::net::UnixStream::connect(path)
}

// Windows uses loopback TCP on a deterministic per-user port derived from the
// endpoint path, so no port file can go stale or be deleted mid-handshake.
#[cfg(windows)]
fn bind_listener(path: &Path) -> std::io::Result<std::net::TcpListener> {
    std::net::TcpListener::bind(("127.0.0.1", endpoint_port(path)))
}

#[cfg(windows)]
fn connect_listener(path: &Path) -> std::io::Result<std::net::TcpStream> {
    std::net::TcpStream::connect(("127.0.0.1", endpoint_port(path)))
}

#[cfg(windows)]
fn endpoint_port(path: &Path) -> u16 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    20_000 + (hasher.finish() % 30_000) as u16
}

#[cfg(test)]
#[path = "tests/instance.rs"]
mod tests;
