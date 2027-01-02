use super::{BAD, MAX_FRAMES, TIME};
use crate::fault::{Fault, Result};
use axum::body::Bytes;

pub(crate) const RATE: u32 = 48_000;
pub(crate) const MAX_PACKET_TICKS: u32 = RATE * 120 / 1000;
pub(super) const CONFIG: &[u8] = &[0, 2, 0, 0, 0, 0, 187, 128, 0, 0, 0];

#[derive(Default, PartialEq, Eq)]
pub(crate) struct Sound {
    pub(crate) packets: Vec<Bytes>,
    pub(crate) lengths: Vec<u32>,
}

impl Sound {
    pub(crate) fn bytes(&self) -> usize {
        self.packets.iter().map(Bytes::len).sum()
    }

    pub(crate) fn ticks(&self) -> u32 {
        self.lengths.iter().sum()
    }

    pub(crate) fn append(&mut self, mut next: Self) -> Result<()> {
        if self.packets.len() + next.packets.len() > MAX_FRAMES {
            return Err(Fault("size"));
        }
        self.packets.append(&mut next.packets);
        self.lengths.append(&mut next.lengths);
        Ok(())
    }

    pub(crate) fn push(&mut self, data: Bytes, ticks: u32) -> Result<()> {
        if self.packets.len() >= MAX_FRAMES {
            return Err(Fault("size"));
        }
        if duration(&data)? != ticks {
            return Err(TIME);
        }
        self.packets.push(data);
        self.lengths.push(ticks);
        Ok(())
    }
}

pub(crate) fn silence(sound: &mut Sound, gap: i64) -> Result<i64> {
    let mut filled = 0;
    for (ticks, bytes) in [
        (960, &[0xf8u8, 0xff, 0xfe]),
        (480, &[0xf0, 0xff, 0xfe]),
        (240, &[0xe8, 0xff, 0xfe]),
        (120, &[0xe0, 0xff, 0xfe]),
    ] {
        while gap - filled >= i64::from(ticks) {
            sound.push(Bytes::from_static(bytes), ticks)?;
            filled += i64::from(ticks);
        }
    }
    Ok(filled)
}

fn byte(p: &mut &[u8]) -> Result<u8> {
    let (b, tail) = p.split_first().ok_or(BAD)?;
    *p = tail;
    Ok(*b)
}

fn padding(p: &mut &[u8]) -> Result<()> {
    loop {
        let indicator = byte(p)?;
        let length = usize::from(indicator.min(254));
        *p = p
            .get(..p.len().checked_sub(length).ok_or(BAD)?)
            .ok_or(BAD)?;
        if indicator != 255 {
            return Ok(());
        }
    }
}

pub(crate) fn duration(mut p: &[u8]) -> Result<u32> {
    if p.len() > 8192 {
        return Err(Fault("size"));
    }
    let toc = byte(&mut p)?;
    let frame = match toc >> 3 {
        n @ 0..=11 => [480, 960, 1920, 2880][usize::from(n % 4)],
        n @ 12..=15 => [480, 960][usize::from(n % 2)],
        n => [120, 240, 480, 960][usize::from(n % 4)],
    };
    let (count, variable) = match toc & 3 {
        0 => (1, false),
        1 => (2, false),
        2 => (2, true),
        _ => {
            let header = byte(&mut p)?;
            if header & 64 != 0 {
                padding(&mut p)?;
            }
            (header & 63, header & 128 != 0)
        }
    };
    let ticks = frame * u32::from(count);
    if !(120..=MAX_PACKET_TICKS).contains(&ticks) {
        return Err(TIME);
    }
    if variable {
        let mut used = 0;
        for _ in 1..count {
            let len = usize::from(byte(&mut p)?);
            used += if len < 252 {
                len
            } else {
                len + 4 * usize::from(byte(&mut p)?)
            };
        }
        if p.len().checked_sub(used).is_none_or(|n| n > 1275) {
            return Err(BAD);
        }
    } else if !p.len().is_multiple_of(usize::from(count)) || p.len() / usize::from(count) > 1275 {
        return Err(BAD);
    }
    Ok(ticks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_and_limits() -> Result<()> {
        assert_eq!(duration(&[0xf8, 0xff, 0xfe])?, 960);
        assert_eq!(duration(&[0xf9, 1, 2])?, 1920);
        assert_eq!(duration(&[0xfa, 1, 2, 3, 4])?, 1920);
        assert_eq!(duration(&[0xfb, 0xc3, 1, 0, 1, 2, 3, 0])?, 2880);
        assert_eq!(duration(&[0x19, 1, 2])?, 5760);
        for p in [
            b"".as_slice(),
            &[0xf9, 1],
            &[0xfa, 252],
            &[0xfa, 5, 0],
            &[0xfb, 0],
            &[0xfb, 0x42, 10, 0],
            &[0xfb, 7],
            &[0xfb, 0x82, 12, 0],
            &[0xfb, 3, 0],
        ] {
            assert!(duration(p).is_err());
        }
        assert!(duration(&[0; 1277]).is_err());
        Ok(())
    }
}
