const WIDTH: usize = 48;
pub(super) const CELLS: usize = WIDTH * 27;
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
    background: Vec<i16>,
    previous: Vec<i8>,
}

impl Detector {
    pub(super) fn group(
        &mut self,
        movie: &crate::media::Movie,
        samples: &[u8],
        start: i64,
        began: std::time::Instant,
        interrupted: bool,
    ) -> (Option<Events>, Option<u64>) {
        if interrupted {
            self.next = None;
        }
        let stage = crate::observe::start("motion");
        let result = self.scan(
            start,
            (movie.format.width, movie.format.height),
            &movie.lengths,
            samples,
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

    fn scan(
        &mut self,
        start: i64,
        dimensions: (u16, u16),
        lengths: &[u32],
        samples: &[u8],
    ) -> Option<Events> {
        if self.next != Some(start) || self.dimensions != dimensions {
            self.background.clear();
            self.dimensions = dimensions;
        }
        self.next = None;
        if samples.len() != lengths.len().checked_mul(CELLS)? || lengths.is_empty() {
            return None;
        }
        let mut events = Vec::new();
        let mut ticks = 0;
        for (&length, grid) in lengths.iter().zip(samples.as_chunks::<CELLS>().0) {
            let end = ticks + u64::from(length);
            if self.changed(grid, length) {
                mark(&mut events, ticks, end);
            }
            if length > 45_000 {
                self.background.clear();
            }
            ticks = end;
        }
        self.next = start.checked_add(i64::try_from(ticks).ok()?);
        Some(events)
    }

    fn changed(&mut self, grid: &[u8], length: u32) -> bool {
        if self.background.is_empty() {
            self.seed(grid);
            return false;
        }
        let mut residuals = [0_i16; CELLS];
        for ((diff, &now), &base) in residuals.iter_mut().zip(grid).zip(&self.background) {
            *diff = i16::from(now) - base;
        }
        let shift = *residuals.select_nth_unstable(CELLS / 2).1;
        let mut stable = [false; CELLS];
        let mut cells = 0;
        let step = i16::try_from((length / 1200).clamp(1, 7)).unwrap_or(7);
        for (i, ((base, prior), &pixel)) in self
            .background
            .iter_mut()
            .zip(&mut self.previous)
            .zip(grid)
            .enumerate()
        {
            let expected = *base + shift;
            let delta = i16::from(pixel) - expected.clamp(0, 255);
            let sign = if delta > 18 {
                1
            } else if delta < -18 {
                -1
            } else {
                0
            };
            if sign != 0 {
                cells += 1;
                stable[i] = sign == *prior;
            }
            *prior = sign;
            *base = (expected + delta.clamp(-step, step)).clamp(-255, 510);
        }
        if cells > CELLS / 2 {
            self.seed(grid);
            return false;
        }
        (WIDTH + 1..CELLS).any(|i| {
            !i.is_multiple_of(WIDTH)
                && [i, i - 1, i - WIDTH, i - WIDTH - 1]
                    .into_iter()
                    .filter(|&k| stable[k])
                    .count()
                    >= 3
        })
    }

    fn seed(&mut self, grid: &[u8]) {
        self.background.clear();
        self.background.extend(grid.iter().copied().map(i16::from));
        self.previous.clear();
        self.previous.resize(CELLS, 0);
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
        assert_eq!(d.group(&movie, &still, 0, now, true), quiet);
        assert_eq!(d.group(&movie, &moved, 4500, now, false), quiet);
        assert_eq!(d.group(&movie, &moved, 9000, now, true), quiet);
        assert_eq!(d.group(&movie, &still, 13500, now, false), quiet);
        assert_eq!(
            d.group(&movie, &moved[..CELLS - 1], 18000, now, false),
            (None, None)
        );
        assert_eq!(d.group(&movie, &still, 22500, now, false), quiet);
        assert_eq!(d.group(&movie, &moved, 27000, now, false), quiet);
        let (events, recent) = d.group(&movie, &moved, 31500, now, false);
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
    fn burst_times_keep_the_quiet_interval_between_different_events() {
        let mut events = Vec::new();
        for (start, end) in [(15, 6000), (12000, 18000), (108_001, 114_000)] {
            mark(&mut events, start, end);
        }
        assert_eq!(events, vec![[15, 18000], [108_001, 114_000]]);
    }
}
