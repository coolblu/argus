//! One fixed-cadence track run in the recorder's fragmented MP4 layout.
use super::super::{MAX_BYTES, invalid};
use ffmpeg_next::{Packet, Rational};
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::ops::Range;
use std::os::unix::fs::FileExt;

pub(super) struct Run<'a> {
    pub(super) track: u32,
    pub(super) init: usize,
    start: u64,
    duration: u32,
    pts: u64,
    table: BufReader<&'a File>,
    flags: u32,
    default_size: u32,
    offset: u64,
    end: u64,
    unsent: u32,
    packet: Packet,
}

impl<'a> Run<'a> {
    pub(super) fn read(file: &'a File) -> io::Result<Self> {
        let end = file.metadata()?.len();
        let mut left = u32::try_from(end)
            .ok()
            .filter(|&n| u64::from(n) <= MAX_BYTES)
            .ok_or_else(|| invalid("fragment too large"))?;
        let mut input = BufReader::with_capacity(2048, file);
        let brand = take(&mut input, &mut left, *b"ftyp")?;
        input.seek_relative(i64::from(brand))?;
        let movie = take(&mut input, &mut left, *b"moov")?;
        let (mut defaults, origin) = movie_defaults(&mut input, movie)?;
        let init = (brand + movie + 16) as usize;

        let mut moof = take(&mut input, &mut left, *b"moof")?;
        // default-base-is-moof, including the moof and mdat box headers.
        let offset = moof + 16;
        if take(&mut input, &mut moof, *b"mfhd")? != 8 || word(&mut input)? != 0 {
            return Err(invalid("invalid fragment header"));
        }
        input.seek_relative(4)?;
        let mut track = take(&mut input, &mut moof, *b"traf")?;
        if moof != 0 {
            return Err(invalid("expected one track fragment"));
        }
        let header = take(&mut input, &mut track, *b"tfhd")?;
        defaults.apply(&mut input, header)?;
        let time = take(&mut input, &mut track, *b"tfdt")?;
        let base = match (time, word(&mut input)?) {
            (8, 0) => u64::from(word(&mut input)?),
            (12, 0x0100_0000) => wide(&mut input)?,
            _ => return Err(invalid("invalid decode time box")),
        };
        let start = origin
            .checked_add(base)
            .filter(|&tick| i64::try_from(tick).is_ok())
            .ok_or_else(|| invalid("invalid fragment origin"))?;
        let size = take(&mut input, &mut track, *b"trun")?;
        if track != 0 {
            return Err(invalid("expected one track run"));
        }
        let (count, flags) = samples(&mut input, size, offset)?;
        // Keep the cursor at the first sample entry. Positional reads let us
        // feed packets without allocating a second table of offsets or sizes.
        let mut header = [0; 8];
        file.read_exact_at(&mut header, end - u64::from(left))?;
        let bytes = take(&mut header.as_slice(), &mut left, *b"mdat")?;
        if left != 0 || count > bytes {
            return Err(invalid("sample sizes differ from payload"));
        }
        Ok(Self {
            track: defaults.track,
            init,
            start,
            duration: defaults.duration,
            pts: start,
            table: input,
            flags,
            default_size: defaults.size,
            offset: end - u64::from(bytes),
            end,
            unsent: count,
            packet: Packet::empty(),
        })
    }

    pub(super) fn packet(&mut self) -> io::Result<Option<&Packet>> {
        if self.unsent == 0 {
            if self.offset != self.end {
                return Err(invalid("unclaimed video bytes"));
            }
            return Ok(None);
        }
        if self.flags & 0x100 != 0 {
            let duration = word(&mut self.table)?;
            if self.pts != self.start && self.duration != duration {
                return Err(invalid("inconsistent sample durations"));
            }
            self.duration = duration;
        }
        let size = if self.flags & 0x200 != 0 {
            word(&mut self.table)?
        } else {
            self.default_size
        };
        if self.flags & 0x400 != 0 {
            word(&mut self.table)?;
        }
        if size == 0 || u64::from(size) > self.end - self.offset {
            return Err(invalid("invalid video sample size"));
        }
        if !crate::media::supported_step(self.duration.into()) {
            return Err(invalid("expected contiguous fixed-rate video"));
        }
        let pts = i64::try_from(self.pts).map_err(|_| invalid("sample timestamp overflow"))?;
        // The synchronous decoder has finished with the previous bytes.
        // Reserve one spare byte so even a smaller sample can request
        // positive growth without reallocating. The binding discards the
        // status, so check the size before shrinking and writing padding.
        let packet = &mut self.packet;
        let writable = (size as usize).max(packet.size()) + 1;
        packet.grow(writable - packet.size());
        if packet.size() != writable {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        packet.shrink(size as usize);
        let data = packet
            .data_mut()
            .ok_or(io::Error::from(io::ErrorKind::OutOfMemory))?;
        self.table.get_ref().read_exact_at(data, self.offset)?;
        packet.set_pts(Some(pts));
        packet.set_dts(Some(pts));
        packet.set_duration(self.duration.into());
        self.offset += u64::from(size);
        self.pts += u64::from(self.duration);
        self.unsent -= 1;
        Ok(Some(packet))
    }

    pub(super) fn check(&self, duration: u64, rate: Option<Rational>) -> io::Result<()> {
        // Packet durations come from the container. Check the codec's own
        // clock after decoding, including in-band changes to the sequence.
        let rate = rate.ok_or_else(|| invalid("missing encoded frame rate"))?;
        if u64::from(self.duration) != duration
            || rate.numerator() <= 0
            || rate.denominator() <= 0
            || i64::from(rate.numerator()) * i64::from(self.duration)
                != 90_000 * i64::from(rate.denominator())
        {
            return Err(invalid("declared timing differs from decoded timing"));
        }
        Ok(())
    }

    pub(super) fn finish(self, span: &Range<u64>) -> io::Result<()> {
        if *span != (self.start..self.pts) {
            return Err(invalid("decoded span differs from sample table"));
        }
        Ok(())
    }
}

fn word(input: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

fn wide(input: &mut impl Read) -> io::Result<u64> {
    let mut bytes = [0; 8];
    input.read_exact(&mut bytes)?;
    Ok(u64::from_be_bytes(bytes))
}

fn header(input: &mut impl Read, left: &mut u32) -> io::Result<([u8; 4], u32)> {
    let size = word(input)?;
    if !(8..=*left).contains(&size) {
        return Err(invalid("invalid nested box length"));
    }
    *left -= size;
    let mut tag = [0; 4];
    input.read_exact(&mut tag)?;
    Ok((tag, size - 8))
}

fn take(input: &mut impl Read, left: &mut u32, tag: [u8; 4]) -> io::Result<u32> {
    let (name, size) = header(input, left)?;
    if name != tag {
        return Err(invalid("unexpected fragment layout"));
    }
    Ok(size)
}

struct Defaults {
    track: u32,
    duration: u32,
    size: u32,
}

// The recorder writes a normal-speed edit from media zero, optionally
// preceded by one empty edit carrying the source or Unix origin.
fn track_origin(input: &mut BufReader<&File>, mut left: u32) -> io::Result<u64> {
    let mut origin = None;
    while left != 0 {
        let (tag, mut size) = header(input, &mut left)?;
        if &tag != b"edts" {
            input.seek_relative(i64::from(size))?;
            continue;
        }
        let edits = take(input, &mut size, *b"elst")?;
        if origin.is_some() || size != 0 {
            return Err(invalid("expected a single edit list"));
        }
        let version = word(input)?;
        let count = word(input)?;
        let (width, empty) = match version {
            0 => (12, u64::from(u32::MAX)),
            0x0100_0000 => (20, u64::MAX),
            _ => return Err(invalid("invalid edit version")),
        };
        if !(1..=2).contains(&count) || edits != 8 + count * width {
            return Err(invalid("invalid edit list length"));
        }
        let mut shift = 0;
        for remaining in (0..count).rev() {
            let (duration, time) = if width == 12 {
                (u64::from(word(input)?), u64::from(word(input)?))
            } else {
                (wide(input)?, wide(input)?)
            };
            if word(input)? != 1 << 16 {
                return Err(invalid("invalid edit rate"));
            }
            match remaining {
                1 if time == empty => shift = duration,
                0 if duration == 0 && time == 0 => {}
                _ => return Err(invalid("invalid media edit")),
            }
        }
        origin = Some(shift);
    }
    origin.ok_or_else(|| invalid("missing edit list"))
}

fn movie_defaults(input: &mut BufReader<&File>, mut left: u32) -> io::Result<(Defaults, u64)> {
    let mut defaults = None;
    let mut scale = None;
    let mut origin = None;
    while left != 0 {
        let (tag, mut size) = header(input, &mut left)?;
        if &tag == b"mvhd" {
            let skip = match word(input)? {
                0 => 8,
                0x0100_0000 => 16,
                _ => return Err(invalid("invalid movie header")),
            };
            if scale.is_some() || size < skip + 8 {
                return Err(invalid("invalid movie timescale"));
            }
            input.seek_relative(i64::from(skip))?;
            scale = Some(word(input)?);
            input.seek_relative(i64::from(size - skip - 8))?;
            continue;
        }
        if &tag == b"trak" {
            if origin.is_some() {
                return Err(invalid("expected a single track"));
            }
            origin = Some(track_origin(input, size)?);
            continue;
        }
        if &tag != b"mvex" {
            input.seek_relative(i64::from(size))?;
            continue;
        }
        if defaults.is_some()
            || take(input, &mut size, *b"trex")? != 24
            || size != 0
            || word(input)? != 0
        {
            return Err(invalid("expected one track default"));
        }
        let track = word(input)?;
        if track == 0 || word(input)? != 1 {
            return Err(invalid("invalid track default"));
        }
        defaults = Some(Defaults {
            track,
            duration: word(input)?,
            size: word(input)?,
        });
        input.seek_relative(4)?;
    }
    let origin = origin.ok_or_else(|| invalid("missing track"))?;
    if scale.is_none_or(|s| s == 0 || (origin != 0 && s != 90_000)) {
        return Err(invalid("expected exact edit timescale"));
    }
    Ok((
        defaults.ok_or_else(|| invalid("missing track default"))?,
        origin,
    ))
}

impl Defaults {
    fn apply(&mut self, input: &mut BufReader<&File>, size: u32) -> io::Result<()> {
        let flags = word(input)?;
        if flags & !0x38 != 0x0002_0000
            || size != 8 + 4 * (flags & 0x38).count_ones()
            || word(input)? != self.track
        {
            return Err(invalid("invalid track header"));
        }
        if flags & 0x08 != 0 {
            self.duration = word(input)?;
        }
        if flags & 0x10 != 0 {
            self.size = word(input)?;
        }
        if flags & 0x20 != 0 {
            input.seek_relative(4)?;
        }
        Ok(())
    }
}

fn samples(input: &mut impl Read, size: u32, offset: u32) -> io::Result<(u32, u32)> {
    let flags = word(input)?;
    let count = word(input)?;
    let stride = 4 * (flags & 0x700).count_ones();
    let first_flags = flags & 0x04 != 0;
    let header_bytes = if first_flags { 16_u64 } else { 12 };
    // The muxer writes a data offset, optional first-sample flags, then
    // zero or more of duration, size and flags per sample. No composition offsets.
    if flags & !0x704 != 1
        || (first_flags && flags & 0x400 != 0)
        || count == 0
        || u64::from(size) != header_bytes + u64::from(count) * u64::from(stride)
        || word(input)? != offset
    {
        return Err(invalid("invalid track run"));
    }
    if first_flags {
        word(input)?;
    }

    Ok((count, flags))
}
