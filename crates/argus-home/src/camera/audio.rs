use crate::{
    fault::{Fault, Result},
    media::sound::{self, Sound},
};
use axum::body::Bytes;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    pub(super) time: i64,
    pub(super) arrived: Instant,
    pub(super) sender: Option<i64>,
}

struct Sample {
    at: i64,
    ticks: u32,
    data: Bytes,
}

pub(super) const MAX_WAIT_MS: u64 = 220;
const MAX_SLEW_PPM: i64 = 1_000;

#[derive(Clone, Copy, Default)]
pub(super) struct Coverage {
    pub(super) used: u64,
    pub(super) gap: u64,
    pub(super) late: u64,
    pub(super) skew: u64,
}

#[derive(Default)]
pub(super) struct Audio {
    pub(super) coverage: Coverage,
    received_until: Option<i64>,
    played_until: Option<i64>,
    last_mapping: Option<(i64, i64)>,
    video: Option<Anchor>,
    video_origin_fixed: bool,
    clock: Option<Anchor>,
    first: Option<(i64, i64)>,
    written: i64,
    queue: VecDeque<Sample>,
    bytes: usize,
}

fn at_rate(time: i64) -> i64 {
    time.saturating_mul(8) / 15
}

fn tail_limit(ticks: u32) -> u32 {
    ticks + ticks / 2
}

fn delta(a: Instant, b: Instant) -> i64 {
    let ticks = |d: std::time::Duration| {
        i64::try_from(d.as_micros().min(60_000_000) * 48 / 1000).unwrap_or(0)
    };
    ticks(a.saturating_duration_since(b)) - ticks(b.saturating_duration_since(a))
}

impl Audio {
    pub(super) fn video(&mut self, stamp: Anchor) {
        let origin = self.video.get_or_insert(stamp);
        if !self.video_origin_fixed
            && let Some(packet) = self.queue.back()
            && stamp.time > origin.time
            && stamp.arrived > origin.arrived
            && let Some(earlier) = stamp.arrived.checked_sub(Duration::from_micros(
                stamp.time.abs_diff(origin.time).saturating_mul(1_000_000) / 90_000,
            ))
            && origin.arrived.saturating_duration_since(earlier)
                > Duration::from_millis(MAX_WAIT_MS)
                    + Duration::from_micros(
                        u64::from(tail_limit(packet.ticks)) * 1_000_000 / 48_000,
                    )
        {
            origin.arrived = earlier;
        }
        if let Some(sender) = stamp.sender {
            origin.sender = sender.checked_sub(at_rate(stamp.time.saturating_sub(origin.time)));
        }
    }

    pub(super) fn packet(&mut self, stamp: Anchor, data: &[u8]) -> Result<()> {
        let ticks = sound::duration(data)?;
        if self
            .queue
            .back()
            .is_some_and(|p| stamp.time < p.at.saturating_add(i64::from(p.ticks)))
        {
            return Err(Fault("timing"));
        }
        let origin = self.clock.get_or_insert(stamp);
        if let Some(sender) = stamp.sender {
            origin.sender = sender.checked_sub(stamp.time.saturating_sub(origin.time));
        }
        while self.queue.len() >= 4800 || self.bytes + data.len() > 2 * 1024 * 1024 {
            self.pop().ok_or(Fault("size"))?;
        }
        let end = stamp.time.saturating_add(i64::from(ticks));
        if let Some(last) = self.received_until
            && stamp.time > last
        {
            self.coverage.gap = self.coverage.gap.saturating_add(stamp.time.abs_diff(last));
        }
        self.received_until = Some(end.max(self.received_until.unwrap_or(end)));
        if self
            .played_until
            .is_some_and(|t| stamp.time.saturating_add(i64::from(ticks / 2)) < t)
        {
            self.coverage.late += u64::from(ticks);
        }
        self.bytes += data.len();
        self.queue.push_back(Sample {
            at: stamp.time,
            ticks,
            data: Bytes::copy_from_slice(data),
        });
        Ok(())
    }

    fn pop(&mut self) -> Option<Sample> {
        let p = self.queue.pop_front()?;
        self.bytes -= p.data.len();
        Some(p)
    }

    fn correction(&self) -> Option<i64> {
        let (v, a) = (self.video?, self.clock?);
        v.sender?
            .checked_sub(a.sender?)?
            .checked_sub(delta(v.arrived, a.arrived))
    }

    fn position(&self, time: i64) -> Option<i64> {
        let (v, a) = (self.video?, self.clock?);
        let ticks = at_rate(time.checked_sub(v.time)?);
        let base = a
            .time
            .checked_add(delta(v.arrived, a.arrived))?
            .checked_add(ticks)?;
        let correction = self
            .correction()
            .filter(|n| n.unsigned_abs() <= MAX_WAIT_MS * 48);
        let Some((previous, position)) = self.last_mapping else {
            return base.checked_add(correction.unwrap_or(0));
        };
        let elapsed = ticks.checked_sub(at_rate(previous.checked_sub(v.time)?))?;
        let steady = position.checked_add(elapsed)?;
        let Some(shift) = correction else {
            return Some(steady);
        };
        let limit = elapsed.max(0).saturating_mul(MAX_SLEW_PPM) / 1_000_000;
        Some(
            base.checked_add(shift)?
                .clamp(steady.saturating_sub(limit), steady.saturating_add(limit)),
        )
    }

    pub(super) fn reset_video(&mut self) {
        self.discontinuity();
        self.video = None;
        self.video_origin_fixed = false;
    }

    pub(super) fn discontinuity(&mut self) {
        self.played_until = None;
        self.last_mapping = None;
        self.first = None;
        self.written = 0;
    }

    pub(super) fn awaiting_packet(&self, time: i64) -> bool {
        let (Some((first, origin)), Some(through)) = (self.first, self.received_until) else {
            return false;
        };
        let target = origin.saturating_add(at_rate(time.saturating_sub(first)));
        let half = self.queue.back().map_or(0, |p| i64::from(p.ticks / 2));
        let missing = target.saturating_sub(through);
        missing > half && missing.unsigned_abs() <= MAX_WAIT_MS * 48
    }

    pub(super) fn has_clock(&self) -> bool {
        self.clock.is_some() && self.video.is_some()
    }

    fn clock_at(&self, time: i64) -> Option<i64> {
        self.first
            .map(|(first, origin)| origin.saturating_add(at_rate(time.saturating_sub(first))))
            .or_else(|| self.position(time))
    }

    pub(super) fn spans(&self, first: i64, cut: i64, last: i64) -> bool {
        let (Some(start), Some(boundary), Some(end)) = (
            self.clock_at(first),
            self.clock_at(cut),
            self.clock_at(last),
        ) else {
            return false;
        };
        let mut before = false;
        for packet in &self.queue {
            let center = packet.at.saturating_add(i64::from(packet.ticks / 2));
            if center >= boundary {
                return before && center <= end;
            }
            before |= center >= start;
        }
        false
    }

    pub(super) fn available_after(&self, time: i64, limit: i64) -> u32 {
        let Some(start) = self.clock_at(time) else {
            return 0;
        };
        let end = start.saturating_add(at_rate(limit.saturating_sub(time)));
        let Some(last) = self.queue.iter().rev().find(|p| {
            let center = p.at.saturating_add(i64::from(p.ticks / 2));
            (start..end).contains(&center)
        }) else {
            return 0;
        };
        let through = last.at.saturating_add(i64::from(last.ticks)).min(end);
        u32::try_from(through.saturating_sub(start).saturating_mul(15) / 8).unwrap_or_default()
    }

    pub(super) fn covers(&self, time: i64) -> bool {
        self.position(time)
            .zip(self.queue.back())
            .is_some_and(|(estimate, last)| {
                let end = self.first.map_or(estimate, |(first, origin)| {
                    estimate.max(origin.saturating_add(at_rate(time.saturating_sub(first))))
                });
                last.at.saturating_add(i64::from(last.ticks)) >= end
            })
    }

    pub(super) fn take(&mut self, time: i64, length: u64) -> Result<Option<Sound>> {
        let Some(start) = self.position(time) else {
            return Ok(None);
        };
        self.last_mapping = Some((time, start));
        let (first, origin) = *self.first.get_or_insert_with(|| {
            let origin = self
                .queue
                .iter()
                .find(|p| p.at.saturating_add(i64::from(p.ticks / 2)) >= start)
                .filter(|p| p.at.abs_diff(start) <= u64::from(p.ticks / 2))
                .map_or(start, |p| p.at);
            (time, origin)
        });
        let goal = at_rate(
            time.checked_sub(first)
                .and_then(|v| v.checked_add(i64::try_from(length).ok()?))
                .ok_or(Fault("timing"))?,
        );
        let start_cursor = origin.saturating_add(self.written);
        let mut cursor = start_cursor;
        let units = length.checked_mul(8).ok_or(Fault("timing"))?;
        let tolerance = i64::from(sound::MAX_PACKET_TICKS);
        let min_ticks = i64::try_from(units.div_ceil(15))? - tolerance;
        let max_end = start_cursor.saturating_add(i64::try_from(units / 15)? + tolerance);
        let end = origin.saturating_add(goal);
        self.played_until = Some(end);
        if let Some(shift) = self.correction() {
            self.coverage.skew = self.coverage.skew.max(shift.unsigned_abs());
        }
        let mut audio = Sound::default();
        while let Some(next) = self.queue.front() {
            let mid = next.at.saturating_add(i64::from(next.ticks / 2));
            let presented = next.at.max(cursor);
            if presented.saturating_add(i64::from(next.ticks / 2)) >= end
                || presented.saturating_add(i64::from(next.ticks)) > max_end
            {
                break;
            }
            let sample = self.pop().ok_or(Fault("timing"))?;
            if mid < cursor {
                continue;
            }
            cursor += silence(&mut audio, sample.at.saturating_sub(cursor))?;
            audio.push(sample.data, sample.ticks)?;
            self.coverage.used += u64::from(sample.ticks);
            cursor = cursor.saturating_add(i64::from(sample.ticks));
        }
        if audio.packets.is_empty() {
            self.discontinuity();
            return Ok(None);
        }
        let remaining = end.saturating_sub(cursor);
        let last_packet = audio.lengths.last().copied().unwrap_or_default();
        let audio_end = end.min(max_end);
        if let Some(next) = self.queue.front() {
            silence(&mut audio, audio_end.min(next.at).saturating_sub(cursor))?;
        } else if remaining > i64::from(tail_limit(last_packet))
            || cursor.saturating_sub(start_cursor) < min_ticks
        {
            silence(&mut audio, audio_end.saturating_sub(cursor))?;
        }
        self.video_origin_fixed = true;
        self.written += i64::from(audio.ticks());
        Ok(Some(audio))
    }
}

pub(super) fn quiet(length: u32) -> Result<Sound> {
    let mut sound = Sound::default();
    silence(&mut sound, at_rate(i64::from(length)).max(120))?;
    Ok(sound)
}

fn silence(sound: &mut Sound, gap: i64) -> Result<i64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_recovery_keeps_the_established_sound_origin_until_the_video_clock_resets() -> Result<()>
    {
        let now = Instant::now();
        for delay in [0, 251, 750, 1405, 1999] {
            let stamp = |time, ms| Anchor {
                time,
                arrived: now + Duration::from_millis(ms),
                sender: None,
            };
            let mut audio = Audio::default();
            audio.video(stamp(0, delay));
            for n in 0..=200_u8 {
                audio.packet(
                    stamp(i64::from(n) * 960, delay.max(u64::from(n) * 20)),
                    &[0xf8, n],
                )?;
                if n == 99 {
                    let start = audio.take(0, 180_000)?.ok_or(Fault("audio"))?;
                    assert_eq!(start.ticks(), 96_000);
                    audio.discontinuity();
                }
                if n == 100 {
                    audio.video(stamp(180_000, 2_000));
                }
            }
            let recovered = audio.take(180_000, 180_000)?.ok_or(Fault("audio"))?;
            assert_eq!(recovered.ticks(), 96_000);
            assert_eq!(
                recovered.packets.iter().map(|p| p[1]).collect::<Vec<_>>(),
                (100..200).collect::<Vec<u8>>(),
                "delay={delay}"
            );
            assert_eq!(audio.coverage.used, 192_000);
            audio.reset_video();
            audio.video(stamp(0, delay + 5_405));
            audio.video(stamp(180_000, delay + 6_000));
            let aligned = audio.take(0, 1_800)?.ok_or(Fault("audio"))?;
            assert_eq!(aligned.packets[0].as_ref(), &[0xf8, 200]);
        }
        Ok(())
    }

    #[test]
    fn a_new_timeline_does_not_count_late_sound_from_the_old_cursor() -> Result<()> {
        let now = Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        let mut audio = Audio::default();
        audio.video(stamp(0));
        audio.packet(stamp(0), &[0xf8, 1])?;
        assert!(audio.take(0, 18_000)?.is_some());
        audio.discontinuity();
        audio.packet(stamp(960), &[0xf8, 2])?;
        assert_eq!(audio.coverage.late, 0);
        assert_eq!(audio.coverage.gap, 0);
        Ok(())
    }

    #[test]
    fn independent_rtp_clocks_keep_gaps_and_discard_pre_roll() -> Result<()> {
        let mut audio = Audio::default();
        let now = Instant::now();
        audio.video(Anchor {
            time: 555_000,
            arrived: now,
            sender: Some(48_000),
        });
        for n in [-1, 0, 1, 3, 4, 5] {
            let stamp = Anchor {
                time: 3_900_000_000 + 960 * n,
                arrived: now + Duration::from_millis(70),
                sender: Some(48_000 + 960 * n),
            };
            audio.packet(stamp, &[0xf8, u8::try_from(10 + n)?])?;
        }
        let first = audio.take(555_000, 9_000)?.ok_or(Fault("audio"))?;
        assert_eq!(first.ticks(), 4800);
        assert_eq!(first.packets.len(), 5);
        assert_eq!(first.packets[0].as_ref(), &[0xf8, 10]);
        assert_eq!(first.packets[2].as_ref(), &[0xf8, 0xff, 0xfe]);
        assert_eq!(first.packets[4].as_ref(), &[0xf8, 14]);
        let tail = audio.take(564_000, 1800)?.ok_or(Fault("audio"))?;
        assert_eq!(tail.ticks(), 960);
        assert_eq!(tail.packets[0].as_ref(), &[0xf8, 15]);
        assert!(audio.take(565_800, 9_000)?.is_none());
        Ok(())
    }

    #[test]
    fn one_sender_report_alone_cannot_move_the_audio_clock() -> Result<()> {
        let mut audio = Audio::default();
        let now = Instant::now();
        let first = Anchor {
            time: 0,
            arrived: now,
            sender: None,
        };
        audio.video(first);
        audio.packet(first, &[0xf8, 7])?;
        audio.video(Anchor {
            time: 18_000,
            arrived: now + Duration::from_millis(455),
            sender: Some(9600),
        });
        assert_eq!(audio.position(0), Some(0));
        audio.packet(
            Anchor {
                time: 9600,
                arrived: now + Duration::from_millis(675),
                sender: Some(9120),
            },
            &[0xf8, 10],
        )?;
        assert_eq!(audio.position(18_000), Some(10_080));
        Ok(())
    }

    #[test]
    fn sixty_ms_packets_cross_part_boundaries_without_padding_or_loss() -> Result<()> {
        let mut audio = Audio::default();
        let now = Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        audio.video(stamp(0));
        for n in 0..50_u8 {
            audio.packet(stamp(i64::from(n) * 2880), &[0x18, n])?;
        }
        let mut merged = Sound::default();
        for n in 0..15 {
            let part = audio.take(n * 18_000, 18_000)?.ok_or(Fault("audio"))?;
            merged.append(part)?;
        }
        assert_eq!(merged.packets.len(), 50);
        assert_eq!(merged.ticks(), 144_000);
        for (i, sample) in merged.packets.iter().enumerate() {
            assert_eq!(sample.as_ref(), &[0x18, u8::try_from(i)?]);
        }
        Ok(())
    }

    #[test]
    fn inconsistent_reports_cannot_move_sound_past_the_live_buffer() -> Result<()> {
        let mut audio = Audio::default();
        let now = Instant::now();
        let mut next = 0_u8;
        let mut heard = Vec::new();
        for n in 0..15_i64 {
            let start = n * 9600;
            let jump = match n {
                2 => 7_632,
                3 => -2_928,
                4..=6 => 28_800,
                7..=8 => 3_408,
                10 => -24_000,
                12 => -7_200,
                _ => 0,
            };
            audio.video(Anchor {
                time: n * 18_000,
                arrived: now + Duration::from_millis(n.unsigned_abs() * 200),
                sender: Some(start + jump),
            });
            while i64::from(next) * 2880 < start + 9600 {
                let time = i64::from(next) * 2880;
                let stamp = Anchor {
                    time,
                    arrived: now + Duration::from_millis(u64::from(next) * 60),
                    sender: Some(time),
                };
                audio.packet(stamp, &[0x18, next])?;
                next += 1;
            }
            let part = audio.take(n * 18_000, 18_000)?.ok_or(Fault("audio"))?;
            heard.extend(part.packets.iter().map(|p| p[1]));
        }
        assert_eq!(heard, (0..50).collect::<Vec<_>>());
        Ok(())
    }

    #[test]
    fn late_reports_adjust_gradually_and_a_new_sequence_can_realign() -> Result<()> {
        let mut audio = Audio::default();
        let first = Anchor {
            time: 0,
            arrived: Instant::now(),
            sender: Some(0),
        };
        audio.video(first);
        for n in 0..10 {
            let time = n * 960;
            audio.packet(
                Anchor {
                    time,
                    sender: Some(time),
                    ..first
                },
                &[0xf8, 1],
            )?;
        }
        assert_eq!(audio.take(0, 18_000)?.ok_or(Fault("audio"))?.ticks(), 9_600);
        audio.video(Anchor {
            sender: Some(4_800),
            ..first
        });
        assert!((9_601..=9_610).contains(&audio.position(18_000).ok_or(Fault("timing"))?));
        audio.discontinuity();
        assert_eq!(audio.position(18_000), Some(14_400));
        Ok(())
    }

    #[test]
    fn inconsistent_sender_clocks_do_not_erase_a_packet_interval() -> Result<()> {
        let mut audio = Audio::default();
        let now = Instant::now();
        audio.video(Anchor {
            time: 0,
            arrived: now,
            sender: Some(48_000),
        });
        audio.packet(
            Anchor {
                time: 0,
                arrived: now,
                sender: Some(528_000),
            },
            &[0xf8, 4],
        )?;
        let item = audio.take(0, 1800)?.ok_or(Fault("audio"))?;
        assert_eq!(item.packets[0].as_ref(), &[0xf8, 4]);
        Ok(())
    }

    #[test]
    fn changing_reports_cannot_create_silence_in_a_contiguous_recording() -> Result<()> {
        let mut audio = Audio::default();
        let now = Instant::now();
        let mut next = 0_i64;
        let mut actual = 0_u64;
        let mut copied = 0_i64;
        for n in 0_i64..606 {
            let end = (n + 1) * 96_000;
            let jump = if n == 0 {
                0
            } else {
                [0, -85, 159, -61, 351, 55, 0][usize::try_from((n + 1) * 2000 / 370 % 7)?] * 48
            };
            audio.video(Anchor {
                time: n * 180_000,
                arrived: now,
                sender: Some(n * 96_000 + jump),
            });
            while next * 2880 < end {
                let ticks = next * 2880;
                let stamp = Anchor {
                    time: ticks,
                    arrived: now,
                    sender: Some(ticks),
                };
                audio.packet(stamp, &[0x18, u8::try_from(next % 251)?])?;
                next += 1;
            }
            let part = audio.take(n * 180_000, 180_000)?.ok_or(Fault("no_audio"))?;
            actual += u64::from(part.ticks());
            for packet in part.packets {
                assert_eq!(
                    packet.as_ref(),
                    &[0x18, u8::try_from(copied % 251)?],
                    "packet {copied}"
                );
                copied += 1;
            }
        }
        assert_eq!((actual, copied), (58_176_000, 20_200));
        Ok(())
    }

    #[test]
    fn late_boundary_packets_are_kept_for_the_next_group() -> Result<()> {
        let now = Instant::now();
        for offset in [0, 1080, 2040] {
            let mut audio = Audio::default();
            let video_at = now + Duration::from_micros(offset * 1000 / 48);
            audio.video(Anchor {
                time: 0,
                arrived: video_at,
                sender: None,
            });
            let mut sent = 0_i64;
            let mut received = Vec::new();
            for group in 1..=30 {
                let end = group * 96_000;
                let limit = if group == 30 { end + 2880 } else { end - 960 };
                while sent * 2880 < limit {
                    let stamp = Anchor {
                        time: sent * 2880,
                        arrived: now,
                        sender: None,
                    };
                    audio.packet(stamp, &[0x18, u8::try_from(sent % 251)?])?;
                    sent += 1;
                }
                let batch = audio
                    .take((group - 1) * 180_000, 180_000)?
                    .ok_or(Fault("missing"))?;
                received.extend(batch.packets);
            }
            let first = i64::from(offset > 1440);
            assert_eq!(audio.coverage.gap, 0);
            assert_eq!(audio.coverage.used, 60 * 48_000, "offset {offset}");
            assert_eq!(received.len(), 1000);
            for (index, sample) in received.iter().enumerate() {
                assert_eq!(
                    sample.as_ref(),
                    &[0x18, u8::try_from((i64::try_from(index)? + first) % 251)?]
                );
            }
        }
        Ok(())
    }

    #[test]
    fn late_packet_overlap_must_not_make_the_following_recording_unreadable() -> Result<()> {
        let now = Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        let mut audio = Audio::default();
        audio.video(stamp(0));
        let mut start = 0;
        let mut sent = 0_i64;
        let mut kept = Vec::new();
        let mut skews = Vec::new();
        for (duration, count) in [(175_509, 31), (178_200, 66), (180_001, 97), (180_000, 133)] {
            while sent < count {
                audio.packet(stamp(sent * 2880), &[0x18, u8::try_from(sent)?])?;
                sent += 1;
            }
            let track = audio
                .take(start, u64::try_from(duration)?)?
                .ok_or(Fault("missing"))?;
            skews.push(i64::from(track.ticks()) * 15 - duration * 8);
            kept.extend(track.packets.iter().filter(|p| p.len() == 2).map(|p| p[1]));
            start += duration;
        }
        assert!(
            skews.iter().all(|d| d.unsigned_abs() <= 86_400),
            "{skews:?}"
        );
        assert!(kept.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(
            kept.iter()
                .filter(|&&i| i >= 32)
                .copied()
                .collect::<Vec<_>>(),
            (32..132).collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn long_opus_packets_keep_parts_within_one_packet_of_video() -> Result<()> {
        let now = Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        for (data, step) in [(&[0x18, 7][..], 2880_i64), (&[0x19, 1, 2][..], 5760)] {
            let mut a = Audio::default();
            a.video(stamp(0));
            let mut next = 0_i64;
            let mut v = 0_i64;
            for n in 0..100 {
                let length = 180_000 + i64::from(n % 9);
                let goal = (v + length) * 8 / 15;
                let delay = [0, 8000, 0, 9600, 3600, 0, 0, 4800][usize::try_from(n)? % 8];
                while next < goal - delay {
                    a.packet(stamp(next), data)?;
                    next += step;
                }
                let out = a.take(v, u64::try_from(length)?)?.ok_or(Fault("missing"))?;
                assert!(
                    (i64::from(out.ticks()) * 15 - length * 8).unsigned_abs() <= 86_400,
                    "{step} {n} {}",
                    out.ticks()
                );
                v += length;
            }
        }
        Ok(())
    }

    #[test]
    fn adjacent_groups_do_not_accumulate_audio_drift() -> Result<()> {
        let mut audio = Audio::default();
        let now = Instant::now();
        audio.video(Anchor {
            time: 0,
            arrived: now,
            sender: None,
        });
        let mut at = 0;
        let mut total = 0;
        for i in 0..100 {
            while at * 15 < (i + 1) * 9009 * 8 {
                audio.packet(
                    Anchor {
                        time: at,
                        arrived: now,
                        sender: None,
                    },
                    &[0xf8, 1],
                )?;
                at += 960;
            }
            let part = audio.take(i * 9009, 9009)?.ok_or(Fault("audio"))?;
            total += part.ticks();
        }
        assert!(total.abs_diff(480_480) <= 480);
        Ok(())
    }
}
