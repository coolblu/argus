//! Read the single video sample description written by the archive muxer.
//! Extract the codec configuration without probing the first picture.
use super::invalid;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Codec {
    H264,
    Hevc,
}
use std::io;

pub(crate) struct Video {
    pub(crate) id: Codec,
    pub(crate) config: Vec<u8>,
    #[cfg(feature = "archive")]
    pub(crate) pixels: u32,
    prefix: usize,
}

fn next_box<'a>(boxes: &mut &'a [u8]) -> io::Result<([u8; 4], &'a [u8])> {
    let mut left = u32::try_from(boxes.len()).map_err(|_| invalid("oversized movie box"))?;
    let (tag, size) = super::header(boxes, &mut left)?;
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
            b"avc1" | b"avc3" => (Codec::H264, b"avcC", 4),
            b"hvc1" | b"hev1" => (Codec::Hevc, b"hvcC", 21),
            _ => return Err(invalid("unsupported video sample entry")),
        };
        let config = child(&entry[78..], *tag)?;
        if config.first() != Some(&1) || config.len() < length_offset + 2 {
            return Err(invalid("invalid codec configuration"));
        }
        let prefix = usize::from(config[length_offset] & 3) + 1;
        // VisualSampleEntry dimensions are a scheduling hint only. The
        // decoder and picture checks still use the actual coded dimensions.
        #[cfg(feature = "archive")]
        let width = u16::from_be_bytes([entry[24], entry[25]]);
        #[cfg(feature = "archive")]
        let height = u16::from_be_bytes([entry[26], entry[27]]);
        Ok(Self {
            id,
            config: config.to_vec(),
            #[cfg(feature = "archive")]
            pixels: u32::from(width) * u32::from(height),
            prefix,
        })
    }

    #[cfg(feature = "native-fragment")]
    pub(super) fn four_byte_lengths(&self) -> bool {
        self.prefix == 4
    }

    pub(super) fn unit<'a>(&self, bytes: &'a [u8]) -> io::Result<(&'a [u8], &'a [u8])> {
        let (length, rest) = bytes
            .split_at_checked(self.prefix)
            .ok_or_else(|| invalid("truncated NAL length"))?;
        let size = match length.try_into() {
            Ok(word) => u32::from_be_bytes(word) as usize,
            Err(_) => length
                .iter()
                .fold(0usize, |n, &b| (n << 8) | usize::from(b)),
        };
        let (unit, tail) = rest
            .split_at_checked(size)
            .ok_or_else(|| invalid("NAL exceeds sample"))?;
        Ok((unit, tail))
    }

    // FFmpeg may skip a malformed non-slice NAL even with EXPLODE.
    // Check every length and header, including units after the first slice.
    pub(super) fn check(&self, mut bytes: &[u8]) -> io::Result<()> {
        let mut picture = false;
        while !bytes.is_empty() {
            let (unit, tail) = self.unit(bytes)?;
            let Some(&first) = unit.first() else {
                return Err(invalid("short NAL unit"));
            };
            if first & 0x80 != 0 {
                return Err(invalid("damaged NAL unit"));
            }
            if self.id == Codec::Hevc {
                let kind = (first >> 1) & 63;
                let temporal_id_plus_one = unit.get(1).map_or(0, |x| x & 7);
                if temporal_id_plus_one == 0 || (unit.len() == 2 && !matches!(kind, 36 | 37)) {
                    return Err(invalid("invalid HEVC NAL header"));
                }
                picture |= kind < 32;
            } else {
                let kind = first & 31;
                if unit.len() == 1 && !matches!(kind, 10 | 11) {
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

#[cfg(feature = "native-fragment")]
impl Video {
    pub(super) fn needs_config(&self, mut bytes: &[u8]) -> io::Result<bool> {
        while !bytes.is_empty() {
            let (unit, tail) = self.unit(bytes)?;
            match self.id {
                Codec::H264 if matches!(unit[0] & 31, 7 | 8) => return Ok(false),
                Codec::Hevc if matches!((unit[0] >> 1) & 63, 32..=34) => return Ok(false),
                _ => bytes = tail,
            }
        }
        Ok(true)
    }

    pub(super) fn parameters(
        &self,
        mut emit: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        fn short(data: &mut &[u8]) -> io::Result<usize> {
            let (word, tail) = data
                .split_first_chunk::<2>()
                .ok_or_else(|| invalid("short parameter length"))?;
            *data = tail;
            Ok(usize::from(u16::from_be_bytes(*word)))
        }
        let data = &self.config;
        let mut seen = 0;
        let mut array = |bytes: &mut &[u8], kind: u8, count: usize| -> io::Result<()> {
            for _ in 0..count {
                let size = short(bytes)?;
                let (unit, tail) = bytes
                    .split_at_checked(size)
                    .ok_or_else(|| invalid("truncated parameter set"))?;
                *bytes = tail;
                if unit.len() < 2 || unit[0] & 128 != 0 {
                    return Err(invalid("bad parameter header"));
                }
                match self.id {
                    Codec::H264 if unit[0] & 31 == kind => seen |= 1 << (kind - 7),
                    Codec::Hevc
                        if (unit[0] >> 1) & 63 == kind && unit[0] & 1 == 0 && unit[1] == 1 =>
                    {
                        if !(32..=34).contains(&kind) {
                            continue;
                        }
                        seen |= 1 << (kind - 32);
                    }
                    _ => return Err(invalid("unexpected parameter type")),
                }
                emit(unit)?;
            }
            Ok(())
        };
        match self.id {
            Codec::H264 => {
                let mut bytes = &data[6..];
                array(&mut bytes, 7, usize::from(data[5] & 31))?;
                let (&count, tail) = bytes
                    .split_first()
                    .ok_or_else(|| invalid("missing AVC picture parameters"))?;
                bytes = tail;
                array(&mut bytes, 8, usize::from(count))?;
                if seen != 3 {
                    return Err(invalid("incomplete AVC configuration"));
                }
            }
            Codec::Hevc => {
                let mut bytes = &data[23..];
                for _ in 0..data[22] {
                    let (&tag, tail) = bytes
                        .split_first()
                        .ok_or_else(|| invalid("short HEVC configuration"))?;
                    bytes = tail;
                    let count = short(&mut bytes)?;
                    array(&mut bytes, tag & 63, count)?;
                }
                if !bytes.is_empty() || seen != 7 {
                    return Err(invalid("incomplete HEVC configuration"));
                }
            }
        }
        Ok(())
    }
}

#[test]
fn nal_lengths_preserve_boundaries() -> io::Result<()> {
    for prefix in 1..=4 {
        let video = Video {
            id: Codec::H264,
            config: Vec::new(),
            #[cfg(feature = "archive")]
            pixels: 0,
            prefix,
        };
        let bytes = &[0, 0, 0, 2, 101, 128, 12][4 - prefix..];
        assert_eq!(video.unit(bytes)?, (&[101, 128][..], &[12][..]));
        for end in 0..prefix + 2 {
            assert!(video.unit(&bytes[..end]).is_err());
        }
        assert!(video.unit(&[255; 4]).is_err());
    }
    Ok(())
}
