use super::peer::Packet;
use super::{Fault, Result};
use crate::media::{MAX_FRAME, sound};
use std::collections::VecDeque;

const MATCH: usize = 4;
const MAX_PACKETS: usize = 160;

#[derive(Clone)]
pub(super) struct Sample {
    pub(super) video: bool,
    pub(super) packet: Packet,
}

#[derive(Default)]
pub(super) struct Tail {
    video: VecDeque<Packet>,
    audio: VecDeque<Packet>,
}

impl Tail {
    pub(super) fn remember(&mut self, sample: &Sample) {
        let track = if sample.video {
            &mut self.video
        } else {
            &mut self.audio
        };
        if track.len() == MATCH {
            track.pop_front();
        }
        track.push_back(sample.packet.clone());
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Offset {
    video: i64,
    audio: i64,
}

impl Offset {
    pub(super) fn apply(self, sample: &mut Sample) -> Result<()> {
        let delta = if sample.video { self.video } else { self.audio };
        let time = &mut sample.packet.stamp.time;
        *time = time.checked_add(delta).ok_or(Fault("timing"))?;
        Ok(())
    }
}

struct Alignment {
    first: usize,
    offset: i64,
    delay_us: i64,
}

fn repeating(tail: &VecDeque<Packet>) -> bool {
    tail.front()
        .is_some_and(|head| tail.iter().all(|p| p.data == head.data))
}

#[derive(Default)]
pub(super) struct Window {
    packets: VecDeque<Sample>,
    bytes: usize,
    frames: usize,
}

impl Window {
    pub(super) fn push(&mut self, sample: Sample) -> Result<()> {
        let size = sample.packet.data.len();
        if self.packets.len() >= MAX_PACKETS
            || size > MAX_FRAME
            || self.bytes + size > 2 * MAX_FRAME
        {
            return Err(Fault("size"));
        }
        self.bytes += size;
        self.frames += usize::from(sample.video);
        self.packets.push_back(sample);
        Ok(())
    }

    pub(super) fn pop(&mut self) -> Option<Sample> {
        let sample = self.packets.pop_front()?;
        self.bytes -= sample.packet.data.len();
        self.frames -= usize::from(sample.video);
        Some(sample)
    }

    pub(super) fn primed(&self) -> bool {
        self.frames >= 12
    }

    fn match_track(
        &self,
        video: bool,
        tail: &VecDeque<Packet>,
        reference: Option<i64>,
    ) -> Option<Alignment> {
        if tail.len() < MATCH {
            return None;
        }
        let frames = self
            .packets
            .iter()
            .enumerate()
            .filter(|(_, p)| p.video == video)
            .map(|(index, p)| (index, &p.packet))
            .collect::<Vec<_>>();
        let mut offsets = frames.windows(MATCH + 1).filter_map(|group| {
            let delta = tail[0].stamp.time.checked_sub(group[0].1.stamp.time)?;
            let same = group.iter().zip(tail).all(|((_, new), old)| {
                new.stamp.time.checked_add(delta) == Some(old.stamp.time) && new.data == old.data
            });
            if !same
                || !group[..MATCH]
                    .windows(2)
                    .all(|p| adjacent(video, p[0].1, p[1].1))
            {
                return None;
            }
            let mut delays = [0_i64; MATCH];
            for ((slot, (_, new)), old) in delays.iter_mut().zip(group).zip(tail) {
                let a = new.stamp.arrived;
                let b = old.stamp.arrived;
                *slot = i64::try_from(a.saturating_duration_since(b).as_micros()).ok()?
                    - i64::try_from(b.saturating_duration_since(a).as_micros()).ok()?;
                if slot.unsigned_abs() > 2_000_000 {
                    return None;
                }
            }
            delays.sort_unstable();
            let delay_us = i64::midpoint(delays[1], delays[2]);
            if repeating(tail) {
                let expected = reference?;
                let scale = if video { 90_000 } else { 48_000 };
                let half_step = group
                    .windows(2)
                    .map(|p| p[1].1.stamp.time.abs_diff(p[0].1.stamp.time))
                    .min()?
                    .saturating_mul(500_000)
                    / scale;
                if delays
                    .iter()
                    .filter(|d| d.abs_diff(expected) < half_step)
                    .count()
                    < 3
                {
                    return None;
                }
            }
            Some(Alignment {
                first: group[MATCH].0,
                offset: delta,
                delay_us,
            })
        });
        let matched = offsets.next()?;
        if offsets.next().is_some() {
            return None;
        }
        if !frames
            .windows(2)
            .filter(|p| p[1].0 >= matched.first)
            .all(|p| adjacent(video, p[0].1, p[1].1))
        {
            return None;
        }
        Some(matched)
    }

    pub(super) fn join(&mut self, previous: &Tail) -> Option<Offset> {
        let (video, audio) = if repeating(&previous.video) {
            let voice = self.match_track(false, &previous.audio, None)?;
            (
                self.match_track(true, &previous.video, Some(voice.delay_us))?,
                voice,
            )
        } else {
            let picture = self.match_track(true, &previous.video, None)?;
            let voice = if previous.audio.is_empty() && self.frames == self.packets.len() {
                Alignment {
                    first: 0,
                    offset: 0,
                    delay_us: 0,
                }
            } else {
                self.match_track(false, &previous.audio, Some(picture.delay_us))?
            };
            (picture, voice)
        };
        let mut index = 0;
        self.packets.retain(|sample| {
            let keep = index
                >= if sample.video {
                    video.first
                } else {
                    audio.first
                };
            index += 1;
            keep
        });
        self.frames = self.packets.iter().filter(|s| s.video).count();
        self.bytes = self.packets.iter().map(|s| s.packet.data.len()).sum();
        Some(Offset {
            video: video.offset,
            audio: audio.offset,
        })
    }
}

fn adjacent(video: bool, a: &Packet, b: &Packet) -> bool {
    let Some(delta) = b.stamp.time.checked_sub(a.stamp.time) else {
        return false;
    };
    if video {
        b.contiguous && (1..=22_500).contains(&delta)
    } else {
        sound::duration(&a.data).is_ok_and(|ticks| i64::from(ticks) == delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::audio::Anchor;
    use std::time::Instant;

    fn sample(video: bool, n: u8, offset: i64) -> Sample {
        let ticks = if video { 4500 } else { 2880 };
        let data = if video {
            vec![0, 0, 0, 1, 0x41, n]
        } else {
            vec![0x18, n]
        };
        Sample {
            video,
            packet: Packet {
                contiguous: true,
                stamp: Anchor {
                    time: i64::from(n) * ticks + offset,
                    arrived: Instant::now(),
                    sender: None,
                },
                data: data.into(),
            },
        }
    }

    fn prior() -> Tail {
        let mut tail = Tail::default();
        for n in 0..8 {
            tail.remember(&sample(true, n, 0));
            if n < 7 {
                tail.remember(&sample(false, n, 0));
            }
        }
        tail
    }

    #[test]
    fn different_clock_bases_join_once_on_every_track() -> Result<()> {
        for (video, audio) in [(0, 0), (1_234_000, 9_000), (31, 80_000_000)] {
            let tail = prior();
            let mut buffer = Window::default();
            for n in 1..=8 {
                buffer.push(sample(false, n, audio))?;
                assert!(buffer.join(&tail).is_none());
                buffer.push(sample(true, n, video))?;
            }
            let offset = buffer.join(&tail).ok_or(Fault("join"))?;
            let mut times = Vec::new();
            while let Some(mut s) = buffer.pop() {
                offset.apply(&mut s)?;
                times.push((s.video, s.packet.stamp.time));
            }
            assert_eq!(times, [(false, 20160), (false, 23040), (true, 36000)]);
            let mut future = sample(true, 9, video);
            offset.apply(&mut future)?;
            assert_eq!(future.packet.stamp.time, 40500);
            assert_eq!(buffer.bytes, 0);
        }
        Ok(())
    }

    #[test]
    fn neither_a_missing_packet_nor_unrelated_media_can_commit() -> Result<()> {
        for defect in 0..7 {
            let mut next = Window::default();
            for n in 1..=9 {
                let mut v = sample(true, n, 0);
                let mut a = sample(false, n, 0);
                match (defect, n) {
                    (0, 5) => v.packet.data = vec![0, 0, 0, 1, 0x41, 255].into(),
                    (1, 6) => a.packet.data = vec![0x18, 40].into(),
                    (2, 8) | (6, 9) => v.packet.contiguous = false,
                    (3, 7) => a.packet.stamp.time += 1,
                    (4, 6) => v.packet.stamp.time += 1,
                    (5, 8) => a.packet.stamp.time += 2880,
                    _ => {}
                }
                next.push(v)?;
                next.push(a)?;
            }
            assert!(next.join(&prior()).is_none(), "defect {defect}");
            assert_eq!(next.packets.len(), 18);
        }
        Ok(())
    }

    #[test]
    fn a_distinct_track_can_match_a_repeating_track_with_the_same_delay() -> Result<()> {
        let base = Instant::now();
        for repeating_video in [false, true] {
            let mut old = Tail::default();
            let mut new = Window::default();
            for n in 0..13_u8 {
                for video in [true, false] {
                    let mut s = sample(video, n, 0);
                    let step = if video { 50 } else { 60 };
                    s.packet.stamp.arrived =
                        base + std::time::Duration::from_millis(u64::from(n) * step);
                    if video == repeating_video {
                        s.packet.data = sample(video, 0, 0).packet.data;
                    }
                    if n < 8 {
                        old.remember(&s);
                    }
                    s.packet.stamp.time += if video { 99_000 } else { 720_000 };
                    s.packet.stamp.arrived +=
                        std::time::Duration::from_millis(145 + u64::from(n % 4));
                    new.push(s)?;
                }
            }
            let offset = new.join(&old).ok_or(Fault("repeating_track"))?;
            let mut tail = Vec::new();
            while let Some(mut s) = new.pop() {
                offset.apply(&mut s)?;
                tail.push((s.video, s.packet.stamp.time));
            }
            assert_eq!(tail.len(), 10);
            assert_eq!(tail[0], (true, 36_000));
            assert_eq!(tail[1], (false, 23_040));
        }
        Ok(())
    }

    #[test]
    fn constant_noise_is_not_a_clock_reference() -> Result<()> {
        let mut next = Window::default();
        let mut old = Tail::default();
        for n in 0..12 {
            let mut a = sample(false, n, 0);
            a.packet.data = vec![0x18, 4].into();
            if n < 8 {
                old.remember(&a);
                old.remember(&sample(true, n, 0));
            }
            a.packet.stamp.time += 2880;
            next.push(a)?;
            next.push(sample(true, n, 0))?;
        }
        assert!(next.join(&old).is_none());
        Ok(())
    }

    #[test]
    fn a_stalled_track_cannot_grow_the_overlap_without_bound() -> Result<()> {
        let mut next = Window::default();
        for n in 0..160 {
            next.push(sample(false, n, 0))?;
        }
        assert_eq!(next.push(sample(false, 160, 0)), Err(Fault("size")));
        let mut frames = Window::default();
        let mut large = sample(true, 1, 0);
        large.packet.data = vec![0; 4 * 1024 * 1024].into();
        frames.push(large.clone())?;
        frames.push(large)?;
        assert_eq!(frames.push(sample(true, 3, 0)), Err(Fault("size")));
        Ok(())
    }
}
