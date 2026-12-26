//! Public coverage semantics on synthetic camera timelines.

use argus_timeline::recording_gaps;
use std::time::Duration;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn no_footage_leaves_the_entire_window_unknown() {
    let window = ms(10)..ms(30);
    assert_eq!(recording_gaps(window.clone(), &[]), [window]);
}

#[test]
fn a_later_clip_cannot_extend_the_gap_past_the_window() {
    let clips = [ms(31)..ms(40)];
    assert_eq!(recording_gaps(ms(10)..ms(30), &clips), [ms(10)..ms(30)]);
}

#[test]
fn a_single_partial_clip_preserves_nanosecond_gaps_on_both_sides() {
    let ns = Duration::from_nanos;
    let clips = [ns(2)..ns(4)];
    assert_eq!(
        recording_gaps(ns(1)..ns(5), &clips),
        [ns(1)..ns(2), ns(4)..ns(5)]
    );
}

#[test]
fn overlapping_nested_and_adjacent_clips_cover_the_window() {
    let clips = [
        ms(12)..ms(20),
        ms(0)..ms(10),
        ms(3)..ms(5),
        ms(8)..ms(12),
        ms(8)..ms(12),
    ];
    assert_eq!(recording_gaps(ms(2)..ms(19), &clips), []);
}

#[test]
fn preserves_small_gaps_and_both_uncovered_edges() {
    let clips = [
        ms(30)..ms(40),
        ms(21)..ms(27),
        ms(0)..ms(10),
        ms(13)..ms(20),
    ];
    assert_eq!(
        recording_gaps(ms(10)..ms(30), &clips),
        [ms(10)..ms(13), ms(20)..ms(21), ms(27)..ms(30)]
    );
}

#[test]
fn empty_and_reversed_ranges_cover_nothing() {
    let clips = [ms(12)..ms(12), ms(19)..ms(11)];
    let window = ms(10)..ms(20);
    assert_eq!(recording_gaps(window.clone(), &clips), [window]);
    for empty in clips {
        assert_eq!(recording_gaps(empty, &[]), []);
    }
}
