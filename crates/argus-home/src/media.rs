mod import;
mod pack;
pub(crate) mod sound;

use crate::fault::{Fault, Result};
use axum::body::Bytes;
use std::ops::Range;

pub(super) use import::{parse, recorded};

pub(super) const LIMIT: usize = 192 * 1024 * 1024;
pub(super) const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_FRAMES: usize = 54_000;
const MAX_GROUP: usize = 60 * 1024 * 1024;
const BAD: Fault = Fault("format");
const TIME: Fault = Fault("timing");

pub(super) const IDENTITY: [u32; 9] = [65536, 0, 0, 0, 65536, 0, 0, 0, 0x4000_0000];

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Format {
    pub(super) width: u16,
    pub(super) height: u16,
    pub(super) codec: &'static str,
    config: Vec<u8>,
    pub(super) matrix: [u32; 9],
}

#[derive(Clone)]
pub(super) struct Frame {
    pub(super) time: i64,
    pub(super) key: bool,
    pub(super) data: Bytes,
}

pub(super) struct Movie {
    pub(super) format: Format,
    pub(super) frames: Vec<Frame>,
    pub(super) scale: u32,
    pub(super) lengths: Vec<u32>,
    pub(super) groups: Vec<Range<usize>>,
    pub(super) sound: Option<sound::Sound>,
    total: u32,
    offsets: Vec<i32>,
    ranks: Vec<i32>,
}

impl Movie {
    pub(super) fn new(
        format: Format,
        mut frames: Vec<Frame>,
        scale: u32,
        lengths: Vec<u32>,
    ) -> Result<Self> {
        if frames.is_empty() || frames.len() > MAX_FRAMES || !frames[0].key {
            return Err(BAD);
        }
        if scale == 0 || lengths.len() != frames.len() {
            return Err(TIME);
        }
        let mut groups = Vec::new();
        let mut start = 0;
        let mut size = 0;
        let mut payload = 0;
        let origin = frames[0].time;
        let mut total = 0_u32;
        let mut offsets = Vec::with_capacity(frames.len());
        let mut order = (0..frames.len()).collect::<Vec<_>>();
        order.sort_unstable_by_key(|&i| frames[i].time);
        let mut ranks = vec![0; frames.len()];
        for (slot, &i) in order.iter().enumerate() {
            if slot.abs_diff(i) > 16 || (slot > 0 && frames[i].time == frames[order[slot - 1]].time)
            {
                return Err(TIME);
            }
            ranks[i] = i32::try_from(slot)? - i32::try_from(i)?;
        }
        for (i, f) in frames.iter_mut().enumerate() {
            if f.data.is_empty() || f.data.len() > MAX_FRAME {
                return Err(Fault("size"));
            }
            if f.key && i > 0 {
                groups.push(start..i);
                start = i;
                size = 0;
            }
            size += f.data.len();
            payload += f.data.len();
            if size > MAX_GROUP || payload > LIMIT || i - start >= 1800 || groups.len() >= 900 {
                return Err(Fault("size"));
            }
            f.time = f.time.checked_sub(origin).ok_or(TIME)?;
            if lengths[i] == 0
                || lengths[i] > scale.saturating_mul(10)
                || (f.key && ranks[i] != 0)
                || i64::try_from(i)? + i64::from(ranks[i]) < i64::try_from(start)?
                || f.time < 0
            {
                return Err(TIME);
            }
            offsets.push(i32::try_from(f.time - i64::from(total)).map_err(|_| TIME)?);
            total = total.checked_add(lengths[i]).ok_or(TIME)?;
        }
        if frames[order[frames.len() - 1]].time >= i64::from(total)
            || u64::from(total) * 240 < frames.len() as u64 * u64::from(scale)
        {
            return Err(TIME);
        }
        groups.push(start..frames.len());
        Ok(Self {
            format,
            frames,
            scale,
            lengths,
            groups,
            sound: None,
            total,
            offsets,
            ranks,
        })
    }

    pub(super) fn codecs(&self) -> String {
        let mut name = self.format.mime();
        if self.sound.is_some() {
            name.push_str(",opus");
        }
        name
    }

    pub(super) fn duration(&self) -> u64 {
        (u64::from(self.total) * 90_000 + u64::from(self.scale) / 2) / u64::from(self.scale)
    }
}

impl Format {
    pub(super) fn h264(sps: &[u8], pps: &[u8]) -> Result<Self> {
        use h264_reader::{
            nal::sps::SeqParameterSet,
            rbsp::{BitReader, decode_nal},
        };
        if sps.len() < 4 || sps[0] & 0x9f != 7 || pps.len() < 2 || pps[0] & 0x9f != 8 {
            return Err(BAD);
        }
        let sps_len = u16::try_from(sps.len())?;
        let pps_len = u16::try_from(pps.len())?;
        let bits = decode_nal(sps).map_err(|_| BAD)?;
        let parsed = SeqParameterSet::from_bits(BitReader::new(bits.as_ref())).map_err(|_| BAD)?;
        let (width, height) = parsed.pixel_dimensions().map_err(|_| BAD)?;
        let mut config = vec![1, sps[1], sps[2], sps[3], 255, 225];
        config.extend(sps_len.to_be_bytes());
        config.extend(sps);
        config.push(1);
        config.extend(pps_len.to_be_bytes());
        config.extend(pps);
        Self::video(width.try_into()?, height.try_into()?, "h264", config)
    }

    fn video(width: u16, height: u16, codec: &'static str, config: Vec<u8>) -> Result<Self> {
        if width == 0
            || height == 0
            || width > 4096
            || height > 2160
            || width % 2 != 0
            || height % 2 != 0
        {
            return Err(Fault("dimensions"));
        }
        Ok(Self {
            width,
            height,
            codec,
            config,
            matrix: IDENTITY,
        })
    }

    pub(super) fn mime(&self) -> String {
        if self.codec == "h264" {
            format!(
                "avc1.{:02x}{:02x}{:02x}",
                self.config[1], self.config[2], self.config[3]
            )
        } else {
            let profile = self.config[1] & 31;
            let level = self.config[12];
            let tier = if self.config[1] & 32 != 0 { 'H' } else { 'L' };
            let compat = u32::from_be_bytes([
                self.config[2],
                self.config[3],
                self.config[4],
                self.config[5],
            ])
            .reverse_bits();
            let mut name = format!("hvc1.{profile}.{compat:X}.{tier}{level}");
            let mut flags = &self.config[6..12];
            while flags.last() == Some(&0) {
                flags = &flags[..flags.len() - 1];
            }
            for &b in flags {
                use std::fmt::Write;
                if write!(name, ".{b:X}").is_err() {
                    return String::new();
                }
            }
            name
        }
    }
}
