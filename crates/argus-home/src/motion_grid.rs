pub(super) const WIDTH: usize = 48;
const HEIGHT: usize = 27;
const LANES: usize = 16;
const _: () = assert!(WIDTH == 3 * LANES);
const THRESHOLD: u8 = 11;
pub(super) const CELLS: usize = WIDTH * HEIGHT;

#[derive(Default)]
pub(super) struct Grid {
    trail: Track,
    background: Vec<u8>,
    previous: Vec<u8>,
    active: bool,
    active_ticks: u32,
    age: u32,
}

#[derive(Clone, Copy, Default)]
struct Track {
    x: i16,
    y: i16,
    dx: i16,
    dy: i16,
    polarity: u8,
}
impl Track {
    const EXTENT: usize = 4;
    fn advance(&mut self, mask: &[u8; CELLS], cols: &[u8; WIDTH], count: usize) -> bool {
        let prior = std::mem::take(self);
        if !(4..=Self::EXTENT * Self::EXTENT).contains(&count) {
            return false;
        }
        let Some(x0) = cols.iter().position(|&c| c != 0) else {
            return false;
        };
        let x1 = cols.iter().rposition(|&c| c != 0).unwrap_or(x0);
        if x1 - x0 >= Self::EXTENT {
            return false;
        }
        let stripes = mask.as_chunks::<LANES>().0;
        let Some(first) = stripes.iter().position(|&m| u128::from_ne_bytes(m) != 0) else {
            return false;
        };
        let top = first * LANES / WIDTH;
        let mut last = top;
        let mut polarity = 0;
        let mut seen = 0;
        'outer: for r in top..HEIGHT.min(top + Self::EXTENT) {
            for c in x0..=x1 {
                let sign = mask[r * WIDTH + c];
                if sign != 0 {
                    last = r;
                    polarity |= sign;
                    seen += 1;
                    if seen == count {
                        break 'outer;
                    }
                }
            }
        }
        if seen != count || polarity == 3 || 2 * count < (x1 - x0 + 1) * (last - top + 1) {
            return false;
        }
        let [Ok(x), Ok(y), Ok(w), Ok(h)] =
            [x0 + x1, top + last, x1 - x0 + 1, last - top + 1].map(i16::try_from)
        else {
            return false;
        };
        let dx = x - prior.x;
        let dy = y - prior.y;
        let matching = polarity == prior.polarity && dx.abs() <= 2 * w && dy.abs() <= 2 * h;
        *self = Self {
            x,
            y,
            dx: if matching { dx } else { 0 },
            dy: if matching { dy } else { 0 },
            polarity,
        };
        matching
            && prior.dx * dx + prior.dy * dy > 0
            && (dx - prior.dx).abs() + (dy - prior.dy).abs() <= 2
    }
}

fn level(image: &[u8], background: &[u8]) -> i16 {
    let mut sample = [0_i16; 25];
    let mut small = 0u8;
    for (i, v) in sample.iter_mut().enumerate() {
        let k = i * 53 + 11;
        *v = i16::from(image[k]) - i16::from(background[k]);
        small += u8::from(v.unsigned_abs() <= 4);
    }
    if small >= 13 {
        return 0;
    }
    let shift = *sample.select_nth_unstable(12).1;
    if shift.abs() > 4 { shift } else { 0 }
}

fn strong(confirmed: &[u8; CELLS]) -> bool {
    let mut found = [0_u8; LANES];
    for y in 1..HEIGHT {
        let r = y * WIDTH;
        for col in [1, LANES, 2 * LANES] {
            for (i, peak) in found.iter_mut().enumerate() {
                let p = r + i + col;
                let sum = confirmed[p]
                    + confirmed[p - 1]
                    + confirmed[p - WIDTH]
                    + confirmed[p - WIDTH - 1];
                *peak = (*peak).max(sum);
            }
        }
    }
    found.iter().any(|&v| v >= 3)
}

fn local(confirmed: &[u8; CELLS]) -> bool {
    let mut found = [0_u8; LANES];
    for y in 2..HEIGHT {
        let r = y * WIDTH;
        for col in [2, LANES, 2 * LANES] {
            for (i, peak) in found.iter_mut().enumerate() {
                let p = r + i + col;
                let row = |j: usize| confirmed[j] + confirmed[j - 1] + confirmed[j - 2];
                let sum = row(p) + row(p - WIDTH) + row(p - WIDTH * 2);
                *peak = (*peak).max(sum);
            }
        }
    }
    found.iter().any(|&v| v >= 6)
}

fn quiet(image: &[u8], background: &[u8]) -> bool {
    let mut peaks = [0_u8; LANES];
    for (row, base) in image
        .as_chunks::<LANES>()
        .0
        .iter()
        .zip(background.as_chunks::<LANES>().0)
    {
        for i in 0..LANES {
            peaks[i] = peaks[i].max(
                row[i]
                    .saturating_sub(base[i])
                    .max(base[i].saturating_sub(row[i])),
            );
        }
    }
    peaks.into_iter().max().unwrap_or_default() <= THRESHOLD
}

impl Grid {
    pub(super) fn clear(&mut self) {
        self.background.clear();
        self.trail = Track::default();
        self.active = false;
    }

    pub(super) fn changed(&mut self, image: &[u8], ticks: u32) -> bool {
        assert_eq!(image.len(), CELLS);
        if self.background.is_empty() {
            self.background.extend_from_slice(image);
            self.previous.resize(CELLS, 0);
            self.age = 0;
            self.active = false;
            return false;
        }
        self.age = self.age.saturating_add(ticks);
        self.active_ticks = if self.active {
            self.active_ticks.saturating_add(ticks)
        } else {
            0
        };
        let b = &mut self.background[..CELLS];
        if quiet(image, b) {
            self.trail = Track::default();
            self.active = false;
            return false;
        }
        let shift = level(image, b);
        let up = u8::try_from(shift).unwrap_or_default();
        let dn = u8::try_from(-shift).unwrap_or_default();
        let step = u8::try_from((ticks / 3600).clamp(1, 5)).unwrap_or(5);
        let rapid = u8::try_from((ticks / 1500).clamp(1, 8)).unwrap_or(8);
        let startup = self.age <= 90_000;
        let contrast = if startup { 24 } else { THRESHOLD };
        let rate = if startup && self.trail.polarity == 0 {
            rapid.saturating_mul(2)
        } else if self.active && self.active_ticks < 360_000 {
            u8::from((self.active_ticks % 18_000) < ticks)
        } else {
            rapid
        };
        let mut sign_match = [0_u8; CELLS];
        let prev = &mut self.previous[..CELLS];
        let mut current = [0_u8; CELLS];
        let mut counts = [0_u8; WIDTH];
        let mut update = |compare_direction: bool| {
            for i in (0..CELLS).step_by(WIDTH) {
                for (j, lane) in counts.iter_mut().enumerate() {
                    let k = i + j;
                    let v = image[k];
                    let base = b[k];
                    let e = base.saturating_add(up).saturating_sub(dn);
                    let plus = v.saturating_sub(e);
                    let minus = e.saturating_sub(v);
                    let magnitude = plus.max(minus);
                    let present = u8::from(magnitude > THRESHOLD);
                    let sign = present + u8::from(minus > THRESHOLD);
                    if compare_direction {
                        sign_match[k] = u8::from(magnitude > 14) & u8::from(sign == prev[k]);
                    }
                    current[k] = sign;
                    *lane += present;
                    let amount = if magnitude > contrast { rate } else { step };
                    b[k] = base
                        .saturating_add(plus.min(amount))
                        .saturating_sub(minus.min(amount));
                }
            }
        };
        if self.active {
            update(true);
        } else {
            update(false);
        }
        let count = counts.iter().map(|&v| usize::from(v)).sum::<usize>();
        let follows = self.trail.advance(&current, &counts, count);
        let region = (3..=CELLS / 2).contains(&count);
        if region && self.active && strong(&sign_match) {
            prev.copy_from_slice(&current);
            return true;
        }
        let mut confirmed = [0_u8; CELLS];
        let was = self.active;
        self.active = region && strong(&current.map(|v| u8::from(v != 0)));
        let check = self.active && was;
        if check && !follows {
            for r in (0..CELLS).step_by(WIDTH) {
                for i in 1..WIDTH - 1 {
                    let j = r + i;
                    let shared = prev[j - 1] | prev[j] | prev[j + 1];
                    confirmed[j] = u8::from(current[j] & shared != 0);
                }
                confirmed[r] = u8::from(current[r] & (prev[r] | prev[r + 1]) != 0);
                let last = r + WIDTH - 1;
                confirmed[last] = u8::from(current[last] & (prev[last - 1] | prev[last]) != 0);
            }
        }
        prev.copy_from_slice(&current);
        follows || (check && local(&confirmed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighborhoods_cross_vector_lanes_but_never_wrap_rows() {
        for column in 0..WIDTH - 2 {
            for row in [0, HEIGHT - 3] {
                let mut mask = [0; CELLS];
                let i = row * WIDTH + column;
                mask[i] = 1;
                mask[i + 1] = 1;
                assert!(!strong(&mask));
                mask[i + WIDTH] = 1;
                assert!(strong(&mask));
                mask[i + WIDTH + 1] = 1;
                mask[i + 2 * WIDTH + 2] = 1;
                assert!(!local(&mask));
                mask[i + 2] = 1;
                assert!(local(&mask));
            }
        }
        let mut edge = [0; CELLS];
        edge[CELLS - 1] = 1;
        edge[CELLS - 2] = 1;
        edge[CELLS - WIDTH - 1] = 1;
        assert!(strong(&edge));
        let mut split = [0; CELLS];
        split[WIDTH - 1] = 1;
        split[WIDTH] = 1;
        split[2 * WIDTH - 1] = 1;
        assert!(!strong(&split));
    }

    fn moving(x: usize, y: usize, w: usize, h: usize, level: u8) -> [u8; CELLS] {
        let mut frame = [100; CELLS];
        for row in y..y + h {
            frame[row * WIDTH + x..row * WIDTH + x + w].fill(level);
        }
        frame
    }

    #[test]
    fn a_small_target_can_move_its_whole_width_between_pictures() {
        for (x, y, w, h, dx, dy, level) in [
            (0, 0, 2, 2, 2, 0, 135),
            (41, 23, 1, 4, 1, 0, 63),
            (44, 23, 4, 1, 0, 1, 136),
        ] {
            let mut grid = Grid::default();
            assert!(!grid.changed(&[100; CELLS], 4500));
            for n in 0..=3 {
                let frame = moving(x + n * dx, y + n * dy, w, h, level);
                assert_eq!(
                    grid.changed(&frame, 4500),
                    n >= 2,
                    "shape {w} x {h}, picture {n}"
                );
            }
        }
    }

    #[test]
    fn unrelated_changes_cannot_link_a_small_target_across_a_break() {
        for (next, level) in [(4, 145), (8, 55), (14, 145)] {
            let mut grid = Grid::default();
            for frame in [
                [100; CELLS],
                moving(4, 10, 2, 2, 145),
                moving(6, 10, 2, 2, 145),
                moving(next, 10, 2, 2, level),
            ] {
                assert!(!grid.changed(&frame, 4500));
            }
        }
        for reset in [true, false] {
            let mut grid = Grid::default();
            assert!(!grid.changed(&[100; CELLS], 4500));
            assert!(!grid.changed(&moving(4, 10, 2, 2, 145), 4500));
            assert!(!grid.changed(&moving(6, 10, 2, 2, 145), 4500));
            if reset {
                grid.clear();
            }
            assert!(!grid.changed(&[100; CELLS], 4500));
            assert!(!grid.changed(&moving(8, 10, 2, 2, 145), 4500));
        }
    }

    #[test]
    fn thin_motion_survives_frame_jitter_but_not_a_duplicate_or_a_noisy_picture() {
        let mut grid = Grid::default();
        assert!(!grid.changed(&[100; CELLS], 4500));
        for (x, ticks, visible) in [
            (8, 3000, false),
            (9, 6200, false),
            (9, 4500, false),
            (10, 3800, false),
            (11, 5700, true),
        ] {
            assert_eq!(grid.changed(&moving(x, 12, 1, 4, 162), ticks), visible);
        }
        let mut noise = [100; CELLS];
        for k in (0..CELLS).step_by(7) {
            noise[k] = 155;
        }
        assert!(!grid.changed(&noise, 4500));
        assert!(!grid.changed(&moving(12, 12, 1, 4, 162), 4500));
        let mut pair = moving(13, 12, 1, 4, 162);
        for y in 12..16 {
            pair[y * WIDTH + 24] = 162;
        }
        assert!(!grid.changed(&pair, 4500));
        assert!(!grid.changed(&moving(14, 12, 1, 4, 162), 4500));
    }
}
