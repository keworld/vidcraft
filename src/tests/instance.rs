//! Tests for `src/instance`.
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
