//! Video from a completed `HomeBase` 3 recording. The session owns device
//! binding, transport integrity and the transfer's completion signal.
use crate::invalid;
use std::io::{self, Write};

const HEADER: usize = 22;
const CHUNK: usize = 400_000;
/// Bound the original transfer, including headers. Apply while receiving too.
pub const MAX_BYTES: usize = 64 << 20;
const MAX_PICTURE: usize = 4 << 20;

pub(super) fn matches(channel: u8, path: &str) -> bool {
    let mut fields = path.splitn(7, '/');
    let ["", "zx", volume, camera, month, name, file] =
        std::array::from_fn(|_| fields.next().unwrap_or_default())
    else {
        return false;
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    (volume == "emmcdata"
        || volume
            .strip_prefix("hdd_data")
            .is_some_and(|n| (1..=2).contains(&n.len()) && digits(n)))
        && camera
            .strip_prefix("Camera")
            .is_some_and(|n| n.len() == 2 && digits(n) && n.parse() == Ok(channel))
        && name.len() == 14
        && digits(name)
        && month.len() == 6
        && name.starts_with(month)
        && file.strip_suffix(".zxvideo") == Some(name)
}

/// The codec identified by the parameter sets of the first picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// H.264 / AVC.
    H264,
    /// H.265 / HEVC.
    Hevc,
}

/// One original picture's offset and station-reported clock. The last
/// picture ends at the end of the recording's video bytes.
pub struct Picture {
    first_chunk: usize,
    /// Byte offset in the Annex B stream.
    pub offset: usize,
    /// Source milliseconds, with no claim about UTC or exposure time.
    pub stamp_ms: u64,
}

/// Original compressed pictures. No transcoding, frame interpolation or audio.
pub struct Recording<'a> {
    codec: Codec,
    frames: &'a [&'a [u8]],
    bytes: usize,
    pictures: Vec<Picture>,
}

impl Recording<'_> {
    /// Codec of the compressed video.
    #[must_use]
    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// Copy into contiguous Annex B bytes only if the consumer requires it.
    /// Recorder handoff writes directly from the original transfer.
    #[must_use]
    pub fn video(&self) -> Vec<u8> {
        let mut video = Vec::with_capacity(self.bytes);
        for frame in self.frames {
            video.extend_from_slice(&frame[HEADER..]);
        }
        video
    }

    /// Original sample boundaries and timestamps, including uneven sampling.
    #[must_use]
    pub fn pictures(&self) -> &[Picture] {
        &self.pictures
    }

    /// Write the existing recorder picture format, relative to the first
    /// picture. The caller must independently know the frame duration and
    /// select the corresponding H.264 or HEVC track. Never infer it from fps.
    ///
    /// # Errors
    /// Rejects unrepresentable timing before writing anything, or returns a
    /// write error. Retain the original recording if handoff fails.
    pub fn write_source(&self, mut out: impl Write, step90k: u32) -> io::Result<()> {
        // Only these two recorder rates can be expressed in integer milliseconds.
        let first = self.pictures[0].stamp_ms;
        if !matches!(step90k, 9000 | 3600)
            || self
                .pictures
                .iter()
                .enumerate()
                .any(|(i, p)| (p.stamp_ms - first) * 90 != i as u64 * u64::from(step90k))
        {
            return Err(invalid("recording does not match exact source cadence"));
        }
        out.write_all(&step90k.to_le_bytes())?;
        for (i, p) in self.pictures.iter().enumerate() {
            let (end, next_chunk) = self
                .pictures
                .get(i + 1)
                .map_or((self.bytes, self.frames.len()), |p| {
                    (p.offset, p.first_chunk)
                });
            let size = u32::try_from(end - p.offset).map_err(io::Error::other)?;
            out.write_all(&((p.stamp_ms - first) * 90).to_le_bytes())?;
            out.write_all(&size.to_le_bytes())?;
            for chunk in &self.frames[p.first_chunk..next_chunk] {
                out.write_all(&chunk[HEADER..])?;
            }
        }
        Ok(())
    }
}

fn codec(picture: &[u8]) -> io::Result<Codec> {
    for prefix in picture.windows(4).take(64) {
        if let [0, 0, 1, b] = prefix {
            if matches!((b >> 1) & 63, 32..=34) {
                return Ok(Codec::Hevc);
            }
            if matches!(b & 31, 7 | 8) {
                return Ok(Codec::H264);
            }
        }
    }
    Err(invalid("missing initial video parameters"))
}

/// Assemble clear video messages of one completed recording in arrival
/// order. Pass only original T8030 video frame bodies including their headers.
/// `expected` comes from the recording history, never from the transfer.
/// This is a structural check. Playback verification is still required.
///
/// # Errors
/// Rejects incomplete, out-of-order, unrecognizable or oversized transfers.
pub fn assemble<'a>(frames: &'a [&'a [u8]], expected: u32) -> io::Result<Recording<'a>> {
    let count = expected as usize;
    if count == 0 || count > frames.len() {
        return Err(invalid("incomplete recording"));
    }
    let mut total = 0;
    for frame in frames {
        if frame.len() <= HEADER || frame.len() > HEADER + CHUNK || frame.len() > MAX_BYTES - total
        {
            return Err(invalid("invalid recording size"));
        }
        total += frame.len();
    }
    let mut bytes = 0;
    let mut pictures: Vec<Picture> = Vec::with_capacity(count);
    let mut seq = 0_u16;
    let mut size = None;
    let mut split = false;
    for (index, frame) in frames.iter().enumerate() {
        let body = &frame[HEADER..];
        if u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize != body.len() {
            return Err(invalid("incomplete video message"));
        }
        let key = frame[4] & 1 != 0;
        let number = u16::from_le_bytes([frame[6], frame[7]]);
        let dimensions = &frame[10..14];
        let mut clock = [0; 8];
        clock[..6].copy_from_slice(&frame[14..20]);
        let stamp_ms = u64::from_le_bytes(clock);
        let start = body.starts_with(&[0, 0, 1]) || body.starts_with(&[0, 0, 0, 1]);
        if split {
            let open = &pictures[pictures.len() - 1];
            if start
                || seq != number
                || !(open.stamp_ms..=open.stamp_ms + 100).contains(&stamp_ms)
                || bytes - open.offset + body.len() > MAX_PICTURE
            {
                return Err(invalid("broken split picture"));
            }
        } else {
            if !start || (pictures.is_empty() && !key) || pictures.len() == count {
                return Err(invalid("unexpected video picture"));
            }
            // The station can restart numbering at an independent resolution change.
            let known_size = dimensions[..2] != [0, 0] && dimensions[2..] != [0, 0];
            let reset = key && known_size && size.is_some_and(|s| s != dimensions);
            if let Some(last) = pictures.last()
                && (stamp_ms <= last.stamp_ms || (!reset && number != seq.wrapping_add(1)))
            {
                return Err(invalid("missing or reordered picture"));
            }
            if known_size {
                size = Some(dimensions);
            }
            seq = number;
            pictures.push(Picture {
                first_chunk: index,
                offset: bytes,
                stamp_ms,
            });
        }
        bytes += body.len();
        split = body.len() == CHUNK;
    }
    if split || pictures.len() != count {
        return Err(invalid("incomplete recording"));
    }
    Ok(Recording {
        codec: codec(&frames[0][HEADER..])?,
        frames,
        bytes,
        pictures,
    })
}
