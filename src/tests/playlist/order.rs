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
fn shuffle_toggle_keeps_linear_row_order() {
    // Rows are shuffled in place by the controller: PlaybackOrder itself
    // always steps through adjacent rows regardless of the shuffle flag.
    let mut order = order();
    order.set_shuffle(true);
    assert!(order.shuffle());

    assert_eq!(order.next(0, 3, PlaybackEndReason::Manual), Some(1));
    assert_eq!(order.previous(2, 3, 0.0), Some(1));
    assert_eq!(order.previous(2, 3, 5.0), Some(2));

    // Repeat modes behave identically with shuffle ON or OFF.
    assert_eq!(order.next(0, 3, PlaybackEndReason::EndOfFile), None);
    order.set_repeat_mode(RepeatMode::All);
    assert_eq!(order.next(0, 3, PlaybackEndReason::EndOfFile), Some(1));
    assert_eq!(order.next(2, 3, PlaybackEndReason::EndOfFile), Some(0));
    assert_eq!(order.previous(0, 3, 0.0), Some(2));
    order.set_repeat_mode(RepeatMode::One);
    assert_eq!(order.next(1, 3, PlaybackEndReason::EndOfFile), Some(1));
    order.set_repeat_mode(RepeatMode::Off);
    order.set_stop_after_current(true);
    assert_eq!(order.next(1, 3, PlaybackEndReason::EndOfFile), None);

    // Toggling the flag off/on never changes how `next`/`previous` step.
    order.set_stop_after_current(false);
    order.set_shuffle(false);
    assert!(!order.shuffle());
    assert_eq!(order.next(0, 3, PlaybackEndReason::Manual), Some(1));
    order.set_shuffle(true);
    assert_eq!(order.next(0, 3, PlaybackEndReason::Manual), Some(1));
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
fn previous_restarts_when_position_is_past_three_seconds() {
    let mut order = order();
    assert_eq!(order.previous(1, 3, 5.0), Some(1));
    assert_eq!(order.previous(1, 3, 1.0), Some(0));
    assert_eq!(order.previous(0, 3, 0.0), None);
    order.set_repeat_mode(RepeatMode::All);
    assert_eq!(order.previous(0, 3, 0.0), Some(2));
}

#[test]
fn out_of_range_indices_return_none() {
    let mut order = order();
    assert_eq!(order.next(-1, 3, PlaybackEndReason::Manual), None);
    assert_eq!(order.next(3, 3, PlaybackEndReason::Manual), None);
    assert_eq!(order.previous(0, 0, 0.0), None);
    assert_eq!(order.next(0, 0, PlaybackEndReason::Manual), None);
}

#[test]
fn rng_shuffle_is_deterministic_permutation() {
    let mut a: Vec<i32> = (0..20).collect();
    let mut b = a.clone();
    Rng::new(123).shuffle(&mut a);
    Rng::new(123).shuffle(&mut b);
    assert_eq!(a, b, "same seed produces the same permutation");
    let mut sorted = a;
    sorted.sort_unstable();
    assert_eq!(sorted, (0..20).collect::<Vec<i32>>());
}
