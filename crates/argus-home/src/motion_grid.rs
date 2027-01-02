pub(super) const WIDTH: usize = 48;
const HEIGHT: usize = 27;
const THRESHOLD: u8 = 11;
pub(super) const CELLS: usize = WIDTH * HEIGHT;

#[derive(Default)]
pub(super) struct Grid {
    background: Vec<u8>,
    previous: Vec<u8>,
    active: bool,
    active_ticks: u32,
    age: u32,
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
    let mut found = [0_u8; WIDTH];
    for y in 1..HEIGHT {
        let r = y * WIDTH;
        for (i, peak) in found.iter_mut().enumerate().skip(1) {
            let p = r + i;
            let sum =
                confirmed[p] + confirmed[p - 1] + confirmed[p - WIDTH] + confirmed[p - WIDTH - 1];
            *peak = (*peak).max(sum);
        }
    }
    found.iter().any(|&v| v >= 3)
}

fn local(confirmed: &[u8; CELLS]) -> bool {
    let mut found = [0_u8; WIDTH];
    for y in 2..HEIGHT {
        let r = y * WIDTH;
        for (i, peak) in found.iter_mut().enumerate().skip(2) {
            let p = r + i;
            let row = |j: usize| confirmed[j] + confirmed[j - 1] + confirmed[j - 2];
            let sum = row(p) + row(p - WIDTH) + row(p - WIDTH * 2);
            *peak = (*peak).max(sum);
        }
    }
    found.iter().any(|&v| v >= 6)
}

impl Grid {
    pub(super) fn clear(&mut self) {
        self.background.clear();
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
        let mut peaks = [0_u8; 16];
        for (row, base) in image.as_chunks::<16>().0.iter().zip(b.as_chunks::<16>().0) {
            for i in 0..16 {
                peaks[i] = peaks[i].max(
                    row[i]
                        .saturating_sub(base[i])
                        .max(base[i].saturating_sub(row[i])),
                );
            }
        }
        if peaks.into_iter().max().unwrap_or_default() <= THRESHOLD {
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
        let rate = if startup {
            rapid.saturating_mul(2)
        } else if self.active && self.active_ticks < 360_000 {
            u8::from((self.active_ticks % 18_000) < ticks)
        } else {
            rapid
        };
        let mut confirmed = [0_u8; CELLS];
        let mut sign_match = [0_u8; CELLS];
        let prev = &mut self.previous[..CELLS];
        let mut current = [0_u8; CELLS];
        let mut counts = [0_u8; WIDTH];
        for i in (0..CELLS).step_by(WIDTH) {
            for (j, lane) in counts.iter_mut().enumerate() {
                let k = i + j;
                let v = image[k];
                let base = b[k];
                let e = base.saturating_add(up).saturating_sub(dn);
                let plus = v.saturating_sub(e);
                let minus = e.saturating_sub(v);
                let sign = u8::from(plus > THRESHOLD) + 2 * u8::from(minus > THRESHOLD);
                sign_match[k] = u8::from(plus.max(minus) > 14) & u8::from(sign & prev[k] != 0);
                current[k] = sign;
                *lane += u8::from(sign != 0);
                let amount = if plus.max(minus) > contrast {
                    rate
                } else {
                    step
                };
                b[k] = base
                    .saturating_add(plus.min(amount))
                    .saturating_sub(minus.min(amount));
            }
        }
        let count = counts.iter().map(|&v| usize::from(v)).sum::<usize>();
        let region = (3..=CELLS / 2).contains(&count);
        if region && self.active && strong(&sign_match) {
            prev.copy_from_slice(&current);
            return true;
        }
        let was = self.active;
        self.active = region && strong(&current.map(|v| u8::from(v != 0)));
        let check = self.active && was;
        if check {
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
        check && local(&confirmed)
    }
}
