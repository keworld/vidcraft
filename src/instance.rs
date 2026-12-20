//! Single-instance guard for one-window mode.
//!
//! When the `multiInstance` setting is off, the first VidCraft process binds a
//! per-user Unix socket. Later launches (double-click, drag onto the launcher)
//! send their file paths to that socket and exit, so the running window adds
//! them to its playlist instead of opening a second window.
//!
//! Everything is best effort: if the socket cannot be created or reached, the
//! app still starts (playback must never depend on IPC).

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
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
    // No reachable instance: remove a stale socket and become primary.
    let _ = std::fs::remove_file(socket);
    let Ok(listener) = UnixListener::bind(socket) else {
        // Another process won the bind race: hand it our paths.
        return if forward(socket, paths) {
            Acquire::Forwarded
        } else {
            Acquire::Unguarded
        };
    };
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut payload = Vec::new();
            let mut stream = stream;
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
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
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

/// Per-user socket: `$XDG_RUNTIME_DIR/vidcraft.sock`, else a temp path keyed
/// by the home directory so users on one machine never collide.
fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("vidcraft.sock");
    }
    use std::hash::{Hash, Hasher};
    let home = std::env::var_os("HOME").unwrap_or_default();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    home.hash(&mut hasher);
    std::env::temp_dir().join(format!("vidcraft-{:016x}.sock", hasher.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_socket(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vidcraft-instance-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir.join("instance.sock")
    }

    #[test]
    fn payload_roundtrips_any_path() {
        let paths = vec![
            PathBuf::from("/tmp/a b.mp4"),
            PathBuf::from("/tmp/kỳ quặc-thư mục/phim.mkv"),
        ];
        assert_eq!(decode(&encode(&paths)), paths);
        assert_eq!(decode(&encode(&[])), Vec::<PathBuf>::new());
    }

    #[test]
    fn second_instance_forwards_and_primary_receives() {
        let socket = temp_socket("forward");
        let paths = vec![PathBuf::from("/tmp/movie.mp4")];
        let Acquire::Primary(receiver) = acquire_at(&socket, &paths[..0]) else {
            panic!("first process must be the primary");
        };
        let second = acquire_at(&socket, &paths);
        assert!(matches!(second, Acquire::Forwarded));
        let received = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("primary receives forwarded paths");
        assert_eq!(received, paths);
        // An empty forward is a focus request.
        assert!(matches!(acquire_at(&socket, &[]), Acquire::Forwarded));
        let received = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("primary receives focus request");
        assert!(received.is_empty());
        let dir = socket.parent().unwrap().to_path_buf();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_socket_is_replaced() {
        let socket = temp_socket("stale");
        std::fs::write(&socket, b"not a socket").expect("write stale file");
        let Acquire::Primary(_receiver) = acquire_at(&socket, &[]) else {
            panic!("stale socket must not block becoming primary");
        };
        let dir = socket.parent().unwrap().to_path_buf();
        let _ = std::fs::remove_dir_all(dir);
    }
}
