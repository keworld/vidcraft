//! Tests for `src/playlist/mod`.
use super::*;

fn item(path: &str) -> PlaylistItem {
    PlaylistItem::new(path)
}

#[test]
fn revision_tracks_content_changes() {
    let mut playlist = Playlist::new();
    let start = playlist.revision();
    playlist.append_item("/media/a.mp4", "", None);
    assert!(playlist.revision() > start);
    let after_append = playlist.revision();
    // A sort that changes nothing does not invalidate caches.
    playlist.sort_items(SortMode::Name, true);
    assert_eq!(playlist.revision(), after_append);
    playlist.append_item("/media/b.mp4", "", None);
    playlist.move_rows(0, 1, 2);
    assert!(playlist.revision() > after_append);
}

#[test]
fn ids_are_stable_and_titles_normalized() {
    let mut playlist = Playlist::new();
    let first = playlist.append_item("/media/clip.mkv", "", None).unwrap();
    let second = playlist
        .append_item("/media/other.mp4", "Other", None)
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(playlist.item_at(0).unwrap().title, "clip.mkv");
    assert_eq!(playlist.item_at(1).unwrap().title, "Other");
    assert_eq!(playlist.index_of_id(second), Some(1));
}

#[test]
#[ignore] // manual probe: append cost of the duplicate check
fn probe_append_10k() {
    let mut playlist = Playlist::new();
    let start = std::time::Instant::now();
    for i in 0..10_000 {
        playlist.append_item(&format!("/tmp/v{i}.mp4"), "", None);
    }
    eprintln!(
        "append 10k unique paths: {:?} (len {})",
        start.elapsed(),
        playlist.len()
    );
    let start = std::time::Instant::now();
    for i in 0..10_000 {
        assert!(playlist
            .append_item(&format!("/tmp/v{i}.mp4"), "", None)
            .is_none());
    }
    eprintln!("append 10k duplicates: {:?}", start.elapsed());
}

#[test]
fn one_item_per_file() {
    let mut playlist = Playlist::new();
    assert!(playlist.append_item("/media/a.mp4", "", None).is_some());
    // The same file is never added twice (exact or relative spelling).
    assert!(playlist.append_item("/media/a.mp4", "", None).is_none());
    assert_eq!(playlist.len(), 1);
    // A batch with repeated paths keeps only the first occurrence.
    assert!(playlist.insert_items(
        0,
        vec![
            item("/media/b.mp4"),
            item("/media/b.mp4"),
            item("/media/c.mp4")
        ]
    ));
    assert_eq!(playlist.len(), 3);
    let paths: Vec<&str> = playlist
        .items()
        .iter()
        .map(|item| item.path.as_str())
        .collect();
    assert_eq!(paths, vec!["/media/b.mp4", "/media/c.mp4", "/media/a.mp4"]);
    // Replacing with duplicates dedupes too.
    assert!(playlist.replace_items(vec![item("/x.mp4"), item("/x.mp4")], ""));
    assert_eq!(playlist.len(), 1);
    assert_eq!(playlist.index_of_path("/x.mp4"), Some(0));
}

#[test]
fn path_index_follows_removals_and_replacement() {
    let mut playlist = Playlist::new();
    assert!(playlist.append_item("/m/a.mp4", "", None).is_some());
    assert!(playlist.append_item("/m/b.mp4", "", None).is_some());
    // Removing frees the path for a later add.
    playlist.remove_rows(0, 1);
    assert!(playlist.append_item("/m/a.mp4", "", None).is_some());
    // Replacement rebuilds the index: old paths are gone, new ones block.
    assert!(playlist.replace_items(vec![item("/m/c.mp4")], ""));
    assert_eq!(playlist.index_of_path("/m/c.mp4"), Some(0));
    assert!(playlist.append_item("/m/c.mp4", "", None).is_none());
    assert!(playlist.append_item("/m/a.mp4", "", None).is_some());
}

#[test]
fn relative_and_absolute_spellings_are_the_same_file() {
    let mut playlist = Playlist::new();
    let absolute = absolute_path("media/clip.mp4");
    assert!(playlist.append_item("media/clip.mp4", "", None).is_some());
    assert!(playlist.append_item(&absolute, "", None).is_none());
    assert_eq!(playlist.len(), 1);
    assert_eq!(playlist.index_of_path(&absolute), Some(0));
}

#[test]
fn current_follows_inserts_and_removals() {
    let mut playlist = Playlist::new();
    for index in 0..4 {
        playlist.append_item(&format!("/m/{index}.mp4"), "", None);
    }
    playlist.set_current_index(Some(2));
    let current_id = playlist.current_id;
    playlist.insert_items(0, vec![item("/m/new.mp4")]);
    assert_eq!(playlist.current_index(), Some(3));
    playlist.remove_rows(0, 1);
    assert_eq!(playlist.current_index(), Some(2));
    assert_eq!(playlist.current_id, current_id);
    playlist.remove_rows(2, 1);
    assert_eq!(playlist.current_index(), Some(2));
    playlist.remove_rows(0, playlist.len());
    assert_eq!(playlist.current_index(), None);
    assert_eq!(playlist.current_id, 0);
}

#[test]
fn move_rows_keeps_current_tracked() {
    let mut playlist = Playlist::new();
    for index in 0..5 {
        playlist.append_item(&format!("/m/{index}.mp4"), "", None);
    }
    playlist.set_current_index(Some(1));
    let current_id = playlist.current_id;
    assert!(playlist.move_rows(3, 1, 0));
    assert_eq!(playlist.index_of_id(current_id), Some(2));
    // Dropping onto itself is rejected.
    assert!(!playlist.move_rows(1, 1, 2));
}

#[test]
fn sort_reorders_and_keeps_current_by_id() {
    let mut playlist = Playlist::new();
    playlist.append_item("/m/b.mp4", "b", None);
    playlist.append_item("/m/a.mp4", "a", None);
    playlist.append_item("/m/c.mp4", "c", None);
    playlist.set_current_index(Some(0));
    let current_id = playlist.current_id;
    assert!(playlist.sort_items(SortMode::Name, true));
    let titles: Vec<&str> = playlist
        .items()
        .iter()
        .map(|item| item.title.as_str())
        .collect();
    assert_eq!(titles, ["a", "b", "c"]);
    assert_eq!(playlist.current_id, current_id);
    assert_eq!(playlist.current_index(), Some(1));
}

#[test]
fn shuffle_items_reorders_in_place_and_keeps_current_by_id() {
    let mut playlist = Playlist::new();
    for index in 0..10 {
        playlist.append_item(&format!("/m/t{index}.mp4"), &format!("t{index}"), None);
    }
    playlist.set_current_index(Some(3));
    let current_id = playlist.current_id;
    let before: Vec<String> = playlist.items().iter().map(|i| i.title.clone()).collect();
    let revision = playlist.revision();
    let mut rng = Rng::new(7);
    assert!(playlist.shuffle_items(&mut rng));
    let after: Vec<String> = playlist.items().iter().map(|i| i.title.clone()).collect();
    assert_ne!(after, before);
    assert_ne!(playlist.revision(), revision);
    let mut sorted_after = after.clone();
    sorted_after.sort();
    let mut sorted_before = before;
    sorted_before.sort();
    assert_eq!(sorted_after, sorted_before, "permutation must keep every item once");
    assert_eq!(playlist.current_id, current_id);
    assert_eq!(playlist.current_index(), playlist.index_of_id(current_id));

    // Zero or one item is a no-op.
    let mut single = Playlist::new();
    single.append_item("/m/only.mp4", "only", None);
    let rev = single.revision();
    assert!(single.shuffle_items(&mut rng));
    assert_eq!(single.revision(), rev);
    single.clear();
    assert!(single.shuffle_items(&mut rng));
}

#[test]
fn replace_items_selects_matching_path() {
    let mut playlist = Playlist::new();
    playlist.append_item("/m/old.mp4", "", None);
    let path = "/m/keep.mp4";
    assert!(playlist.replace_items(
        vec![item("/m/first.mp4"), item(path), item("/m/last.mp4")],
        path
    ));
    assert_eq!(playlist.len(), 3);
    assert_eq!(playlist.current_index(), Some(1));
    assert!(!playlist.replace_items(vec![item("")], ""));
}

#[test]
fn duplicate_ids_get_new_ones() {
    let mut playlist = Playlist::new();
    let id = playlist.append_item("/m/a.mp4", "", None).unwrap();
    let dup = PlaylistItem {
        id,
        ..item("/m/b.mp4")
    };
    playlist.insert_items(1, vec![dup]);
    assert_ne!(playlist.item_at(1).unwrap().id, id);
}

impl PlaylistItem {
    fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            ..Self::default()
        }
    }
}
