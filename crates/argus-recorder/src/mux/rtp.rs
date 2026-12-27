//! RFC 4571 framing of one negotiated, ordered RFC 6184 video track.
use super::{MAX_PICTURE, invalid};
use std::io::{self, BufRead};

pub(in crate::mux) struct Receiver {
    ssrc: u32,
    payload: u8,
    seq: u16,
    timestamp: u32,
    pts: i64,
    started: bool,
    packet: Vec<u8>,
    pub(super) headers: Vec<u8>,
}

impl Receiver {
    pub(in crate::mux) fn new(
        ssrc: u32,
        payload: u8,
        seq: u16,
        timestamp: u32,
        start: i64,
    ) -> Self {
        Self {
            ssrc,
            payload,
            seq,
            timestamp,
            pts: start,
            started: false,
            packet: Vec::new(),
            headers: Vec::new(),
        }
    }

    pub(in crate::mux) fn next(
        &mut self,
        input: &mut impl BufRead,
        frame: &mut Vec<u8>,
    ) -> io::Result<Option<i64>> {
        frame.clear();
        let mut fragment = None;
        let mut damaged = false;
        let mut need_pair = false;
        let mut missing = 0u16;
        while !input.fill_buf()?.is_empty() {
            let mut size = [0; 2];
            input.read_exact(&mut size)?;
            let len = usize::from(u16::from_be_bytes(size));
            if len == 0 {
                continue;
            }
            if self.packet.len() < len {
                self.packet.resize(len, 0);
            }
            let packet = &mut self.packet[..len];
            input.read_exact(packet)?;
            let Some(header) = packet.first_chunk::<12>() else {
                return Err(invalid("short RTP header"));
            };
            if header[0] >> 6 != 2
                || header[1] & 127 != self.payload
                || header[8..] != self.ssrc.to_be_bytes()
            {
                return Err(invalid("unexpected RTP track"));
            }
            let seq = u16::from_be_bytes([header[2], header[3]]);
            let timestamp = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
            let delta = timestamp.wrapping_sub(self.timestamp).cast_signed();
            let skipped = seq.wrapping_sub(self.seq);
            if skipped.cast_signed() < 0 {
                if self.started && delta == 0 {
                    // On this ordered track, only copies within the same
                    // picture can be ignored without hiding a reset.
                    continue;
                }
                return Err(invalid("RTP sequence reset"));
            }
            missing = missing.saturating_add(skipped);
            self.seq = seq.wrapping_add(1);
            let data = payload(packet, header[0])?;
            let marker = header[1] & 128 != 0;
            // Padding-only traffic uses sequence numbers but has no picture clock.
            if data.is_empty() && header[0] & 32 != 0 && !marker {
                continue;
            }
            if delta < 0 || (delta == 0 && self.started && frame.is_empty() && !damaged) {
                return Err(invalid("RTP clock reset or repeated picture"));
            }
            if delta > 0 {
                // A sender may supply SPS/PPS only once. Keep the complete
                // configuration preceding a dropped picture, never its slices.
                if let Some(sets) = parameter_sets(frame, fragment.is_none(), false) {
                    self.headers.clear();
                    self.headers.extend_from_slice(sets);
                }
                if !frame.is_empty() && !damaged {
                    eprintln!("event=rtp_loss reason=missing_marker");
                    // An open FU-A still needs an end. Exactly one missing
                    // packet must belong to it, leaving the next AU intact.
                    if fragment.is_some() && missing == 1 {
                        missing = 0;
                    }
                }
                self.pts = self
                    .pts
                    .checked_add(i64::from(delta))
                    .ok_or_else(|| invalid("RTP clock overflow"))?;
                self.timestamp = timestamp;
                frame.clear();
                fragment = None;
                damaged = false;
                need_pair = false;
            }
            self.started = true;
            // Never append past a hole in a fragmented parameter set.
            damaged |= missing != 0 && delta == 0 && !frame.is_empty();
            if !damaged && (!append(data, frame, &mut fragment) || (marker && fragment.is_some())) {
                eprintln!("event=rtp_loss reason=invalid_payload");
                damaged = true;
            }
            if missing != 0 {
                eprintln!("event=rtp_loss reason=sequence_gap missing={missing}");
                // AUD or fresh SPS/PPS on a new timestamp precede all
                // slices. An IDR slice alone might follow a lost first slice.
                match frame.get(4).map(|header| header & 31) {
                    Some(9) => {}
                    Some(7) => need_pair = true,
                    _ => damaged = true,
                }
                missing = 0;
            }
            if !damaged && marker {
                if need_pair && parameter_sets(frame, true, true).is_none() {
                    damaged = true;
                    continue;
                }
                return Ok(Some(self.pts));
            }
        }
        if !frame.is_empty() || damaged || missing != 0 {
            return Err(invalid("incomplete RTP picture"));
        }
        Ok(None)
    }
}

// An encoder can update the PPS alone. A complete update still applies
// when a later slice is lost. Proving a fresh start after a sequence
// gap is stricter and requires both sets in order.
fn parameter_sets(mut frame: &[u8], last_complete: bool, require_pair: bool) -> Option<&[u8]> {
    let end = |data: &[u8]| {
        data.get(5..)?
            .windows(4)
            .position(|s| s == [0, 0, 0, 1])
            .map(|n| n + 5)
            .or_else(|| last_complete.then_some(data.len()))
    };
    if frame.get(4)? & 31 == 9 {
        frame = &frame[end(frame)?..];
    }
    let first = frame.get(4)? & 31;
    if !matches!(first, 7 | 8) {
        return None;
    }
    let len = end(frame)?;
    if first == 7 && frame.get(len + 4).is_some_and(|h| h & 31 == 8) {
        return Some(&frame[..len + end(&frame[len..])?]);
    }
    (!require_pair).then_some(&frame[..len])
}

fn payload(packet: &[u8], flags: u8) -> io::Result<&[u8]> {
    let mut start = 12 + 4 * usize::from(flags & 15);
    if flags & 16 != 0 {
        let Some(&[_, _, hi, lo]) = packet.get(start..start + 4) else {
            return Err(invalid("short RTP extension"));
        };
        start += 4 + 4 * usize::from(u16::from_be_bytes([hi, lo]));
    }
    let mut end = packet.len();
    if flags & 32 != 0 {
        let count = usize::from(packet[end - 1]);
        if count == 0 || count > end {
            return Err(invalid("invalid RTP padding"));
        }
        end -= count;
    }
    packet
        .get(start..end)
        .ok_or_else(|| invalid("invalid RTP payload length"))
}

fn nal(frame: &mut Vec<u8>, data: &[u8]) -> bool {
    if data.is_empty()
        || data[0] & 128 != 0
        || !(1..=23).contains(&(data[0] & 31))
        || frame.len() + 4 + data.len() > MAX_PICTURE
    {
        return false;
    }
    frame.extend_from_slice(&[0, 0, 0, 1]);
    frame.extend_from_slice(data);
    true
}

fn append(data: &[u8], frame: &mut Vec<u8>, fragment: &mut Option<u8>) -> bool {
    let Some((&head, body)) = data.split_first() else {
        return false;
    };
    if head & 128 != 0 || (fragment.is_some() && head & 31 != 28) {
        return false;
    }
    match head & 31 {
        24 if !body.is_empty() => {
            let mut rest = body;
            while !rest.is_empty() {
                let &[hi, lo, ref bytes @ ..] = rest else {
                    return false;
                };
                let Some((unit, tail)) =
                    bytes.split_at_checked(usize::from(u16::from_be_bytes([hi, lo])))
                else {
                    return false;
                };
                if !nal(frame, unit) {
                    return false;
                }
                rest = tail;
            }
            true
        }
        28 => {
            let Some((&flags, bytes)) = body.split_first() else {
                return false;
            };
            let header = (head & 0xe0) | (flags & 31);
            if flags & 128 != 0 {
                if flags & 64 != 0 || fragment.is_some() || !nal(frame, &[header]) {
                    return false;
                }
                *fragment = Some(header);
            } else if *fragment != Some(header) {
                return false;
            }
            if flags & 64 != 0 {
                *fragment = None;
            }
            if frame.len() + bytes.len() > MAX_PICTURE {
                return false;
            }
            frame.extend_from_slice(bytes);
            true
        }
        _ => nal(frame, data),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    fn packet(seq: u16, time: u32, marker: bool, payload: &[u8]) -> io::Result<Vec<u8>> {
        let mut packet = vec![0, 0, 128, if marker { 224 } else { 96 }];
        packet.extend(seq.to_be_bytes());
        packet.extend(time.to_be_bytes());
        packet.extend(7_u32.to_be_bytes());
        packet.extend(payload);
        let len = u16::try_from(packet.len() - 2).map_err(io::Error::other)?;
        packet[..2].copy_from_slice(&len.to_be_bytes());
        Ok(packet)
    }

    #[test]
    fn header_extensions_duplicates_and_padding_never_reach_the_picture() -> io::Result<()> {
        let mut first = packet(
            1,
            0,
            false,
            &[
                0, 0, 0, 8, // CSRC
                0xbe, 0xde, 0, 1, 0x10, 9, 0, 0, // one extension word
                0x7c, 0x85, 17, 18, // FU-A start
                0, 0, 3, // RTP padding
            ],
        )?;
        first[2] = 0xb1;
        let mut padding = packet(2, u32::MAX, false, &[0, 2])?;
        padding[2] = 0xa0;
        let packets = [
            first.clone(),
            first,
            vec![0, 0],
            padding,
            packet(3, 0, true, &[0x7c, 0x45, 19])?,
        ]
        .concat();
        let mut input = BufReader::with_capacity(3, packets.as_slice());
        let mut rx = Receiver::new(7, 96, 1, 0, 23);
        let mut frame = Vec::new();
        assert_eq!(rx.next(&mut input, &mut frame)?, Some(23));
        assert_eq!(frame, [0, 0, 0, 1, 0x65, 17, 18, 19]);
        assert_eq!(rx.next(&mut input, &mut frame)?, None);
        Ok(())
    }

    #[test]
    fn missing_fragment_end_does_not_hide_the_following_idr() -> io::Result<()> {
        let wire = [
            packet(9, 7, false, &[0x7c, 0x81, 4])?,
            packet(11, 6007, true, &[0x65, 5])?,
        ]
        .concat();
        let mut rx = Receiver::new(7, 96, 9, 7, 90);
        let mut frame = Vec::new();
        assert_eq!(rx.next(&mut wire.as_slice(), &mut frame)?, Some(6090));
        assert_eq!(frame, [0, 0, 0, 1, 0x65, 5]);
        Ok(())
    }

    #[test]
    fn camera_restart_or_track_change_requires_a_new_clock_anchor() -> io::Result<()> {
        let first = packet(180, 42000, true, &[0x65, 0x88])?;
        let mut switched = packet(181, 48000, true, &[0x65, 0x88])?;
        switched[13] = 8; // Different SSRC.
        for next in [packet(0, 0, true, &[0x65, 0x88])?, switched] {
            let wire = [first.clone(), next].concat();
            let mut input = wire.as_slice();
            let mut rx = Receiver::new(7, 96, 180, 42000, 0);
            let mut frame = Vec::new();
            assert_eq!(rx.next(&mut input, &mut frame)?, Some(0));
            let result = rx.next(&mut input, &mut frame);
            assert_eq!(
                result.map_err(|e| e.kind()),
                Err(io::ErrorKind::InvalidData)
            );
        }
        Ok(())
    }

    #[test]
    fn delimiter_proves_a_new_picture_after_loss_but_an_idr_slice_alone_cannot() -> io::Result<()> {
        let wire = [
            packet(1, 0, true, &[0x65, 0x88])?,
            // Loss after a delimiter still damages this picture.
            packet(2, 6000, false, &[9, 0x10])?,
            packet(4, 6000, true, &[0x65, 0x18])?,
            // A preceding slice may be missing from this IDR.
            packet(6, 18000, true, &[0x65, 0x18])?,
            // STAP-A starts with an access-unit delimiter, then an IDR.
            packet(8, 30000, true, &[0x78, 0, 2, 9, 0x10, 0, 2, 0x65, 0x88])?,
        ]
        .concat();
        let mut input = wire.as_slice();
        let mut rx = Receiver::new(7, 96, 1, 0, 0);
        let mut frame = Vec::new();
        assert_eq!(rx.next(&mut input, &mut frame)?, Some(0));
        assert_eq!(rx.next(&mut input, &mut frame)?, Some(30000));
        assert_eq!(frame, [0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1, 0x65, 0x88]);
        Ok(())
    }

    #[test]
    fn startup_loss_can_precede_a_complete_pair_but_cannot_split_it() -> io::Result<()> {
        let wire = [
            // Missing packet 1, then an entire parameter pair before the first slice.
            packet(2, 0, false, &[0x67, 1])?,
            packet(3, 0, false, &[0x68, 2])?,
            packet(4, 0, true, &[0x65, 3])?,
            // Lose part of a fragmented PPS. Its tail cannot complete that pair.
            packet(5, 6000, false, &[0x67, 4])?,
            packet(6, 6000, false, &[0x7c, 0x88, 5])?,
            packet(8, 6000, false, &[0x7c, 0x48, 7])?,
            packet(9, 6000, true, &[0x65, 8])?,
            packet(10, 12000, true, &[0x65, 9])?,
        ]
        .concat();
        let mut input = wire.as_slice();
        let mut rx = Receiver::new(7, 96, 1, 0, 0);
        let mut frame = Vec::new();
        assert_eq!(rx.next(&mut input, &mut frame)?, Some(0));
        assert_eq!(
            frame,
            [
                0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 3
            ]
        );
        assert_eq!(rx.next(&mut input, &mut frame)?, Some(12000));
        assert_eq!(frame, [0, 0, 0, 1, 0x65, 9]);
        assert_eq!(rx.headers, []);
        Ok(())
    }

    #[test]
    fn incomplete_packet_or_nal_cannot_finish_a_picture() -> io::Result<()> {
        use io::ErrorKind::{InvalidData, UnexpectedEof};
        let mut truncated = packet(1, 0, true, &[0x65, 1, 2])?;
        truncated.truncate(truncated.len() - 1);
        let mismatch = [
            packet(1, 0, false, &[0x7c, 0x85, 2])?,
            packet(2, 0, true, &[0x7c, 0x41, 3])?,
        ]
        .concat();
        for (packet, kind) in [
            (truncated, UnexpectedEof),
            (mismatch, InvalidData),
            (packet(1, 0, true, &[0x7c, 0x85, 2])?, InvalidData),
            (packet(1, 0, true, &[0x7c, 0x45, 2])?, InvalidData),
            (packet(1, 0, true, &[0x78, 0, 3, 0x65, 2])?, InvalidData),
            (packet(1, 0, false, &[0x65, 1, 2])?, InvalidData),
        ] {
            let mut rx = Receiver::new(7, 96, 1, 0, 0);
            let result = rx.next(&mut packet.as_slice(), &mut Vec::new());
            assert_eq!(result.map_err(|e| e.kind()), Err(kind));
        }
        Ok(())
    }
}
