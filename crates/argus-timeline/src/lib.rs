//! Recording coverage for a single camera. A gap means the footage is unavailable.
//! It says nothing about activity in the scene.

use std::ops::Range;
use std::time::Duration;

/// Returns the missing parts of `window` in chronological order.
///
/// All times are offsets from the same origin. Ranges include their start and
/// exclude their end, so adjacent clips leave no gap. Empty or reversed ranges
/// contribute no time. Clips can arrive out of order and overlap.
///
/// Pass only intervals backed by playable footage. A detection timestamp alone
/// cannot establish coverage.
///
/// ```
/// use argus_timeline::recording_gaps;
/// use std::time::Duration;
///
/// let s = Duration::from_secs;
/// let clips = [s(7)..s(12), s(0)..s(4)];
/// assert_eq!(recording_gaps(s(2)..s(10), &clips), [s(4)..s(7)]);
/// ```
#[must_use]
pub fn recording_gaps(window: Range<Duration>, clips: &[Range<Duration>]) -> Vec<Range<Duration>> {
    let mut spans: Vec<_> = clips
        .iter()
        .map(|clip| clip.start.max(window.start)..clip.end.min(window.end))
        .filter(|span| !span.is_empty())
        .collect();
    spans.sort_unstable_by_key(|span| span.start);

    let mut gaps = Vec::new();
    let mut cursor = window.start;
    for span in spans {
        if cursor < span.start {
            gaps.push(cursor..span.start);
        }
        cursor = cursor.max(span.end);
    }
    if cursor < window.end {
        gaps.push(cursor..window.end);
    }
    gaps
}
