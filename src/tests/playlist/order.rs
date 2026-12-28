//! Tests for `src/playlist/order`.
use super::*;

fn order() -> PlaybackOrder {
    PlaybackOrder::new(42)
}

#[test]
fn sequential_next_respects_repeat() {
    let mut order = order();
    assert_eq!(order.next(0, 3, PlaybackEndReason::Manual), Some(1));
    assert_eq!(order.next(2, 3, PlaybackEndReason::Manual), None);
    order.set_repeat_mode(RepeatMode::All);
    assert_eq!(order.next(2, 3, PlaybackEndReason::Manual), Some(0));
}

#[test]
fn repeat_one_and_stop_after_current() {
    let mut order = order();
    order.set_repeat_mode(RepeatMode::One);
    assert_eq!(order.next(1, 3, PlaybackEndReason::EndOfFile), Some(1));
    // Repeat One only holds on end-of-file; a manual skip moves on.
    assert_eq!(order.next(1, 3, PlaybackEndReason::Manual), Some(2));
    order.set_stop_after_current(true);
    assert_eq!(order.next(2, 3, PlaybackEndReason::EndOfFile), None);
}

#[test]
fn shuffle_visits_every_other_item_once() {
    let mut order = order();
    order.set_shuffle(true);
    order.set_repeat_mode(RepeatMode::All);
    let mut seen = vec![0];
    let mut current = 0;
    for _ in 0..2 {
        current = order
            .next(current, 3, PlaybackEndReason::EndOfFile)
            .unwrap();
        seen.push(current);
    }
    // The first cycle plays the other two items once each.
    let mut first_cycle = seen.clone();
    first_cycle.sort_unstable();
    assert_eq!(first_cycle, [0, 1, 2]);
    // Repeat All starts a new cycle that never repeats the current item.
    let next = order
        .next(current, 3, PlaybackEndReason::EndOfFile)
        .unwrap();
    assert_ne!(next, current);
}

#[test]
fn shuffled_items_play_in_playlist_order_and_respect_repeat() {
    let mut order = order();
    order.set_shuffle(true);
    order.set_items_shuffled(true);
    assert!(order.shuffle(), "shuffle toggle itself stays enabled");

    // Manual skips advance sequentially through rows; Repeat Off stops at EOF.
    assert_eq!(order.next(0, 3, PlaybackEndReason::Manual), Some(1));
    assert_eq!(order.next(2, 3, PlaybackEndReason::Manual), None);
    assert_eq!(order.next(0, 3, PlaybackEndReason::EndOfFile), None);
    assert_eq!(order.previous(2, 3, 0.0), Some(1));
    assert_eq!(order.previous(2, 3, 5.0), Some(2));

    // With Repeat All, EOF advances row by row without popping a random bag.
    order.set_repeat_mode(RepeatMode::All);
    assert_eq!(order.next(0, 3, PlaybackEndReason::EndOfFile), Some(1));
    assert_eq!(order.next(0, 3, PlaybackEndReason::EndOfFile), Some(1));

    // Repeat modes behave exactly like sequential playback.
    order.set_repeat_mode(RepeatMode::All);
    assert_eq!(order.next(2, 3, PlaybackEndReason::EndOfFile), Some(0));
    assert_eq!(order.previous(0, 3, 0.0), Some(2));
    order.set_repeat_mode(RepeatMode::One);
    assert_eq!(order.next(1, 3, PlaybackEndReason::EndOfFile), Some(1));
    order.set_repeat_mode(RepeatMode::Off);
    order.set_stop_after_current(true);
    assert_eq!(order.next(1, 3, PlaybackEndReason::EndOfFile), None);

    // Toggling shuffle off and on returns to the shuffle bag.
    order.set_shuffle(false);
    order.set_shuffle(true);
    order.set_stop_after_current(false);
    order.set_repeat_mode(RepeatMode::All);
    let mut visited = vec![0];
    let mut current = 0;
    for _ in 0..2 {
        current = order.next(current, 3, PlaybackEndReason::EndOfFile).unwrap();
        visited.push(current);
    }
    visited.sort_unstable();
    assert_eq!(visited, [0, 1, 2]);
}

#[test]
fn repeat_off_stops_at_end_of_file_but_manual_skip_advances() {
    let mut order = order();
    assert_eq!(order.next(0, 3, PlaybackEndReason::EndOfFile), None);
    assert_eq!(order.next(0, 3, PlaybackEndReason::Manual), Some(1));
    order.set_repeat_mode(RepeatMode::All);
    assert_eq!(order.next(2, 3, PlaybackEndReason::EndOfFile), Some(0));
}

#[test]
fn shuffle_with_repeat_off_stops_at_end_of_file() {
    let mut order = order();
    order.set_shuffle(true);
    assert_eq!(order.next(0, 2, PlaybackEndReason::EndOfFile), None);
}

#[test]
fn previous_restarts_when_position_is_past_three_seconds() {
    let mut order = order();
    assert_eq!(order.previous(1, 3, 5.0), Some(1));
    assert_eq!(order.previous(1, 3, 1.0), Some(0));
    assert_eq!(order.previous(0, 3, 0.0), None);
    order.set_repeat_mode(RepeatMode::All);
    assert_eq!(order.previous(0, 3, 0.0), Some(2));
}

#[test]
fn shuffle_previous_uses_history() {
    let mut order = order();
    order.set_shuffle(true);
    order.on_current_changed(0, 3);
    order.on_current_changed(2, 3);
    order.on_current_changed(1, 3);
    assert_eq!(order.previous(1, 3, 0.0), Some(2));
    // Navigating back fires a current change, which moves the cursor.
    order.on_current_changed(2, 3);
    assert_eq!(order.previous(2, 3, 0.0), Some(0));
}

#[test]
fn history_revisits_forward_entries() {
    let mut order = order();
    order.set_shuffle(true);
    order.on_current_changed(0, 3);
    order.on_current_changed(2, 3);
    order.on_current_changed(0, 3);
    // Going back to 0 moves the history cursor instead of appending, so
    // there is nothing older behind it any more.
    assert_eq!(order.previous(0, 3, 0.0), None);
}

#[test]
fn size_change_resets_state() {
    let mut order = order();
    order.set_shuffle(true);
    order.on_current_changed(0, 3);
    order.on_current_changed(1, 3);
    order.on_current_changed(2, 4);
    order.on_current_changed(3, 4);
    assert_eq!(order.previous(3, 4, 0.0), Some(2));
}
