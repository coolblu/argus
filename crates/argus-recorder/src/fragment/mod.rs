//! One fixed-cadence track run in the recorder's fragmented MP4 layout.
#[cfg(feature = "native-fragment")]
pub(crate) mod native;
mod video;
use std::fs::File;
use std::io::ErrorKind;
use std::io::{self, BufReader, Read};
use std::ops::Range;
use std::os::unix::fs::FileExt;
pub(crate) use video::Codec;
use video::{Video, after_dates, child, only};

// Bound allocations even for a damaged size field or a missing keyframe.
pub(crate) const MAX_BYTES: u64 = 64 << 20;
// Private decoder reply: two 90 kHz bounds, the preview delivery count
// and a picture classification with a process-local comparison value.
pub(crate) const REPLY: usize = 22;
pub(crate) const VERIFY: u8 = 1;
pub(crate) fn invalid(msg: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, msg.to_owned())
}

pub(crate) struct Sample<'a> {
    file: &'a File,
    video: &'a Video,
    offset: u64,
    pub(crate) size: usize,
    pub(crate) pts: i64,
    pub(crate) duration: u32,
}
impl Sample<'_> {
    pub(crate) fn read_into(&self, data: &mut [u8]) -> io::Result<()> {
        if data.len() != self.size {
            return Err(invalid("sample buffer size mismatch"));
        }
        self.file.read_exact_at(data, self.offset)?;
        self.video.check(data)
    }
}

pub(crate) struct Run<'a> {
    pub(crate) video: Video,
    start: u64,
    duration: u32,
    pts: u64,
    table: BufReader<&'a File>,
    flags: u32,
    default_size: u32,
    delay: i64,
    offset: u64,
    end: u64,
    unsent: u32,
    indexed: bool,
}

impl<'a> Run<'a> {
    pub(crate) fn read(file: &'a File) -> io::Result<Self> {
        Self::read_timed(file, false)
    }

    fn read_timed(file: &'a File, offsets: bool) -> io::Result<Self> {
        let end = file.metadata()?.len();
        let mut left = u32::try_from(end)
            .ok()
            .filter(|&n| u64::from(n) <= MAX_BYTES)
            .ok_or_else(|| invalid("fragment too large"))?;
        let mut input = BufReader::with_capacity(2048, file);
        let brand = take(&mut input, &mut left, *b"ftyp")?;
        input.seek_relative(i64::from(brand))?;
        let movie = take(&mut input, &mut left, *b"moov")?;
        let mut bytes = vec![0; movie as usize];
        input.read_exact(&mut bytes)?;
        let (mut defaults, (origin, delay), video) = movie_defaults(&bytes)?;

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
        let (count, flags) = samples(&mut input, size, offset, offsets)?;
        if delay != 0 && flags & 0x0100_0800 != 0x800 {
            return Err(invalid("media edit needs unsigned composition offsets"));
        }
        // Keep the cursor at the first sample entry. Positional reads let us
        // feed packets without allocating a second table of offsets or sizes.
        let mut header = [0; 8];
        file.read_exact_at(&mut header, end - u64::from(left))?;
        let bytes = take(&mut header.as_slice(), &mut left, *b"mdat")?;
        if left != 0 || count > bytes {
            return Err(invalid("sample sizes differ from payload"));
        }
        Ok(Self {
            video,
            start,
            duration: defaults.duration,
            pts: start,
            table: input,
            flags,
            default_size: defaults.size,
            delay,
            offset: end - u64::from(bytes),
            end,
            unsent: count,
            indexed: false,
        })
    }

    #[cfg(feature = "archive")]
    pub(crate) fn remaining(&self) -> u32 {
        self.unsent
    }

    #[cfg(feature = "archive")]
    pub(crate) fn remaining_bytes(&self) -> u64 {
        self.end - self.offset
    }

    #[cfg(feature = "archive")]
    pub(crate) fn step(&self) -> u32 {
        self.duration
    }

    pub(crate) fn sample(&mut self) -> io::Result<Option<Sample<'_>>> {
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
        if self.indexed {
            if self.duration != 1 || self.start != 0 || self.delay != 0 {
                return Err(invalid("expected a zero-based picture index"));
            }
        } else if !crate::supported_step(self.duration.into()) {
            return Err(invalid("expected contiguous fixed-rate video"));
        }
        let pts = i64::try_from(self.pts).map_err(|_| invalid("sample timestamp overflow"))?;
        let pts = if self.flags & 0x800 == 0 {
            pts
        } else {
            let raw = word(&mut self.table)?;
            let delta = if self.flags >> 24 == 1 {
                i64::from(i32::from_be_bytes(raw.to_be_bytes()))
            } else {
                i64::from(raw) - self.delay
            };
            let step = i64::from(self.duration);
            if delta % step != 0
                || delta.abs() > 16 * step
                || self.delay % step != 0
                || self.delay > 16 * step
            {
                return Err(invalid("invalid composition offset"));
            }
            pts.checked_add(delta)
                .filter(|&p| u64::try_from(p).is_ok_and(|t| t >= self.start))
                .ok_or_else(|| invalid("invalid presentation time"))?
        };
        let sample = Sample {
            file: self.table.get_ref(),
            video: &self.video,
            offset: self.offset,
            size: size as usize,
            pts,
            duration: self.duration,
        };
        self.offset += u64::from(size);
        self.pts += u64::from(self.duration);
        self.unsent -= 1;
        Ok(Some(sample))
    }

    pub(crate) fn finish(&self, span: &Range<u64>) -> io::Result<()> {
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
fn track_origin(track: &[u8]) -> io::Result<(u64, i64)> {
    let mut list = only(child(track, *b"edts")?, *b"elst")?;
    let edits = list.len();
    let input = &mut list;
    let version = word(input)?;
    let count = word(input)?;
    let (width, empty) = match version {
        0 => (12, u64::from(u32::MAX)),
        0x0100_0000 => (20, u64::MAX),
        _ => return Err(invalid("invalid edit version")),
    };
    if !(1..=2).contains(&count) || edits != (8 + count * width) as usize {
        return Err(invalid("invalid edit list length"));
    }
    let mut shift = 0;
    let mut delay = 0;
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
            0 if duration == 0 => {
                delay = i64::from(i32::try_from(time).map_err(|_| invalid("bad edit time"))?);
            }
            _ => return Err(invalid("invalid media edit")),
        }
    }
    Ok((shift, delay))
}

fn movie_defaults(movie: &[u8]) -> io::Result<(Defaults, (u64, i64), Video)> {
    let scale = after_dates(child(movie, *b"mvhd")?)?;
    let track_box = child(movie, *b"trak")?;
    let origin = track_origin(track_box)?;
    if scale == 0 || (origin.0 != 0 && scale != 90_000) {
        return Err(invalid("expected exact edit timescale"));
    }
    let track = after_dates(child(track_box, *b"tkhd")?)?;
    let mut trex = only(child(movie, *b"mvex")?, *b"trex")?;
    if track == 0
        || trex.len() != 24
        || word(&mut trex)? != 0
        || word(&mut trex)? != track
        || word(&mut trex)? != 1
    {
        return Err(invalid("invalid track default"));
    }
    let defaults = Defaults {
        track,
        duration: word(&mut trex)?,
        size: word(&mut trex)?,
    };
    Ok((defaults, origin, Video::read(track_box)?))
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

fn samples(input: &mut impl Read, size: u32, offset: u32, offsets: bool) -> io::Result<(u32, u32)> {
    let flags = word(input)?;
    let count = word(input)?;
    let stride = 4 * (flags & 0xf00).count_ones();
    let first_flags = flags & 0x04 != 0;
    let header_bytes = if first_flags { 16_u64 } else { 12 };
    // The muxer writes a data offset, optional first-sample flags, then
    // zero or more of duration, size and flags per sample. No composition offsets.
    let valid = if offsets { 0x0100_0f04 } else { 0x704 };
    if flags & !valid != 1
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
