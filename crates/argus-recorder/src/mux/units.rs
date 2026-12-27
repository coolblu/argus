//! A local receiver can supply complete pictures or the original ordered
//! video packets. Both preserve boundaries lost in an unsized video PES.
use super::{MAX_PICTURE, Movie, Target, invalid, output, rtp};
use av::format::context::StreamIo;
use av::{Packet, Rational, codec, format};
use ffmpeg_next as av;
use std::io::{self, BufRead, BufReader, Cursor, Read};

fn take<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn receiver(input: &mut impl Read) -> io::Result<rtp::Receiver> {
    let ssrc = u32::from_le_bytes(take(input)?);
    let timestamp = u32::from_le_bytes(take(input)?);
    let [payload] = take(input)?;
    let seq = u16::from_le_bytes(take(input)?);
    let start = i64::from_le_bytes(take(input)?);
    if !(96..=127).contains(&payload) || start < 0 {
        return Err(invalid("invalid RTP session"));
    }
    Ok(rtp::Receiver::new(ssrc, payload, seq, timestamp, start))
}

fn picture(input: &mut impl Read) -> io::Result<(i64, Packet)> {
    let pts = i64::from_le_bytes(take(input)?);
    let size = u32::from_le_bytes(take(input)?) as usize;
    if pts < 0 || !(1..=MAX_PICTURE).contains(&size) {
        return Err(invalid("invalid picture header"));
    }
    let mut packet = Packet::new(size);
    input.read_exact(
        packet
            .data_mut()
            .ok_or_else(|| invalid("missing packet buffer"))?,
    )?;
    Ok((pts, packet))
}

// Keep the current parameter sets for this one track. Even a PPS-only
// change can give the wrong pixels in a later standalone MP4 fragment
// without a decoder error. Never reuse an initialization across that change.
#[derive(Default)]
struct Config {
    sets: [Vec<u8>; 3],
    params: Option<codec::Parameters>,
}

impl Config {
    // Stop at the first slice so ordinary pictures cost only a prefix scan.
    fn inspect(&mut self, mut bytes: &[u8], hevc: bool) -> Option<bool> {
        let start = |data: &[u8]| data.windows(3).position(|s| s == [0, 0, 1]);
        bytes = &bytes[start(bytes)? + 3..];
        while let Some(&header) = bytes.first() {
            let kind = if hevc {
                (header >> 1) & 63
            } else {
                header & 31
            };
            let slot = match (hevc, kind) {
                (true, 32) => Some(0),
                (true, 33) | (false, 7) => Some(1),
                (true, 34) | (false, 8) => Some(2),
                // IDR or HEVC clean random access, in decoding order only.
                (true, 19..=21) | (false, 5) => return Some(true),
                (true, 0..=31) | (false, 1..=4) => return Some(false),
                _ => None,
            };
            let next = start(bytes);
            if let Some(i) = slot {
                let nal = &bytes[..next.unwrap_or(bytes.len())];
                let nal = nal.strip_suffix(&[0]).unwrap_or(nal);
                if self.sets[i] != nal {
                    self.sets[i].clear();
                    self.sets[i].extend_from_slice(nal);
                    self.params = None;
                }
            }
            bytes = &bytes[next? + 3..];
        }
        None
    }

    fn complete(&self, hevc: bool) -> bool {
        (!hevc || !self.sets[0].is_empty()) && !self.sets[1].is_empty() && !self.sets[2].is_empty()
    }

    fn parameters(&mut self, data: &[u8], hevc: bool) -> io::Result<codec::Parameters> {
        if let Some(known) = &self.params {
            return Ok(known.clone());
        }
        let mut sample = Vec::with_capacity(data.len() + 256);
        for nal in &self.sets {
            if !nal.is_empty() {
                sample.extend_from_slice(&[0, 0, 0, 1]);
                sample.extend_from_slice(nal);
            }
        }
        sample.extend_from_slice(data);
        let stream = StreamIo::from_read(Cursor::new(sample))?;
        let mut options = av::Dictionary::new();
        options.set("format_whitelist", if hevc { "hevc" } else { "h264" });
        options.set("protocol_whitelist", "pipe");
        let name = if hevc { "first.hevc" } else { "first.h264" };
        let input = format::input_from_stream(stream, Some(name), Some(options))?;
        let video = input.stream(0).ok_or_else(|| invalid("missing video"))?;
        let params = video.parameters().clone();
        self.params = Some(params.clone());
        Ok(params)
    }
}

pub(super) fn record(format: &str, offset: i64) -> io::Result<()> {
    let mut input = BufReader::with_capacity(32 * 1024, io::stdin().lock());
    let step = u32::from_le_bytes(take(&mut input)?);
    if !crate::media::supported_step(step.into()) {
        return Err(invalid("unsupported picture cadence"));
    }
    let mut track = match format {
        "h264" | "hevc" => None,
        "rtp_h264" => Some(receiver(&mut input)?),
        _ => return Err(invalid("unknown picture format")),
    };
    let hevc = format == "hevc";
    let mut frame = Vec::new();
    let mut config = Config::default();
    let mut movie: Option<Movie> = None;
    let rate = Rational(90_000, i32::try_from(step).map_err(io::Error::other)?);
    let step = i64::from(step);
    let mut expected = None;
    let result = (|| {
        while !input.fill_buf()?.is_empty() {
            let (pts, mut packet) = if let Some(rtp) = &mut track {
                let Some(pts) = rtp.next(&mut input, &mut frame)? else {
                    break;
                };
                (pts, Packet::copy(&frame))
            } else {
                picture(&mut input)?
            };
            let time = offset
                .checked_add(pts)
                .ok_or_else(|| invalid("clock overflow"))?;
            if expected.is_some_and(|next| time < next) {
                return Err(invalid("overlapping picture timestamps"));
            }
            if let Some(next) = expected
                && next != time
                && let Some(prior) = movie.take()
            {
                // MP4 infers the previous duration from the next DTS.
                // Finish it first or the last sample would span the outage.
                prior.close()?;
                eprintln!("event=source_gap start90k={next} received90k={time}");
            }
            let data = packet.data().ok_or_else(|| invalid("missing packet"))?;
            if let Some(rtp) = &mut track
                && !rtp.headers.is_empty()
            {
                if config.inspect(&rtp.headers, false).is_some() {
                    return Err(invalid("slice in RTP parameter sets"));
                }
                rtp.headers.clear();
            }
            let key = config
                .inspect(data, hevc)
                .ok_or_else(|| invalid("missing Annex B picture"))?;
            if config.params.is_none()
                && let Some(prior) = movie.take()
            {
                prior.close()?;
                eprintln!("event=source_config_change at90k={time}");
            }
            if key && config.complete(hevc) {
                if movie.is_none() {
                    movie = Some(output(
                        config.parameters(data, hevc)?,
                        rate,
                        rate,
                        &Target::Archive,
                        0,
                    )?);
                    if expected.is_some() {
                        eprintln!("event=source_resume start90k={time}");
                    }
                }
                packet.set_flags(av::packet::Flags::KEY);
            } else if expected.is_none() {
                eprintln!("event=source_wait reason=need_keyframe start90k={time}");
            }
            expected = Some(
                time.checked_add(step)
                    .ok_or_else(|| invalid("clock overflow"))?,
            );
            if let Some(current) = &mut movie {
                packet.set_pts(Some(time));
                packet.set_dts(Some(time));
                packet.set_duration(step);
                packet.write_interleaved(&mut current.out)?;
            }
        }
        Ok(())
    })();
    // An interrupted read invalidates only the picture being assembled.
    if let Some(current) = movie {
        current.close()?;
    }
    result
}
