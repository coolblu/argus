pub(super) use crate::motion_grid::CELLS;
use crate::motion_grid::Grid;
#[cfg(test)]
use crate::motion_grid::WIDTH;
pub(super) type Events = Vec<[u64; 2]>;

pub(super) fn mark(events: &mut Events, start: u64, end: u64) {
    if let Some(last) = events.last_mut()
        && start <= last[1] + 90_000
    {
        last[1] = end;
    } else {
        events.push([start, end]);
    }
}

#[derive(Default)]
pub(super) struct Detector {
    next: Option<i64>,
    dimensions: (u16, u16),
    grid: Grid,
}

impl Detector {
    pub(super) fn group(
        &mut self,
        movie: &crate::media::Movie,
        samples: &[u8],
        start: i64,
        began: std::time::Instant,
        interrupted: bool,
        holds: &[[u64; 2]],
    ) -> (Option<Events>, Option<u64>) {
        if interrupted {
            self.next = None;
        }
        let stage = crate::observe::start("motion");
        let result = self.scan_held(
            start,
            (movie.format.width, movie.format.height),
            &movie.lengths,
            samples,
            holds,
        );
        stage.end(
            result.is_none().then_some("no_samples"),
            samples.len() as u64,
        );
        let last = result
            .as_deref()
            .and_then(|events| events.last())
            .map(|[_, end]| {
                crate::library::now().saturating_sub(
                    crate::observe::millis(began.elapsed()).saturating_sub(end / 90),
                )
            });
        (result, last)
    }

    #[cfg(test)]
    fn scan(
        &mut self,
        start: i64,
        dimensions: (u16, u16),
        lengths: &[u32],
        samples: &[u8],
    ) -> Option<Events> {
        self.scan_held(start, dimensions, lengths, samples, &[])
    }

    fn scan_held(
        &mut self,
        start: i64,
        dimensions: (u16, u16),
        lengths: &[u32],
        samples: &[u8],
        holds: &[[u64; 2]],
    ) -> Option<Events> {
        if self.next != Some(start) || self.dimensions != dimensions {
            self.grid.clear();
            self.dimensions = dimensions;
        }
        self.next = None;
        if samples.len() != lengths.len().checked_mul(CELLS)? || lengths.is_empty() {
            return None;
        }
        let mut events = Vec::new();
        let mut ticks = 0;
        let mut gaps = holds.iter().peekable();
        for (&length, grid) in lengths.iter().zip(samples.as_chunks::<CELLS>().0) {
            let end = ticks + u64::from(length);
            let through = if let Some(&&[from, until]) = gaps.peek()
                && until == end
                && from >= ticks
                && from < end
            {
                gaps.next();
                from
            } else {
                end
            };
            if self.changed(grid, u32::try_from(through - ticks).ok()?) {
                mark(&mut events, ticks, through);
            }
            if through < end || length > 45_000 {
                self.grid.clear();
            }
            ticks = end;
        }
        self.next = start.checked_add(i64::try_from(ticks).ok()?);
        Some(events)
    }

    fn changed(&mut self, image: &[u8], length: u32) -> bool {
        self.grid.changed(image, length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(level: u8, patch: Option<usize>) -> Vec<u8> {
        let mut v = vec![level; CELLS];
        if let Some(left) = patch {
            for y in 5..10 {
                v[y * WIDTH + left..y * WIDTH + left + 4].fill(220);
            }
        }
        v
    }

    #[test]
    fn a_moving_patch_crosses_groups_on_the_actual_presentation_clock() {
        let mut d = Detector::default();
        let a = [image(48, None), image(52, Some(14))].concat();
        let b = [image(54, Some(15)), image(58, Some(16)), image(54, None)].concat();
        assert_eq!(d.scan(50, (1920, 1080), &[2000, 7000], &a), Some(vec![]));
        assert_eq!(
            d.scan(9050, (1920, 1080), &[4800, 7350, 5100], &b),
            Some(vec![[0, 12150]])
        );
        assert_eq!(
            Detector::default().scan(9050, (1920, 1080), &[4800, 7350, 5100], &b),
            Some(vec![])
        );
    }

    #[test]
    fn a_jump_or_format_change_cannot_create_a_motion_event() {
        let mut d = Detector::default();
        let patch = image(35, Some(6));
        let still = image(35, None);
        for (start, dims, g) in [
            (0, (320, 180), &still),
            (3000, (320, 180), &patch),
            (9000, (320, 180), &patch),
            (12000, (320, 180), &still),
            (15000, (640, 360), &still),
        ] {
            assert_eq!(d.scan(start, dims, &[3000], g), Some(vec![]));
        }
        assert_eq!(d.scan(18000, (640, 360), &[3000], &patch), Some(vec![]));
        assert_eq!(d.scan(21000, (640, 360), &[3000], &[]), None);
        assert_eq!(d.scan(24000, (640, 360), &[3000], &patch), Some(vec![]));
    }

    #[test]
    fn an_interruption_with_matching_timestamps_still_discards_unconfirmed_movement()
    -> crate::fault::Result<()> {
        use crate::media::{Format, Frame, Movie};
        let format = Format::h264(
            &[
                0x67, 0x42, 0xc0, 0x0a, 0xa6, 0x9e, 0x84, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0x52, 0x10,
            ],
            &[0x68, 0xce, 0x3c, 0x80],
        )?;
        let movie = Movie::new(
            format,
            vec![Frame {
                key: true,
                time: 0,
                data: axum::body::Bytes::from_static(b"frame"),
            }],
            90_000,
            vec![4500],
        )?;
        let mut d = Detector::default();
        let now = std::time::Instant::now();
        let still = image(48, None);
        let moved = image(48, Some(22));
        let quiet = (Some(Vec::new()), None);
        assert_eq!(d.group(&movie, &still, 0, now, true, &[]), quiet);
        assert_eq!(d.group(&movie, &moved, 4500, now, false, &[]), quiet);
        assert_eq!(d.group(&movie, &moved, 9000, now, true, &[]), quiet);
        assert_eq!(d.group(&movie, &still, 13500, now, false, &[]), quiet);
        assert_eq!(
            d.group(&movie, &moved[..CELLS - 1], 18000, now, false, &[]),
            (None, None)
        );
        assert_eq!(d.group(&movie, &still, 22500, now, false, &[]), quiet);
        assert_eq!(d.group(&movie, &moved, 27000, now, false, &[]), quiet);
        let (events, recent) = d.group(&movie, &moved, 31500, now, false, &[]);
        assert_eq!(events, Some(vec![[0, 4500]]));
        assert!(recent.is_some());
        Ok(())
    }

    #[test]
    fn grain_exposure_one_frame_flashes_and_isolated_pixels_are_quiet() {
        let mut d = Detector::default();
        for i in 0..60 {
            let mut frame = image(if i < 20 { 60 } else { 112 }, (i == 32).then_some(12));
            for (j, v) in frame.iter_mut().enumerate() {
                *v += u8::try_from((j * 11 + i * 17) % 9).unwrap_or_default();
            }
            frame[700] = if i % 6 < 3 { 240 } else { 10 };
            assert_eq!(
                d.scan(
                    i64::try_from(i * 6000).unwrap_or_default(),
                    (320, 180),
                    &[6000],
                    &frame
                ),
                Some(vec![])
            );
        }
    }

    #[test]
    fn changing_exposure_does_not_leave_moving_outlines_at_clipped_highlights_or_shadows() {
        let mut still = image(90, None);
        for y in 3..9 {
            still[y * WIDTH + 5..y * WIDTH + 11].fill(255);
            still[y * WIDTH + 25..y * WIDTH + 30].fill(0);
        }
        let mut d = Detector::default();
        for offset in [0_i16, 23, 23, 0, 0, -37, -37, 0, 0] {
            let grid = still
                .iter()
                .map(|v| u8::try_from((i16::from(*v) + offset).clamp(0, 255)).unwrap_or_default())
                .collect::<Vec<_>>();
            assert!(!d.changed(&grid, 4500));
        }
        still[WIDTH * 3 + 5..WIDTH * 3 + 11].fill(140);
        still[WIDTH * 4 + 5..WIDTH * 4 + 11].fill(140);
        assert!(!d.changed(&still, 4500));
        assert!(d.changed(&still, 4500));
    }

    #[test]
    fn a_small_low_contrast_target_moving_one_cell_per_frame_is_visible() {
        let mut d = Detector::default();
        let base = image(74, None);
        assert_eq!(d.scan(0, (1280, 720), &[4500], &base), Some(Vec::new()));
        for col in 0..=WIDTH - 2 {
            let mut v = base.clone();
            for y in 11..14 {
                v[y * WIDTH + col..y * WIDTH + col + 2].fill(90);
            }
            let at = i64::try_from(col + 1).unwrap_or_default() * 4500;
            let expected = if col == 0 {
                Vec::new()
            } else {
                vec![[0, 4500]]
            };
            assert_eq!(d.scan(at, (1280, 720), &[4500], &v), Some(expected));
        }
    }

    #[test]
    fn a_small_bright_patch_is_confirmed_after_two_frames() {
        let mut d = Detector::default();
        let base = image(74, None);
        let mut point = base.clone();
        for i in [400, 401, 448] {
            point[i] = 180;
        }
        assert_eq!(d.scan(0, (1280, 720), &[4500], &base), Some(Vec::new()));
        assert_eq!(d.scan(4500, (1280, 720), &[4500], &point), Some(Vec::new()));
        assert_eq!(
            d.scan(9000, (1280, 720), &[4500], &point),
            Some(vec![[0, 4500]])
        );
    }

    #[test]
    fn weak_noise_clusters_and_separate_flashes_do_not_confirm_motion() {
        let mut d = Detector::default();
        let base = image(74, None);
        let two = image(74, Some(4));
        for (i, mut next) in [
            base.clone(),
            two.clone(),
            base.clone(),
            two,
            base.clone(),
            base,
        ]
        .into_iter()
        .enumerate()
        {
            for p in [400, 401, 448, 449] {
                next[p] = 87;
            }
            if i == 0 {
                next.fill(74);
            }
            assert_eq!(
                d.scan(
                    i64::try_from(i).unwrap_or_default() * 4500,
                    (640, 360),
                    &[4500],
                    &next
                ),
                Some(Vec::new())
            );
        }
    }

    #[test]
    fn a_held_picture_cannot_generate_a_long_motion_alert() {
        let mut d = Detector::default();
        let images = [
            image(45, None),
            image(45, Some(7)),
            image(45, Some(8)),
            image(45, Some(8)),
        ]
        .concat();
        let marks = d.scan_held(
            0,
            (320, 180),
            &[4500, 4500, 108_000, 4500],
            &images,
            &[[13_500, 117_000]],
        );
        assert_eq!(marks, Some(vec![[9000, 13500]]));
    }

    #[test]
    fn burst_times_keep_the_quiet_interval_between_different_events() {
        let mut events = Vec::new();
        for (start, end) in [(15, 6000), (12000, 18000), (108_001, 114_000)] {
            mark(&mut events, start, end);
        }
        assert_eq!(events, vec![[15, 18000], [108_001, 114_000]]);
    }
}
