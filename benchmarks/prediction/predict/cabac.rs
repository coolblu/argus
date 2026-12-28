//! Progressive P slices with one short-term reference (H.264 sections 7.3 and 9.3).
use super::{BitReader, Category, Cell, Mode, Result, Syntax};
use rusty_h264_decoder::cabac_test::{Cabac, parse_cbp_cabac, parse_mb_qp_delta_cabac};

pub(super) struct Slice<'a> {
    bins: Cabac<'a>,
    data: &'a [u8],
    delta: i32,
}

impl<'a> Slice<'a> {
    pub(super) fn new(header: &mut BitReader<'a>, qp: i32, model: u32) -> Result<Self> {
        if model > 2 {
            return Err("invalid CABAC model".into());
        }
        while !header.is_byte_aligned() {
            if !header.read_bit()? {
                return Err("bad CABAC alignment".into());
            }
        }
        let data = header.data();
        let begin = header.bit_pos() / 8;
        if data.len() - begin < 2 || header.read_bits(9)? >= 510 {
            return Err("invalid CABAC offset".into());
        }
        Ok(Self {
            bins: Cabac::new(data, begin, qp, model, false),
            data,
            delta: 0,
        })
    }

    fn signed(&mut self, magnitude: i32) -> i32 {
        if self.bins.decode_bypass() == 0 {
            magnitude
        } else {
            -magnitude
        }
    }

    // The escape prefixes for motion and residuals have different initial orders.
    fn escape(&mut self, mut power: u32) -> Result<i32> {
        let mut value = 0;
        while self.bins.decode_bypass() != 0 {
            if power >= 15 {
                return Err("CABAC escape too long".into());
            }
            value += 1 << power;
            power += 1;
        }
        for bit in (0..power).rev() {
            if self.bins.decode_bypass() != 0 {
                value += 1 << bit;
            }
        }
        Ok(value)
    }

    fn component(&mut self, base: usize, sum: u8) -> Result<i32> {
        let class = usize::from(sum >= 3) + usize::from(sum > 32);
        if self.bins.decode_decision(base + class) == 0 {
            return Ok(0);
        }
        for i in 0..8 {
            if self.bins.decode_decision(base + 3 + i.min(3)) == 0 {
                return Ok(self.signed(i32::try_from(i)? + 1));
            }
        }
        let mag = 9 + self.escape(3)?;
        if mag > 32768 {
            return Err("invalid motion delta".into());
        }
        Ok(self.signed(mag))
    }
}

impl Syntax for Slice<'_> {
    fn uses_dc_flags(&self) -> bool {
        true
    }
    fn mode(&mut self, grid: &[Cell], cols: usize) -> Result<Mode> {
        let pos = grid.len();
        let left = (!pos.is_multiple_of(cols)).then(|| &grid[pos - 1]);
        let top = (pos >= cols).then(|| &grid[pos - cols]);
        let inc = |predicate: fn(&Cell) -> bool| {
            usize::from(left.is_some_and(predicate)) + usize::from(top.is_some_and(predicate))
        };
        if self.bins.decode_decision(11 + inc(|c| !c.skipped)) != 0 {
            return Ok(Mode::Skip);
        }
        if self.bins.decode_decision(14) == 0 {
            if self.bins.decode_decision(15) != 0 || self.bins.decode_decision(16) != 0 {
                return Err("unsupported CABAC inter partition".into());
            }
            let sum = |i: usize| left.map_or(0, |c| c.mvd[i]) + top.map_or(0, |c| c.mvd[i]);
            let delta = (self.component(40, sum(0))?, self.component(47, sum(1))?);
            let cbp = parse_cbp_cabac(&mut self.bins, top.map(|c| c.cbp), left.map(|c| c.cbp));
            return Ok(Mode::Inter {
                delta,
                cbp: cbp.try_into()?,
            });
        }
        if self.bins.decode_decision(17) == 0 || self.bins.decode_terminate() {
            return Err("unsupported CABAC intra partition".into());
        }
        let mut mode = 12 * self.bins.decode_decision(18);
        if self.bins.decode_decision(19) != 0 {
            mode += 4 + 4 * self.bins.decode_decision(19);
        }
        mode += 2 * self.bins.decode_decision(20) + self.bins.decode_decision(20);
        let mut chroma = 0;
        if self.bins.decode_decision(64 + inc(|c| c.chroma != 0)) != 0 {
            chroma = 1;
            while chroma < 3 && self.bins.decode_decision(67) != 0 {
                chroma += 1;
            }
        }
        Ok(Mode::Intra { mode, chroma })
    }

    fn qp_delta(&mut self) -> Result<i32> {
        Ok(parse_mb_qp_delta_cabac(&mut self.bins, &mut self.delta))
    }

    // Tables 9-34 and 9-40. A missing neighbor counts as coded for intra only.
    fn levels<const MAX: usize, const N: usize>(
        &mut self,
        category: Category,
        intra: bool,
        left: Option<u8>,
        top: Option<u8>,
        out: &mut [i32; N],
    ) -> Result<u8> {
        let (flag, map, level) = match category {
            Category::LumaDc => (85, 105, 227),
            Category::LumaAc => (89, 120, 237),
            Category::Luma => (93, 134, 247),
            Category::ChromaDc => (97, 149, 257),
            Category::ChromaAc => (101, 152, 266),
        };
        let coded = |n: Option<u8>| usize::from(n.map_or(intra, |nz| nz != 0));
        if self
            .bins
            .decode_decision(flag + coded(left) + 2 * coded(top))
            == 0
        {
            return Ok(0);
        }
        let mut significant = 0_u16;
        for i in 0..MAX {
            if i + 1 == MAX || self.bins.decode_decision(map + i) != 0 {
                significant |= 1 << i;
                if i + 1 == MAX || self.bins.decode_decision(map + 61 + i) != 0 {
                    break;
                }
            }
        }
        let count = u8::try_from(significant.count_ones())?;
        let (mut ones, mut large) = (0_usize, 0_usize);
        while significant != 0 {
            let index = 15 - significant.leading_zeros() as usize;
            significant ^= 1 << index;
            let first = if large == 0 { 1 + ones.min(3) } else { 0 };
            let mut mag = 1;
            if self.bins.decode_decision(level + first) == 0 {
                ones += 1;
            } else {
                let next = level + 5 + large.min(4);
                large += 1;
                mag = 2;
                while mag < 15 && self.bins.decode_decision(next) != 0 {
                    mag += 1;
                }
                if mag == 15 {
                    mag += self.escape(0)?;
                }
                if mag > 32768 {
                    return Err("invalid CABAC coefficient".into());
                }
            }
            out[index] = self.signed(mag);
        }
        Ok(count)
    }

    fn end(&mut self, last: bool, has_delta: bool) -> Result<()> {
        if !has_delta {
            self.delta = 0;
        }
        if self.bins.decode_terminate() != last {
            return Err("CABAC termination disagrees with picture extent".into());
        }
        // The arithmetic engine can read zero-filled lookahead. Check actual
        // consumption only once the final termination bin has been seen.
        if last {
            let end = self.bins.pcm_start_byte();
            if end > self.data.len() || self.data[end..].iter().any(|&v| v != 0) {
                return Err("CABAC length disagrees with slice".into());
            }
        }
        Ok(())
    }
}
