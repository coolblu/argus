//! Recording coverage for a single camera. A gap means the footage is unavailable.
//! It says nothing about activity in the scene.

use std::ops::Range;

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
pub fn recording_gaps<T: Copy + Ord>(window: Range<T>, clips: &[Range<T>]) -> Vec<Range<T>> {
    let mut runs: Vec<Range<T>> = Vec::new();
    let spans = if clips.is_sorted_by_key(|clip| clip.start) {
        clips
    } else {
        // A late repair can follow hours of consecutive footage. Sort the
        // connected runs instead of copying every fragment into scratch.
        for clip in clips {
            if clip.is_empty() || clip.end <= window.start || clip.start >= window.end {
                continue;
            }
            if let Some(last) = runs.last_mut()
                && clip.start <= last.end
                && clip.end >= last.start
            {
                last.start = last.start.min(clip.start);
                last.end = last.end.max(clip.end);
            } else {
                runs.push(clip.clone());
            }
        }
        runs.sort_unstable_by_key(|run| run.start);
        &runs
    };

    let mut gaps = Vec::new();
    let mut cursor = window.start;
    for span in spans {
        if span.start >= window.end || cursor >= window.end {
            break;
        }
        if span.is_empty() {
            continue;
        }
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
