//! Tests for `src/library/recent_files`.
use super::*;

#[test]
fn add_dedupes_and_caps() {
    let mut recent = RecentFiles::default();
    for index in 0..12 {
        recent.add(&format!("/media/file{index}.mp4"));
    }
    assert_eq!(recent.paths().len(), CAP);
    assert!(recent.paths()[0].ends_with("file11.mp4"));
    assert!(recent.add("/media/file11.mp4"));
    assert_eq!(recent.paths().len(), CAP);
    assert_eq!(
        recent
            .paths()
            .iter()
            .filter(|p| p.ends_with("file11.mp4"))
            .count(),
        1
    );
    assert!(!recent.add(""));
}

#[test]
fn urls_stay_urls_and_expiring_ones_are_dropped() {
    let mut recent = RecentFiles::default();
    assert!(recent.add("https://www.youtube.com/watch?v=abc"));
    assert_eq!(recent.paths()[0], "https://www.youtube.com/watch?v=abc");
    assert!(!recent.add("https://rr1---sn.googlevideo.com/videoplayback?expire=1"));
    assert_eq!(recent.paths().len(), 1);
}

#[test]
fn corrupted_urls_are_recovered_on_load() {
    let stored = "/home/user/https:/youtube.com/watch?v=1\nhttps://ok.example/video\n";
    let recent = RecentFiles::from_setting(stored);
    assert_eq!(recent.paths()[0], "https://youtube.com/watch?v=1");
    assert_eq!(recent.paths()[1], "https://ok.example/video");
}

#[test]
fn expiring_urls_are_dropped_on_load() {
    let stored = "https://rr1---sn.googlevideo.com/videoplayback\n/media/kept.mp4\n";
    let recent = RecentFiles::from_setting(stored);
    assert_eq!(recent.paths(), ["/media/kept.mp4"]);
}

#[test]
fn roundtrip_and_clear() {
    let mut recent = RecentFiles::default();
    recent.add("/media/a.mp4");
    recent.add("/media/b.mp4");
    let stored = recent.to_setting();
    assert_eq!(RecentFiles::from_setting(&stored), recent);
    assert!(recent.clear());
    assert!(!recent.clear());
    assert!(RecentFiles::from_setting(&stored).paths().len() == 2);
}

#[test]
fn display_names() {
    assert_eq!(RecentFiles::display_name("/media/clip.mkv"), "clip.mkv");
    assert_eq!(
        RecentFiles::display_name("https://host.example/watch?v=1"),
        "watch?v=1"
    );
}

#[test]
fn url_detection() {
    assert!(is_url_path("https://example.com/a"));
    assert!(is_url_path("http://example.com/a"));
    assert!(!is_url_path("file:///tmp/a.mp4"));
    assert!(!is_url_path("/tmp/a.mp4"));
    assert!(!is_url_path("relative/a.mp4"));
}
