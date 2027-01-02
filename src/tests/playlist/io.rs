//! Tests for `src/playlist/io`.
use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vidcraft-m3u-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn item(path: &str, title: &str, duration: Option<f64>) -> PlaylistItem {
    PlaylistItem {
        path: path.to_string(),
        title: title.to_string(),
        duration,
        ..PlaylistItem::default()
    }
}

#[test]
fn write_then_read_roundtrips_relative_paths() {
    let dir = temp_dir("roundtrip");
    let media = dir.join("media");
    fs::create_dir_all(&media).unwrap();
    let file = dir.join("list.m3u8");
    let file_path = file.to_string_lossy().into_owned();
    let items = vec![
        item(&media.join("a.mp4").to_string_lossy(), "First", Some(12.5)),
        item("https://example.com/stream", "", None),
    ];
    write(&file_path, &items).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("#EXTM3U\n"));
    assert!(text.contains("#EXTINF:12.500,First\n"));
    assert!(text.contains("media/a.mp4\n") || text.contains("media\\a.mp4\n"));
    assert!(text.contains("https://example.com/stream\n"));
    let read_back = read(&file_path).unwrap();
    assert_eq!(PathBuf::from(&read_back[0].path), media.join("a.mp4"));
    assert_eq!(read_back[0].title, "First");
    assert_eq!(read_back[0].duration, Some(12.5));
    assert_eq!(read_back[1].path, "https://example.com/stream");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_skips_comments_and_resolves_relative_paths() {
    let dir = temp_dir("read");
    let file = dir.join("list.m3u");
    fs::write(
        &file,
        "#EXTM3U\n# a comment\n#EXTINF:3,Title\nsub/clip.mp4\n/media/abs.mp4\n",
    )
    .unwrap();
    let items = read(&file.to_string_lossy()).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(PathBuf::from(&items[0].path), dir.join("sub/clip.mp4"));
    assert_eq!(items[0].title, "Title");
    assert_eq!(items[0].duration, Some(3.0));
    #[cfg(unix)]
    assert_eq!(items[1].path, "/media/abs.mp4");
    #[cfg(windows)]
    assert!(PathBuf::from(&items[1].path).is_absolute());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_ignores_invalid_extinf_values() {
    let dir = temp_dir("extinf");
    let file = dir.join("list.m3u");
    fs::write(&file, "#EXTINF:not-a-number,Bad\nclip.mp4\n").unwrap();
    let items = read(&file.to_string_lossy()).unwrap();
    assert_eq!(items[0].duration, None);
    assert_eq!(items[0].title, "Bad");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn extension_and_content_validation() {
    let dir = temp_dir("validate");
    let file = dir.join("list.txt");
    let file_path = file.to_string_lossy().into_owned();
    assert!(read(&file_path).is_err());
    assert!(write(&file_path, &[]).is_err());
    let m3u = dir.join("list.m3u");
    let m3u_path = m3u.to_string_lossy().into_owned();
    assert!(write(&m3u_path, &[item("", "empty", None)]).is_err());
    assert!(write(&m3u_path, &[item("a.mp4", "multi\nline", None)]).is_err());
    assert!(read(&dir.join("missing.m3u").to_string_lossy()).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn relative_paths_climb_out_of_the_playlist_directory() {
    let base = Path::new("/media/playlists");
    assert_eq!(
        relative_path(base, Path::new("/media/videos/a.mp4")),
        "../videos/a.mp4"
    );
    assert_eq!(
        relative_path(base, Path::new("/media/playlists/b.mp4")),
        "b.mp4"
    );
}
