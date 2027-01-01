use super::{BAD, Format, Frame, LIMIT, MAX_FRAME, MAX_FRAMES, Movie, TIME};
use crate::fault::{Fault, Result};
use axum::body::Bytes;
use std::ops::Range;

fn get<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N]> {
    data.get(at..)
        .and_then(|s| s.first_chunk().copied())
        .ok_or(BAD)
}

fn word(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(get(data, at)?))
}

fn wide(data: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(get(data, at)?))
}

struct Item<'a> {
    tag: [u8; 4],
    body: &'a [u8],
}

fn boxes(mut data: &[u8]) -> Result<Vec<Item<'_>>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let tag = get(data, 4)?;
        let (len, skip) = match word(data, 0)? {
            0 => (data.len(), 8),
            1 => (usize::try_from(wide(data, 8)?)?, 16),
            n => (n as usize, 8),
        };
        let body = data.get(skip..len).ok_or(BAD)?;
        if out.len() >= 8192 {
            return Err(BAD);
        }
        out.push(Item { tag, body });
        data = &data[len..];
    }
    Ok(out)
}

fn find<'a>(items: &[Item<'a>], name: [u8; 4]) -> Result<Option<&'a [u8]>> {
    let mut matches = items.iter().filter(|item| item.tag == name);
    let result = matches.next().map(|i| i.body);
    if matches.next().is_some() {
        return Err(BAD);
    }
    Ok(result)
}

fn one<'a>(items: &[Item<'a>], name: [u8; 4]) -> Result<&'a [u8]> {
    find(items, name)?.ok_or(BAD)
}

impl Format {
    fn set_orientation(&mut self, header: &[u8]) -> Result<()> {
        let pos = match header.first() {
            Some(0) => 40,
            Some(1) => 52,
            _ => return Err(BAD),
        };
        for (i, part) in self.matrix.iter_mut().enumerate() {
            *part = word(header, pos + i * 4)?;
        }
        let [xx, xy, persp_x, yx, yy, persp_y, _, _, scale] = self.matrix;
        let unit = |n| matches!(n, 65536 | 0xffff_0000);
        let regular = (unit(xx) && unit(yy) && xy == 0 && yx == 0)
            || (unit(xy) && unit(yx) && xx == 0 && yy == 0);
        if !regular || persp_x != 0 || persp_y != 0 || scale != 0x4000_0000 {
            return Err(Fault("dimensions"));
        }
        Ok(())
    }

    fn independent(&self, mut sample: &[u8]) -> Result<bool> {
        let avc = self.codec == "h264";
        let prefix = usize::from(self.config[if avc { 4 } else { 21 }] & 3) + 1;
        while !sample.is_empty() {
            let (bytes, rest) = sample.split_at_checked(prefix).ok_or(BAD)?;
            let len = bytes
                .iter()
                .fold(0_usize, |n, b| (n << 8) + usize::from(*b));
            let (unit, rest) = rest.split_at_checked(len).ok_or(BAD)?;
            let head = unit.first().ok_or(BAD)?;
            let ty = if avc { head & 31 } else { (head >> 1) & 63 };
            if avc && matches!(ty, 1 | 5) {
                return Ok(ty == 5);
            }
            if !avc && ty < 32 {
                return Ok(matches!(ty, 19 | 20));
            }
            sample = rest;
        }
        Err(BAD)
    }

    pub(crate) fn sample_entry(entry: &[u8]) -> Result<Self> {
        let parts = boxes(entry)?;
        let [item] = parts.as_slice() else {
            return Err(BAD);
        };
        let (codec, config, offset) = match &item.tag {
            b"avc1" | b"avc3" => ("h264", b"avcC", 4),
            b"hvc1" | b"hev1" => ("hevc", b"hvcC", 21),
            _ => return Err(Fault("codec")),
        };
        let width = u16::from_be_bytes(get(item.body, 24)?);
        let height = u16::from_be_bytes(get(item.body, 26)?);
        let extra = boxes(item.body.get(78..).ok_or(BAD)?)?;
        let raw = one(&extra, *config)?;
        if find(&extra, *b"sinf")?.is_some()
            || raw.first() != Some(&1)
            || raw.len() > 1024 * 1024
            || raw.len() <= offset + 1
            || raw[offset] & 3 == 2
        {
            return Err(BAD);
        }
        Self::video(width, height, codec, raw.to_vec())
    }
}

fn table(data: &[u8], stride: usize, count: usize) -> Result<impl Iterator<Item = &[u8]>> {
    let n = word(data, 4)? as usize;
    let raw = data.get(8..).ok_or(BAD)?;
    if n == 0 || n > count || raw.len() != stride * n {
        return Err(BAD);
    }
    Ok(raw.chunks_exact(stride))
}

fn clock(data: &[u8]) -> Result<u32> {
    let n = match data.first() {
        Some(0) => word(data, 12)?,
        Some(1) => word(data, 20)?,
        _ => return Err(BAD),
    };
    if n == 0 {
        return Err(TIME);
    }
    Ok(n)
}

fn sizes(bytes: &[u8]) -> Result<Vec<usize>> {
    let size = word(bytes, 4)? as usize;
    let count = word(bytes, 8)? as usize;
    if word(bytes, 0)? != 0
        || !(1..=MAX_FRAMES).contains(&count)
        || bytes.len() != 12 + if size == 0 { 4 * count } else { 0 }
    {
        return Err(BAD);
    }
    (0..count)
        .map(|i| {
            let len = if size == 0 {
                word(bytes, 12 + i * 4)? as usize
            } else {
                size
            };
            if !(1..=MAX_FRAME).contains(&len) {
                return Err(Fault("size"));
            }
            Ok(len)
        })
        .collect()
}

fn offsets(
    items: &[Item<'_>],
    sizes: &[usize],
    mdats: &[Range<usize>],
) -> Result<Vec<Range<usize>>> {
    let n = sizes.len();
    let (chunks, stride) = match (find(items, *b"stco")?, find(items, *b"co64")?) {
        (Some(t), None) => (t, 4),
        (None, Some(t)) => (t, 8),
        _ => return Err(BAD),
    };
    let entries = one(items, *b"stsc")?;
    let mut layout = Vec::new();
    let count = word(chunks, 4)?;
    for row in table(entries, 12, n)? {
        let start = word(row, 0)?;
        let group = word(row, 4)? as usize;
        if start == 0
            || start > count
            || !(1..=n).contains(&group)
            || word(row, 8)? != 1
            || layout.last().is_some_and(|&(prev, _)| prev >= start)
        {
            return Err(BAD);
        }
        layout.push((start, group));
    }
    if layout.first().map(|f| f.0) != Some(1) {
        return Err(BAD);
    }
    let mut ranges: Vec<Range<usize>> = Vec::with_capacity(n);
    let mut pos = 0;
    let mut payload = 0;
    for (i, row) in table(chunks, stride, n)?.enumerate() {
        if layout.get(pos + 1).is_some_and(|l| l.0 as usize == i + 1) {
            pos += 1;
        }
        let mut at = if stride == 4 {
            word(row, 0)? as usize
        } else {
            usize::try_from(wide(row, 0)?)?
        };
        for _ in 0..layout[pos].1 {
            let size = *sizes.get(ranges.len()).ok_or(BAD)?;
            let end = at.checked_add(size).ok_or(BAD)?;
            while mdats.get(payload).is_some_and(|r| r.end <= at) {
                payload += 1;
            }
            if !mdats
                .get(payload)
                .is_some_and(|r| at >= r.start && end <= r.end)
                || ranges.last().is_some_and(|r| at < r.end)
            {
                return Err(BAD);
            }
            ranges.push(at..end);
            at = end;
        }
    }
    if ranges.len() != n {
        return Err(BAD);
    }
    Ok(ranges)
}

fn keys(items: &[Item<'_>], n: usize) -> Result<Vec<bool>> {
    let Some(sync) = find(items, *b"stss")? else {
        return Ok(vec![true; n]);
    };
    let mut keys = vec![false; n];
    let mut last = 0;
    for row in table(sync, 4, n)? {
        let i = word(row, 0)? as usize;
        if i <= last || i > n {
            return Err(BAD);
        }
        keys[i - 1] = true;
        last = i;
    }
    Ok(keys)
}

struct Timing {
    lengths: Vec<u32>,
    times: Vec<i64>,
    delay: i64,
    total: u32,
}

fn timing(items: &[Item<'_>], n: usize) -> Result<Timing> {
    let mut lengths = Vec::with_capacity(n);
    let mut times = Vec::with_capacity(n);
    let mut total = 0_u32;
    let rates = one(items, *b"stts")?;
    if word(rates, 0)? != 0 {
        return Err(TIME);
    }
    for row in table(rates, 8, n)? {
        let count = word(row, 0)? as usize;
        let length = word(row, 4)?;
        if count == 0 || length == 0 || count > n - lengths.len() {
            return Err(TIME);
        }
        for _ in 0..count {
            lengths.push(length);
            times.push(i64::from(total));
            total = total.checked_add(length).ok_or(TIME)?;
        }
    }
    if lengths.len() != n {
        return Err(TIME);
    }
    let mut delay = 0;
    if let Some(ctts) = find(items, *b"ctts")? {
        let signed = match word(ctts, 0)? {
            0 => false,
            0x0100_0000 => true,
            _ => return Err(BAD),
        };
        let mut at = 0;
        for row in table(ctts, 8, n)? {
            let len = word(row, 0)? as usize;
            let delta = if signed {
                i64::from(i32::from_be_bytes(get(row, 4)?))
            } else {
                i64::from(word(row, 4)?)
            };
            if at == 0 {
                delay = delta;
            }
            if len == 0 || len > n - at {
                return Err(TIME);
            }
            for pts in &mut times[at..at + len] {
                *pts += delta - delay;
            }
            at += len;
        }
        if at != n {
            return Err(TIME);
        }
    }
    Ok(Timing {
        lengths,
        times,
        delay,
        total,
    })
}

fn edit(track: &[Item<'_>], delay: i64, ticks: u32, scale: u32, clock: u32) -> Result<()> {
    let Some(edits) = find(track, *b"edts")? else {
        return if delay == 0 { Ok(()) } else { Err(TIME) };
    };
    let list = one(&boxes(edits)?, *b"elst")?;
    let (width, duration, start) = match word(list, 0)? {
        0 => (12, u64::from(word(list, 8)?), u64::from(word(list, 12)?)),
        0x0100_0000 => (20, wide(list, 8)?, wide(list, 16)?),
        _ => return Err(TIME),
    };
    if list.len() != 8 + width
        || word(list, 4)? != 1
        || word(list, 4 + width)? != 65536
        || i64::try_from(start)? != delay
        || (duration != 0
            && (u128::from(duration) * u128::from(clock))
                .abs_diff(u128::from(ticks) * u128::from(scale))
                >= u128::from(clock))
    {
        return Err(TIME);
    }
    Ok(())
}

fn video(
    bytes: &Bytes,
    track: &[Item<'_>],
    media: &[Item<'_>],
    payloads: &[Range<usize>],
    scale: u32,
) -> Result<Movie> {
    let minf = boxes(one(media, *b"minf")?)?;
    let items = boxes(one(&minf, *b"stbl")?)?;
    let desc = one(&items, *b"stsd")?;
    if word(desc, 4)? != 1 {
        return Err(BAD);
    }
    let mut format = Format::sample_entry(&desc[8..])?;
    format.set_orientation(one(track, *b"tkhd")?)?;
    let sizes = sizes(one(&items, *b"stsz")?)?;
    let n = sizes.len();
    let positions = offsets(&items, &sizes, payloads)?;
    let sync = keys(&items, n)?;
    let clock = clock(one(media, *b"mdhd")?)?;
    let Timing {
        lengths,
        times,
        delay,
        total,
    } = timing(&items, n)?;
    edit(track, delay, total, scale, clock)?;
    let frames = positions
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let data = bytes.slice(r);
            Ok(Frame {
                time: times[i],
                key: sync[i] && format.independent(&data)?,
                data,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Movie::new(format, frames, clock, lengths)
}

fn read_sound(
    bytes: &Bytes,
    media: &[Item<'_>],
    payloads: &[Range<usize>],
) -> Result<super::sound::Sound> {
    use super::sound::{CONFIG, RATE, Sound};
    let minf = boxes(one(media, *b"minf")?)?;
    let items = boxes(one(&minf, *b"stbl")?)?;
    let desc = one(&items, *b"stsd")?;
    if word(desc, 4)? != 1
        || clock(one(media, *b"mdhd")?)? != RATE
        || find(&items, *b"ctts")?.is_some()
    {
        return Err(BAD);
    }
    let entry = one(&boxes(&desc[8..])?, *b"Opus")?;
    if word(entry, 16)? != 0x0002_0010
        || word(entry, 24)? != RATE << 16
        || one(&boxes(&entry[28..])?, *b"dOps")? != CONFIG
    {
        return Err(BAD);
    }
    let sizes = sizes(one(&items, *b"stsz")?)?;
    let positions = offsets(&items, &sizes, payloads)?;
    let timing = timing(&items, sizes.len())?;
    let mut sound = Sound::default();
    for (r, ticks) in positions.into_iter().zip(timing.lengths) {
        sound.push(bytes.slice(r), ticks)?;
    }
    Ok(sound)
}

pub(crate) fn parse(bytes: &Bytes) -> Result<Movie> {
    read(bytes, false)
}

pub(crate) fn recorded(bytes: &Bytes) -> Result<Movie> {
    read(bytes, true)
}

fn read(bytes: &Bytes, with_sound: bool) -> Result<Movie> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(Fault("size"));
    }
    let parts = boxes(bytes)?;
    one(&parts, *b"ftyp")?;
    let movie = boxes(one(&parts, *b"moov")?)?;
    let scale = clock(one(&movie, *b"mvhd")?)?;
    let payloads = parts
        .iter()
        .filter(|p| p.tag == *b"mdat")
        .map(|p| {
            let start = p.body.as_ptr() as usize - bytes.as_ptr() as usize;
            start..start + p.body.len()
        })
        .collect::<Vec<_>>();
    if payloads.is_empty() || parts.iter().any(|p| p.tag == *b"moof") {
        return Err(BAD);
    }
    let mut result = None;
    let mut sound = None;
    for item in movie.iter().filter(|i| i.tag == *b"trak") {
        let track = boxes(item.body)?;
        let media = boxes(one(&track, *b"mdia")?)?;
        let kind = get::<4>(one(&media, *b"hdlr")?, 8)?;
        if kind == *b"vide" {
            if result.is_some() {
                return Err(Fault("tracks"));
            }
            result = Some(video(bytes, &track, &media, &payloads, scale)?);
        } else if with_sound && kind == *b"soun" {
            if sound.is_some() {
                return Err(Fault("tracks"));
            }
            sound = Some(read_sound(bytes, &media, &payloads)?);
        }
    }
    let mut result = result.ok_or(BAD)?;
    if let Some(audio) = sound {
        if (u64::from(audio.ticks()) * 15).abs_diff(result.duration() * 8)
            > 15 * u64::from(super::sound::MAX_PACKET_TICKS)
        {
            return Err(TIME);
        }
        result.sound = Some(audio);
    }
    Ok(result)
}
