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
    let dir = std::env::temp_dir().join(format!(
        "vidcraft-openfolder-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_sized_files(dir: &std::path::Path, files: &[(&str, usize)]) {
    for (name, bytes) in files {
        std::fs::write(dir.join(name), vec![b'x'; *bytes]).unwrap();
    }
}

/// Poll background jobs until every folder scan started so far has landed,
/// returning the playlist indices that should start playback.
fn drain_scans(controller: &mut PlaylistController) -> Vec<usize> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut play = Vec::new();
    while Instant::now() < deadline {
        play.extend(controller.pump_jobs());
        if !controller.has_pending_scans() {
            return play;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("folder scan did not finish within 5s");
}

fn titles(controller: &PlaylistController) -> Vec<String> {
    controller
        .playlist
        .items()
        .iter()
        .map(|item| item.title.clone())
        .collect()
}

fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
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

    // Pre-load with an item of this folder (so dedup alone would keep it at
    // row 0 and not reorder) to prove Open Folder replaces and re-orders.
    controller
        .playlist
        .append_item(&dir.join("a10.mp4").to_string_lossy(), "", None);

    // Enter through the common `open_paths` entry (same as CLI/drop/forward).
    let immediate = controller.open_paths(vec![dir.clone()], true, &settings);
    assert!(immediate.is_none(), "folder scan is asynchronous");
    assert!(controller.has_pending_scans());
    let play = drain_scans(&mut controller);
    assert_eq!(play, [0]);
    assert_eq!(titles(&controller), strs(&["b.mp4", "c.mp4", "a10.mp4"]));
    assert_eq!(controller.playlist.current_index(), Some(0));
    assert_eq!(
        controller
            .order
            .next(0, 3, crate::playlist::order::PlaybackEndReason::Manual),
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

    controller.start_open_paths(vec![dir.clone()], &settings);
    let play = drain_scans(&mut controller);
    assert_eq!(play, [0]);
    assert_eq!(titles(&controller), strs(&["c.mp4", "b.mp4", "a10.mp4"]));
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
    assert!(controller.order.shuffle());

    controller.start_open_paths(vec![dir.clone()], &settings);
    let play = drain_scans(&mut controller);
    assert_eq!(play, [0]);
    assert_eq!(controller.playlist.len(), 8);
    assert_eq!(controller.playlist.current_index(), Some(0));
    assert!(controller.order.shuffle());

    let mut sorted_all: Vec<String> = (0..8).map(|i| format!("t{i}.mp4")).collect();
    sorted_all.sort();
    let mut actual_all = titles(&controller);
    actual_all.sort();
    assert_eq!(actual_all, sorted_all, "keeps all 8 items once");

    // Playback advances row by row 0 -> 1 -> ... -> 7 -> 0 on Repeat All.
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
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_folders_from_drop_cli_or_forward_replaces_and_batches_without_race() {
    // Two folders (where one contains a loose file name overlapping the other)
    // plus a loose file: one batch, replace playlist, play sorted from 0.
    let dir1 = temp_folder("batch-a");
    let dir2 = temp_folder("batch-b");
    write_sized_files(&dir1, &[("z.mp4", 30), ("a.mp4", 10)]);
    write_sized_files(&dir2, &[("m.mp4", 20)]);
    let loose = dir1.join("loose.mkv");
    std::fs::write(&loose, b"0123456789abcdef").unwrap();

    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SORT_MODE, "size");
    settings.set(keys::PLAYLIST_SORT_ASCENDING, true);
    settings.set(keys::PLAYLIST_SHUFFLE, false);
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);
    controller
        .playlist
        .append_item("/old/playing.mp4", "old.mp4", None);

    // Simulate `open_paths` used by CLI / drag-drop (multiInstance) / Open Recent.
    let immediate = controller.open_paths(
        vec![dir1.clone(), loose.clone(), dir2.clone()],
        true,
        &settings,
    );
    assert!(immediate.is_none());
    assert!(controller.has_pending_scans());
    let play = drain_scans(&mut controller);
    assert_eq!(play, [0]);
    assert!(!controller.has_pending_scans());
    assert_eq!(
        titles(&controller),
        strs(&["a.mp4", "loose.mkv", "m.mp4", "z.mp4"]),
        "old playlist is replaced; all folder items and loose file are present sorted by size"
    );
    let _ = std::fs::remove_dir_all(&dir1);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn manual_sort_turns_shuffle_off_and_keeps_rows_playing_in_sorted_order() {
    // Regression for contradiction #1: after Open Folder with Shuffle ON,
    // choosing Sort must produce a sorted list that actually plays in order
    // and turns Shuffle OFF (never UI ON while playing linearly).
    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SHUFFLE, true);
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);
    for title in ["b", "c", "a", "d"] {
        controller
            .playlist
            .append_item(&format!("/m/{title}.mp4"), title, None);
    }
    controller.playlist.set_current_index(Some(0));
    let current_id = controller.playlist.current_item().unwrap().id;

    controller.set_shuffle(true);
    assert!(controller.order.shuffle());
    let mut after_shuffle_on = titles(&controller);
    after_shuffle_on.sort();
    assert_eq!(
        after_shuffle_on,
        strs(&["a", "b", "c", "d"]),
        "shuffling rows is a permutation of the same items"
    );

    controller.panel.sort_mode = crate::playlist::SortMode::Name;
    controller.panel.sort_ascending = true;
    controller.apply_sort();
    assert!(!controller.order.shuffle(), "manual sort must turn shuffle off");
    assert_eq!(titles(&controller), strs(&["a", "b", "c", "d"]));
    assert_eq!(
        controller.playlist.current_item().unwrap().id,
        current_id,
        "current item is tracked by id across sort and shuffle"
    );
    assert_eq!(
        controller
            .order
            .next(0, 4, crate::playlist::order::PlaybackEndReason::Manual),
        Some(1)
    );

    // Turning shuffle ON from any toggle point shuffles the rows themselves;
    // calling set_shuffle(true) again is idempotent (no surprise reshuffle).
    controller.set_shuffle(true);
    assert!(controller.order.shuffle());
    let shuffled_once = titles(&controller);
    controller.set_shuffle(true);
    assert_eq!(
        titles(&controller),
        shuffled_once,
        "re-affirming an already-on shuffle must not reshuffle rows"
    );

    // Toggling OFF keeps current rows and turns flag off; toggling ON again
    // shuffles rows so rows and playback stay in sync.
    controller.set_shuffle(false);
    assert!(!controller.order.shuffle());
    assert_eq!(titles(&controller), shuffled_once);
}

#[test]
fn adding_files_while_shuffle_is_on_shuffles_new_tail_and_resolves_targets() {
    let dir = temp_folder("add-shuffle");
    let new_files: Vec<PathBuf> = (0..8)
        .map(|i| {
            let p = dir.join(format!("n{i}.mp4"));
            std::fs::write(&p, b"x").unwrap();
            p
        })
        .collect();

    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SHUFFLE, true);
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);
    controller
        .playlist
        .append_item("/existing/keep.mp4", "keep.mp4", None);

    let last = controller.open_paths_play_newest(new_files.clone(), &settings);
    let all = titles(&controller);
    assert_eq!(all.len(), 9);
    // Existing row 0 was not churned by the append; the 8 new items are shuffled.
    assert_eq!(all[0], "keep.mp4");
    let mut new_titles: Vec<String> = all[1..].to_vec();
    new_titles.sort();
    let mut expected_new: Vec<String> = (0..8).map(|i| format!("n{i}.mp4")).collect();
    expected_new.sort();
    assert_eq!(new_titles, expected_new);

    // Returned target is the exact last-added file (n7.mp4) at its new shuffled row.
    let last_index = last.expect("play newest returns an index");
    assert_eq!(
        controller.playlist.item_at(last_index).unwrap().path,
        new_files[7].to_string_lossy()
    );

    // Adding files with shuffle OFF keeps append order without sorting old rows.
    controller.set_shuffle(false);
    let extra = dir.join("zz_extra.mp4");
    std::fs::write(&extra, b"x").unwrap();
    assert_eq!(controller.open_paths(vec![extra], false, &settings), None);
    assert_eq!(controller.playlist.items().last().unwrap().title, "zz_extra.mp4");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn load_playlist_keeps_m3u_order_when_shuffle_off_and_shuffles_when_on() {
    let dir = temp_folder("load-m3u");
    let m3u = dir.join("list.m3u");
    let a = dir.join("a.mp4").to_string_lossy().into_owned();
    let b = dir.join("b.mp4").to_string_lossy().into_owned();
    let c = dir.join("c.mp4").to_string_lossy().into_owned();
    std::fs::write(&m3u, format!("#EXTM3U\n{c}\n{a}\n{b}\n")).unwrap();

    let mut settings = Settings::with_defaults();
    settings.set(keys::PLAYLIST_SHUFFLE, false);
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);

    controller.jobs.spawn(JobRequest::LoadPlaylist {
        path: m3u.to_string_lossy().into_owned(),
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && controller.playlist.is_empty() {
        let _ = controller.pump_jobs();
        if controller.playlist.is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let _ = controller.pump_jobs();
    assert_eq!(
        titles(&controller),
        strs(&["c.mp4", "a.mp4", "b.mp4"]),
        "shuffle OFF keeps exact .m3u order"
    );
    assert!(controller.order.next(
        0,
        3,
        crate::playlist::order::PlaybackEndReason::Manual
    ) == Some(1));

    // Now enable Shuffle (as a user toggle would): rows shuffle and Load with
    // Shuffle ON also shuffles, never leaking an unshuffled linear mode.
    controller.set_shuffle(true);
    assert!(controller.order.shuffle());
    let rev_before = controller.playlist.revision();
    controller.jobs.spawn(JobRequest::LoadPlaylist {
        path: m3u.to_string_lossy().into_owned(),
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && controller.playlist.revision() == rev_before {
        let _ = controller.pump_jobs();
        if controller.playlist.revision() == rev_before {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_ne!(controller.playlist.revision(), rev_before, "second load landed");
    assert!(controller.order.shuffle());
    assert_eq!(controller.playlist.len(), 3);
    let mut loaded_sorted = titles(&controller);
    loaded_sorted.sort();
    assert_eq!(loaded_sorted, strs(&["a.mp4", "b.mp4", "c.mp4"]));
    assert_eq!(
        controller
            .order
            .next(0, 3, crate::playlist::order::PlaybackEndReason::Manual),
        Some(1),
        "playback follows rows in shuffle mode too"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_open_folder_clears_playlist_and_returns_nothing_to_play() {
    let settings = Settings::with_defaults();
    let ui_state = UiState::load(&settings);
    let mut controller = PlaylistController::new(&settings, &ui_state);
    controller.playlist.append_item("/m/a.mp4", "a.mp4", None);
    let play = controller.replace_playlist_for_playback(Vec::new());
    assert!(controller.playlist.is_empty());
    assert_eq!(play, None);
}
