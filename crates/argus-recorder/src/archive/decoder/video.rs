//! Read the single video sample description written by the archive muxer.
//! Extract the codec configuration without probing the first picture.
use super::super::invalid;
use ffmpeg_next::codec::Id;
use std::io;

pub(super) struct Video {
    pub(super) id: Id,
    pub(super) config: Vec<u8>,
    pub(super) pixels: u32,
    prefix: usize,
}

fn next_box<'a>(boxes: &mut &'a [u8]) -> io::Result<([u8; 4], &'a [u8])> {
    let mut left = u32::try_from(boxes.len()).map_err(|_| invalid("oversized movie box"))?;
    let (tag, size) = super::timing::header(boxes, &mut left)?;
    // header checked the extent against this slice before consuming eight bytes.
    let (payload, tail) = boxes.split_at(size as usize);
    *boxes = tail;
    Ok((tag, payload))
}

pub(super) fn only(mut boxes: &[u8], tag: [u8; 4]) -> io::Result<&[u8]> {
    let (name, payload) = next_box(&mut boxes)?;
    if name != tag || !boxes.is_empty() {
        return Err(invalid("unexpected nested box"));
    }
    Ok(payload)
}

pub(super) fn child(mut boxes: &[u8], tag: [u8; 4]) -> io::Result<&[u8]> {
    let mut found = None;
    while !boxes.is_empty() {
        let (name, payload) = next_box(&mut boxes)?;
        if name == tag && found.replace(payload).is_some() {
            return Err(invalid("duplicate video box"));
        }
    }
    found.ok_or_else(|| invalid("missing video box"))
}

// mvhd, tkhd and mdhd put the clock or track ID after two dates.
pub(super) fn after_dates(data: &[u8]) -> io::Result<u32> {
    let offset = match data.first() {
        Some(0) => 12,
        Some(1) => 20,
        _ => return Err(invalid("invalid MP4 header version")),
    };
    let value = data
        .get(offset..)
        .and_then(<[u8]>::first_chunk)
        .ok_or_else(|| invalid("short MP4 header"))?;
    Ok(u32::from_be_bytes(*value))
}

impl Video {
    pub(super) fn read(track: &[u8]) -> io::Result<Self> {
        let media = child(track, *b"mdia")?;
        if after_dates(child(media, *b"mdhd")?)? != 90_000
            || child(media, *b"hdlr")?.get(8..12) != Some(b"vide")
        {
            return Err(invalid("expected 90 kHz video"));
        }
        let table = child(child(media, *b"minf")?, *b"stbl")?;
        let description = child(table, *b"stsd")?;
        // FullBox header, one entry count, then one VisualSampleEntry.
        let mut entries = description
            .strip_prefix(&[0, 0, 0, 0, 0, 0, 0, 1])
            .ok_or_else(|| invalid("expected one visual sample entry"))?;
        let (format, entry) = next_box(&mut entries)?;
        if !entries.is_empty() || entry.len() < 78 {
            return Err(invalid("invalid visual sample description"));
        }
        let (id, tag, length_offset) = match &format {
            b"avc1" | b"avc3" => (Id::H264, b"avcC", 4),
            b"hvc1" | b"hev1" => (Id::HEVC, b"hvcC", 21),
            _ => return Err(invalid("unsupported video sample entry")),
        };
        let config = child(&entry[78..], *tag)?;
        if config.first() != Some(&1) || config.len() < length_offset + 2 {
            return Err(invalid("invalid codec configuration"));
        }
        let prefix = usize::from(config[length_offset] & 3) + 1;
        // VisualSampleEntry dimensions are a scheduling hint only. The
        // decoder and picture checks still use the actual coded dimensions.
        let width = u16::from_be_bytes([entry[24], entry[25]]);
        let height = u16::from_be_bytes([entry[26], entry[27]]);
        Ok(Self {
            id,
            config: config.to_vec(),
            pixels: u32::from(width) * u32::from(height),
            prefix,
        })
    }

    // FFmpeg may skip a malformed non-slice NAL even with EXPLODE.
    // Check every length and header, including units after the first slice.
    pub(super) fn check(&self, mut bytes: &[u8]) -> io::Result<()> {
        let mut picture = false;
        while !bytes.is_empty() {
            let (length, rest) = bytes
                .split_at_checked(self.prefix)
                .ok_or_else(|| invalid("truncated NAL length"))?;
            let size = length
                .iter()
                .fold(0usize, |n, &b| (n << 8) | usize::from(b));
            let (unit, tail) = rest
                .split_at_checked(size)
                .ok_or_else(|| invalid("NAL exceeds sample"))?;
            let Some(&first) = unit.first() else {
                return Err(invalid("short NAL unit"));
            };
            if first & 0x80 != 0 {
                return Err(invalid("damaged NAL unit"));
            }
            if self.id == Id::HEVC {
                let kind = (first >> 1) & 63;
                let temporal_id_plus_one = unit.get(1).map_or(0, |x| x & 7);
                if temporal_id_plus_one == 0 || (size == 2 && !matches!(kind, 36 | 37)) {
                    return Err(invalid("invalid HEVC NAL header"));
                }
                picture |= kind < 32;
            } else {
                let kind = first & 31;
                if size == 1 && !matches!(kind, 10 | 11) {
                    return Err(invalid("empty H.264 NAL unit"));
                }
                picture |= (1..=5).contains(&kind);
            }
            bytes = tail;
        }
        if !picture {
            return Err(invalid("sample has no picture"));
        }
        Ok(())
    }
}
