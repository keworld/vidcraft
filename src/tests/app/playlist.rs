//! Tests for `src/app/playlist.rs`.
use super::*;

#[test]
fn the_playlist_width_is_persisted_after_the_drag() {
    let start = Instant::now();
    assert_eq!(settled_width(start, Some(start), 300.0), None);
    assert_eq!(
        settled_width(start + Duration::from_millis(600), Some(start), 300.0),
        Some(300.0)
    );
    assert_eq!(settled_width(start, None, 300.0), None);
}

fn temp_folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vidcraft-openfolder-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_sized_files(dir: &std::path::Path, files: &[(&str, usize)]) {
    for (name, bytes) in files {
        std::fs::write(dir.join(name), vec![b'x'; *bytes]).unwrap();
    }
}

fn run_folder_scan(
    controller: &mut PlaylistController,
    dir: &std::path::Path,
    replace: bool,
    settings: &Settings,
    expected_len: usize,
) -> Vec<usize> {
    controller.start_scan(dir.to_string_lossy().into_owned(), replace, settings);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let play = controller.pump_jobs();
        let done = if replace {
            !play.is_empty()
        } else {
            controller.playlist.len() >= expected_len
        };
        if done {
            return play;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Vec::new()
}

fn titles(controller: &PlaylistController) -> Vec<&str> {
    controller
        .playlist
        .items()
        .iter()
        .map(|item| item.title.as_str())
        .collect()
}

#[test]
fn open_folder_applies_saved_sort_before_starting_playback() {
    // Natural scan order is name order: a10.mp4, b.mp4, c.mp4.
    // Size ascending order differs: b.mp4 (10), c.mp4 (200), a10.mp4 (300).
    let dir = temp_folder("sort-size");
    write_sized_files(&dir, &[("b.mp4", 10), ("c.mp4", 200), ("a10.mp4", 300)]);
    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SORT_MODE, "size");
    settings.set(keys::PLAYLIST_SORT_ASCENDING, true);
    settings.set(keys::PLAYLIST_SHUFFLE, false);
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);
    assert!(!controller.order.shuffle());
    assert_eq!(controller.panel.sort_mode, crate::playlist::SortMode::Size);
    assert!(controller.panel.sort_ascending);

    // Pre-load the folder with a different current item to prove Open Folder
    // starts at the first item of the sorted sequence, not the old current.
    controller
        .playlist
        .append_item(&dir.join("a10.mp4").to_string_lossy(), "", None);

    let play = run_folder_scan(&mut controller, &dir, true, &settings, 3);
    assert_eq!(play, [0]);
    assert_eq!(titles(&controller), ["b.mp4", "c.mp4", "a10.mp4"]);
    assert_eq!(controller.playlist.current_index(), Some(0));
    // Playback advances in that sorted playlist order.
    assert_eq!(
        controller.order.next(0, 3, crate::playlist::order::PlaybackEndReason::Manual),
        Some(1)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_folder_applies_saved_sort_direction() {
    let dir = temp_folder("sort-desc");
    write_sized_files(&dir, &[("b.mp4", 10), ("c.mp4", 200), ("a10.mp4", 300)]);
    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SORT_MODE, "name");
    settings.set(keys::PLAYLIST_SORT_ASCENDING, false);
    settings.set(keys::PLAYLIST_SHUFFLE, false);
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);

    let play = run_folder_scan(&mut controller, &dir, true, &settings, 3);
    assert_eq!(play, [0]);
    assert_eq!(titles(&controller), ["c.mp4", "b.mp4", "a10.mp4"]);
    assert_eq!(controller.playlist.current_index(), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_folder_with_shuffle_on_shuffles_items_and_plays_in_playlist_order() {
    let dir = temp_folder("shuffle");
    let files: Vec<(String, usize)> = (0..8).map(|i| (format!("t{i}.mp4"), 100)).collect();
    let refs: Vec<(&str, usize)> = files.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    write_sized_files(&dir, &refs);

    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SHUFFLE, true);
    settings.set(keys::PLAYLIST_REPEAT_MODE, 2); // Repeat All
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);
    assert!(controller.order.shuffle(), "shuffle must be restored from saved setting");

    let play = run_folder_scan(&mut controller, &dir, true, &settings, 3);
    assert_eq!(play, [0]);
    assert_eq!(controller.playlist.len(), 8);
    assert_eq!(controller.playlist.current_index(), Some(0));
    assert!(controller.order.shuffle(), "shuffle stays enabled after shuffling");

    let mut sorted_all: Vec<String> = (0..8).map(|i| format!("t{i}.mp4")).collect();
    sorted_all.sort();
    let mut actual_all: Vec<String> = titles(&controller).iter().map(|s| s.to_string()).collect();
    actual_all.sort();
    assert_eq!(actual_all, sorted_all, "shuffled playlist keeps all 8 items once");

    // Simulate playback advancing on EOF through Repeat All: must follow the
    // exact playlist row order 0 -> 1 -> ... -> 7 -> 0.
    controller
        .order
        .on_current_changed(0, controller.playlist.len() as i32);
    let mut current = 0i32;
    for step in 1..=8i32 {
        current = controller
            .order
            .next(
                current,
                controller.playlist.len() as i32,
                crate::playlist::order::PlaybackEndReason::EndOfFile,
            )
            .expect("repeat all never stops");
        assert_eq!(current, step % 8, "playback follows playlist row order");
        controller.order.on_current_changed(current, 8);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn non_replacing_folder_scan_keeps_existing_order_and_does_not_autoplay() {
    let dir = temp_folder("append");
    write_sized_files(&dir, &[("z.mp4", 5), ("y.mp4", 50)]);
    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SORT_MODE, "size");
    settings.set(keys::PLAYLIST_SORT_ASCENDING, true);
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);
    controller.playlist.append_item("/existing/m.mp4", "m.mp4", None);

    let play = run_folder_scan(&mut controller, &dir, false, &settings, 3);
    assert!(play.is_empty(), "non-replacing scan must not start playback");
    assert_eq!(titles(&controller), ["m.mp4", "y.mp4", "z.mp4"]);

    // Empty Open Folder result returns nothing to play.
    assert_eq!(controller.replace_playlist_for_playback(Vec::new()), None);
    assert!(controller.playlist.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
