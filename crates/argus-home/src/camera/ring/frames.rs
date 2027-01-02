use super::super::{Fault, Format, Group, MAX_FRAME, Pending, Result, STREAM, live, mpsc};
use super::peer::Packet;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const START: &[u8] = &[0, 0, 0, 1];

#[derive(Default)]
pub(super) struct Video {
    pub(super) group: Group,
    sps: Vec<u8>,
    pps: Vec<u8>,
    held: VecDeque<Packet>,
    held_bytes: usize,
    recovery: Option<(tokio::time::Instant, Box<Group>)>,
    pub(super) live: Option<live::Stream>,
}

#[derive(PartialEq, Eq, Debug)]
pub(super) enum Step {
    Waiting,
    Frame,
    Recovered,
    Preview,
}

#[derive(Default)]
struct Picture {
    sample: Vec<u8>,
    key: Option<bool>,
    changed: bool,
}

impl Video {
    pub(super) fn new(feed: Option<live::Feed>) -> Self {
        Self {
            live: feed.map(live::Stream::new),
            ..Self::default()
        }
    }

    pub(super) fn hold(&mut self, frame: Packet) -> Result<()> {
        if frame.data.len() > MAX_FRAME {
            return Err(Fault("size"));
        }
        self.held_bytes += frame.data.len();
        self.held.push_back(frame);
        Ok(())
    }

    pub(super) fn ready(&mut self, now: Instant) -> Option<Packet> {
        if let Some(output) = &mut self.live {
            output.advance(now);
        }
        let frame = self.held.front()?;
        if (!self.group.frames.is_empty() || self.recovery.is_some())
            && self.held.len() < 12
            && self.held_bytes < MAX_FRAME
            && now.saturating_duration_since(frame.stamp.arrived)
                < Duration::from_millis(super::super::audio::MAX_WAIT_MS)
            && !self.group.audio.covers(frame.stamp.time)
        {
            return None;
        }
        self.held_bytes -= frame.data.len();
        self.held.pop_front()
    }

    pub(super) fn process(
        &mut self,
        frame: &Packet,
        preview: bool,
        tx: &mpsc::Sender<Pending>,
    ) -> Result<Step> {
        let time = frame.stamp.time;
        let contiguous = frame.contiguous
            && (preview
                || self
                    .group
                    .frames
                    .last()
                    .is_none_or(|last| time.saturating_sub(last.time) <= 900_000));
        let backwards = self
            .group
            .frames
            .last()
            .is_some_and(|last| time <= last.time);
        let preserve = !preview
            && !contiguous
            && !backwards
            && self.group.frames.len() >= 2
            && self.group.audio.has_clock();
        let result = if preserve {
            self.group.release(tx, None)?;
            let mut prefix = std::mem::take(&mut self.group);
            self.group.audio = std::mem::take(&mut prefix.audio);
            self.group.interrupted = true;
            self.recovery = Some((
                tokio::time::Instant::now() + Duration::from_secs(4),
                Box::new(prefix),
            ));
            Err(Fault("loss"))
        } else {
            self.accept(&frame.data, time, contiguous, preview, tx)
        };
        let step = if !preview && result == Err(Fault("loss")) {
            let mut fresh = Self::default();
            fresh.group.interrupted = true;
            if fresh.accept(&frame.data, time, true, false, tx) != Ok(Step::Frame) {
                self.group.blocked = fresh.group.blocked;
                return result;
            }
            self.finish_recovery(tx, Some(time))?;
            fresh.group.audio = std::mem::take(&mut self.group.audio);
            if backwards {
                fresh.group.audio.reset_video();
                if let Some(output) = &mut self.live {
                    output.audio.reset_video();
                }
            }
            self.group = fresh.group;
            self.sps = fresh.sps;
            self.pps = fresh.pps;
            Step::Recovered
        } else {
            result?
        };
        if matches!(step, Step::Frame | Step::Recovered) {
            self.finish_recovery(tx, Some(time))?;
            self.group.audio.video(frame.stamp);
            if self.group.frames.len() == 1 {
                self.group.began = Some(frame.stamp.arrived);
            }
            if let Some(output) = &mut self.live {
                output.audio.video(frame.stamp);
                if let Err(error) = output.picture(
                    self.group.frames.last().ok_or(STREAM)?,
                    self.group.format.as_ref().ok_or(STREAM)?,
                    frame.stamp.arrived,
                ) {
                    crate::observe::incident("live_pack", error.0, None);
                    output.reset(None);
                }
            }
        }
        Ok(step)
    }

    fn picture(&mut self, mut data: &[u8]) -> Result<Picture> {
        if data.len() > MAX_FRAME {
            return Err(Fault("size"));
        }
        let mut picture = Picture::default();
        while !data.is_empty() {
            let body = data.strip_prefix(START).ok_or(Fault("format"))?;
            let len = body
                .windows(4)
                .position(|v| v == START)
                .unwrap_or(body.len());
            let (unit, rest) = body.split_at(len);
            data = rest;
            let kind = unit.first().ok_or(Fault("format"))? & 0x9f;
            match kind {
                7 | 8 => {
                    if len > usize::from(u16::MAX) || picture.key.is_some() {
                        return Err(Fault("format"));
                    }
                    let slot = if kind == 7 {
                        &mut self.sps
                    } else {
                        &mut self.pps
                    };
                    if slot.as_slice() != unit {
                        picture.changed = true;
                        slot.clear();
                        slot.extend(unit);
                    }
                }
                1 | 5 | 6 => {
                    if kind != 6
                        && picture
                            .key
                            .replace(kind == 5)
                            .is_some_and(|key| key != (kind == 5))
                    {
                        return Err(Fault("format"));
                    }
                    picture.sample.extend(u32::try_from(len)?.to_be_bytes());
                    picture.sample.extend(unit);
                }
                9..=12 => {}
                _ => return Err(Fault("codec")),
            }
        }
        Ok(picture)
    }

    pub(super) fn recovery_deadline(&self) -> Option<tokio::time::Instant> {
        self.recovery.as_ref().map(|(deadline, _)| *deadline)
    }

    pub(super) fn finish_recovery(
        &mut self,
        tx: &mpsc::Sender<Pending>,
        before: Option<i64>,
    ) -> Result<()> {
        let Some((_, mut prefix)) = self.recovery.take() else {
            return Ok(());
        };
        prefix.audio = std::mem::take(&mut self.group.audio);
        let result = prefix.publish(tx, None, true, Some(before.unwrap_or(i64::MAX)));
        self.group.audio = prefix.audio;
        self.group.audio.discontinuity();
        self.group.unsent = prefix.unsent;
        let end = result?;
        if let Some(output) = &mut self.live {
            output.reset(end);
        }
        Ok(())
    }

    fn publish_tail(&mut self, tx: &mpsc::Sender<Pending>, before: Option<i64>) -> Result<bool> {
        let Some(last) = self.group.frames.last().map(|frame| frame.time) else {
            return Ok(false);
        };
        let cutoff = self.group.publish(tx, None, true, before)?;
        if let Some(output) = &mut self.live {
            output.reset(cutoff.or_else(|| last.checked_add(self.group.hint?)));
        }
        Ok(cutoff.is_some())
    }

    fn interrupt(
        &mut self,
        preview: bool,
        tx: &mpsc::Sender<Pending>,
        before: Option<i64>,
    ) -> Result<Step> {
        self.group.release(tx, None)?;
        if !preview && self.group.frames.len() >= 2 {
            self.publish_tail(tx, before)?;
        } else if let Some(output) = &mut self.live {
            output.reset(self.group.frames.first().map(|frame| frame.time));
        }
        let mut audio = std::mem::take(&mut self.group.audio);
        audio.discontinuity();
        let lost = self.group.loss();
        self.group.audio = audio;
        Err(lost)
    }

    pub(super) fn accept(
        &mut self,
        data: &[u8],
        time: i64,
        contiguous: bool,
        preview: bool,
        tx: &mpsc::Sender<Pending>,
    ) -> Result<Step> {
        if self.group.delayed.is_some() {
            self.group.release(tx, Some(Instant::now()))?;
        }
        let started = !self.group.frames.is_empty();
        if !contiguous && started {
            return self.interrupt(preview, tx, None);
        }
        let picture = self.picture(data)?;
        if picture.changed && started && picture.key != Some(true) {
            return Err(Fault("changed_profile"));
        }
        let Some(key) = picture.key else {
            return Ok(Step::Waiting);
        };
        if !started && !key {
            if !preview && self.group.interrupted {
                let wait = self.group.blocked.get_or_insert(super::super::Blocked {
                    first: time,
                    frames: 0,
                });
                wait.frames += 1;
            }
            return Ok(Step::Waiting);
        }
        if !preview
            && let Some(last) = self.group.frames.last()
            && time <= last.time
        {
            if time == last.time
                && !picture.changed
                && last.key == key
                && last.data.as_ref() == picture.sample.as_slice()
            {
                return Ok(Step::Waiting);
            }
            return self.interrupt(false, tx, None);
        }
        if !preview
            && key
            && self
                .group
                .frames
                .last()
                .is_some_and(|last| time.saturating_sub(last.time) > 90_000)
        {
            return self.interrupt(false, tx, Some(time));
        }
        if preview && started && (key || self.group.enough(time)) {
            self.group.finish(tx, Some(time))?;
            return Ok(Step::Preview);
        }
        let mut step = Step::Frame;
        if key {
            if let Some(end) = self.group.publish(tx, Some(time), !preview, None)? {
                if let Some(output) = &mut self.live {
                    output.reset(Some(end));
                }
                step = Step::Recovered;
            }
            self.group.format = Some(Format::h264(&self.sps, &self.pps)?);
        }
        self.group.push(time, key, picture.sample.into())?;
        Ok(step)
    }

    pub(super) fn finish(&mut self, tx: &mpsc::Sender<Pending>) -> Result<()> {
        self.drain(tx, None)
    }

    pub(super) fn disconnected(&mut self, tx: &mpsc::Sender<Pending>) -> Result<()> {
        self.drain(tx, Some(i64::MAX))
    }

    fn drain(&mut self, tx: &mpsc::Sender<Pending>, audio_until: Option<i64>) -> Result<()> {
        let mut loss = false;
        while let Some(frame) = self.held.pop_front() {
            self.held_bytes -= frame.data.len();
            match self.process(&frame, false, tx) {
                Err(Fault("loss")) => loss = true,
                Err(error) => return Err(error),
                Ok(_) => {}
            }
        }
        self.finish_recovery(tx, None)?;
        let trimmed = self.publish_tail(tx, audio_until)? && audio_until.is_none();
        if trimmed || loss {
            return Err(Fault("loss"));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) const FIRST: &[u8] = &[
    0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x0a, 0xa6, 0x9e, 0x84, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00,
    0x03, 0x00, 0x52, 0x10, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65, 0xb8, 0x25, 0x13,
    0xc0,
];

#[cfg(test)]
mod tests {
    use super::*;

    const NEXT: &[u8] = &[0, 0, 0, 1, 0x41, 0xe1, 0x14, 0xa0];

    #[tokio::test]
    async fn sender_reports_do_not_lose_live_audio_or_delay_recording() -> Result<()> {
        use crate::camera::audio::Anchor;
        use futures::FutureExt;
        let (tx, mut rx) = mpsc::channel(3);
        let feed = live::Feed::default();
        let mut video = Video::new(Some(feed.clone()));
        let now = Instant::now();
        let voice = |video: &mut Video, n: u8| -> Result<()> {
            let time = i64::from(n) * 2880;
            let stamp = Anchor {
                time,
                arrived: now + Duration::from_millis(u64::from(n) * 60),
                sender: (n >= 7).then_some(time),
            };
            let data = [0x18, n];
            video.group.audio.packet(stamp, &data)?;
            video.live.as_mut().ok_or(STREAM)?.sound(stamp, &data)
        };
        let picture = |video: &mut Video, n: i64| -> Result<()> {
            let arrived = now + Duration::from_millis(180 + n.unsigned_abs() * 65);
            video.hold(Packet {
                stamp: Anchor {
                    time: n * 9000,
                    arrived,
                    sender: (n >= 2).then_some(n * 4800),
                },
                data: if n % 4 == 0 { FIRST } else { NEXT }.into(),
                contiguous: true,
            })?;
            let frame = video.ready(arrived).ok_or(Fault("delayed"))?;
            assert_eq!(video.process(&frame, false, &tx)?, Step::Frame);
            Ok(())
        };
        for n in 0..7 {
            voice(&mut video, n)?;
        }
        for n in 0..=2 {
            picture(&mut video, n)?;
        }
        let first = feed.opening().ok_or(STREAM)?;
        assert!(first.bytes.ends_with(&[0x18, 3, 0x18, 4, 0x18, 5]));
        voice(&mut video, 7)?;
        picture(&mut video, 3)?;
        picture(&mut video, 4)?;
        let saved = rx.try_recv().map_err(|_| Fault("delayed"))?;
        saved.waiting.end(None, 0);
        assert_eq!(saved.movie.duration(), 36_000);
        assert_eq!(saved.source_audio, 7 * 2880);
        voice(&mut video, 8)?;
        voice(&mut video, 9)?;
        let middle = feed
            .read(first.sequence)
            .now_or_never()
            .flatten()
            .ok_or(STREAM)?;
        assert!(
            middle
                .bytes
                .ends_with(&[0x18, 6, 0x18, 7, 0x18, 8, 0x18, 9])
        );
        for n in 10..13 {
            voice(&mut video, n)?;
        }
        picture(&mut video, 5)?;
        picture(&mut video, 6)?;
        let (audio, total, _) = feed.coverage();
        assert_eq!((audio.used, total), (28_800, 28_800));
        assert_eq!(audio.late, 0);
        let last = feed
            .read(middle.sequence)
            .now_or_never()
            .flatten()
            .ok_or(STREAM)?;
        assert!(last.bytes.ends_with(&[0x18, 10, 0x18, 11, 0x18, 12]));
        Ok(())
    }

    #[test]
    fn late_startup_pictures_cannot_erase_sound_at_each_recording_boundary() -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = Instant::now();
        for discarded in [true, false] {
            let (tx, mut rx) = mpsc::channel(4);
            let mut video = Video::default();
            if discarded {
                let early = Packet {
                    stamp: Anchor {
                        time: 41_400,
                        arrived: now,
                        sender: None,
                    },
                    data: NEXT.into(),
                    contiguous: true,
                };
                assert_eq!(video.process(&early, false, &tx)?, Step::Waiting);
            }
            let mut pictures = 0_i64;
            for ms in (0_u64..=6300).step_by(10) {
                let at = now + Duration::from_millis(ms);
                if ms % 60 == 0 {
                    let voice = Anchor {
                        time: i64::try_from(ms)? * 48,
                        arrived: at,
                        sender: None,
                    };
                    video
                        .group
                        .audio
                        .packet(voice, &[0x18, u8::try_from(ms / 60)?])?;
                }
                while pictures <= 120
                    && pictures * 50 <= i64::try_from(ms)?
                    && (discarded || ms >= 540)
                {
                    video.hold(Packet {
                        stamp: Anchor {
                            time: 90_000 + pictures * 4500,
                            arrived: at,
                            sender: None,
                        },
                        data: if pictures % 40 == 0 { FIRST } else { NEXT }.into(),
                        contiguous: true,
                    })?;
                    pictures += 1;
                }
                while let Some(frame) = video.ready(at) {
                    assert_eq!(video.process(&frame, false, &tx)?, Step::Frame);
                }
            }
            let mut heard = Vec::new();
            for _ in 0..3 {
                let part = rx.try_recv().map_err(|_| Fault("delayed"))?;
                part.waiting.end(None, 0);
                assert_eq!(part.movie.duration(), 180_000);
                let sound = part.movie.sound.ok_or(STREAM)?;
                assert_eq!(
                    part.source_audio,
                    u64::from(sound.ticks()),
                    "discarded={discarded}"
                );
                for packet in sound.packets {
                    assert_eq!(packet.len(), 2);
                    heard.push(packet[1]);
                }
            }
            assert_eq!(heard, (0..100).collect::<Vec<_>>(), "discarded={discarded}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_first_live_part_contains_the_delayed_source_packets() -> Result<()> {
        use super::super::{Output, handoff};
        use crate::camera::audio::Anchor;
        let feed = live::Feed::default();
        let (tx, mut rx) = mpsc::channel(3);
        let mut out = Output {
            tx,
            preview: false,
            feed: Some(feed.clone()),
            video: Video::new(Some(feed.clone())),
            first: None,
            deadline: tokio::time::Instant::now() + Duration::from_secs(12),
            tail: handoff::Tail::default(),
        };
        let now = Instant::now();
        let picture = |i: u8| Packet {
            stamp: Anchor {
                time: i64::from(i) * 9000,
                arrived: now + Duration::from_millis(u64::from(i) * 100),
                sender: Some(i64::from(i) * 4800),
            },
            data: if i == 1 { NEXT } else { FIRST }.into(),
            contiguous: true,
        };
        let enter = |out: &mut Output, ms| -> Result<()> {
            let frame = out
                .video
                .ready(now + Duration::from_millis(ms))
                .ok_or(STREAM)?;
            assert_eq!(out.video.process(&frame, false, &out.tx)?, Step::Frame);
            Ok(())
        };
        out.video.hold(picture(0))?;
        enter(&mut out, 0)?;
        out.video.hold(picture(1))?;
        assert!(out.video.ready(now + Duration::from_millis(120)).is_none());
        for i in 0..10_u8 {
            if i == 4 {
                out.video.hold(picture(2))?;
            }
            let time = i64::from(i) * 960;
            out.audio(&Packet {
                stamp: Anchor {
                    time,
                    arrived: now + Duration::from_millis(130 + u64::from(i) * 20),
                    sender: Some(time),
                },
                data: [0xf8, i].as_slice().into(),
                contiguous: true,
            });
            if i == 4 {
                enter(&mut out, 210)?;
            }
        }
        assert!(feed.opening().is_none());
        enter(&mut out, 310)?;
        let first = feed.opening().ok_or(STREAM)?;
        let expected = (0..10_u8).flat_map(|n| [0xf8, n]).collect::<Vec<_>>();
        assert!(first.independent && first.sound && first.bytes.ends_with(&expected));
        let saved = rx.try_recv().map_err(|_| Fault("delayed"))?;
        saved.waiting.end(None, 0);
        assert_eq!(saved.source_audio, 9600);
        Ok(())
    }

    #[test]
    fn missing_audio_at_a_keyframe_can_arrive_during_the_next_video_group() -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        let (tx, mut rx) = mpsc::channel(4);
        let mut video = Video::default();
        video.group.audio.video(stamp(0));
        let voice = |video: &mut Video, i: u8| {
            video
                .group
                .audio
                .packet(stamp(i64::from(i) * 2880), &[0x18, i])
        };
        video.accept(FIRST, 0, true, false, &tx)?;
        for n in 0..10 {
            voice(&mut video, n)?;
        }
        video.accept(NEXT, 27000, true, false, &tx)?;
        video.accept(FIRST, 54000, true, false, &tx)?;
        let first = rx.try_recv().map_err(|_| Fault("missing"))?;
        first.waiting.end(None, 0);
        assert_eq!(first.source_audio, 28800);
        for n in 10..18 {
            voice(&mut video, n)?;
        }
        video.accept(NEXT, 81000, true, false, &tx)?;
        video.accept(FIRST, 108_000, true, false, &tx)?;
        for n in 18..20 {
            voice(&mut video, n)?;
        }
        video.accept(NEXT, 135_000, true, false, &tx)?;
        let second = rx.try_recv().map_err(|_| Fault("missing"))?;
        second.waiting.end(None, 0);
        assert_eq!(
            second.source_audio, 28800,
            "saved substitute silence before delayed source arrived"
        );
        let track = second.movie.sound.ok_or(Fault("missing"))?;
        assert_eq!(track.ticks(), 28800);
        for (n, bytes) in (10..20).zip(track.packets) {
            assert_eq!(bytes.as_ref(), &[0x18, n]);
        }
        for n in 20..28 {
            voice(&mut video, n)?;
        }
        video.accept(FIRST, 162_000, true, false, &tx)?;
        video.finish(&tx)?;
        let tail = rx.try_recv().map_err(|_| Fault("missing"))?;
        tail.waiting.end(None, 0);
        assert_eq!(tail.source_audio, 23040);
        assert_eq!(tail.movie.frames.len(), 2);
        Ok(())
    }

    #[test]
    fn delayed_audio_is_kept_without_moving_the_recording_boundary() -> Result<()> {
        use crate::camera::audio::Anchor;
        let (tx, mut rx) = mpsc::channel(3);
        let mut video = Video::default();
        let now = Instant::now();
        let voice = |n: i64| Anchor {
            time: n * 960,
            arrived: now + Duration::from_millis(80),
            sender: Some(n * 960),
        };
        let picture = |n: i64, data: &'static [u8]| Packet {
            stamp: Anchor {
                time: n * 9000,
                arrived: now + Duration::from_millis(n.unsigned_abs() * 100),
                sender: Some(n * 4800),
            },
            data: data.into(),
            contiguous: true,
        };
        video.hold(picture(0, FIRST))?;
        let first = video.ready(now).ok_or(Fault("missing"))?;
        assert_eq!(video.process(&first, false, &tx)?, Step::Frame);
        video.hold(picture(1, NEXT))?;
        assert!(video.ready(now + Duration::from_millis(180)).is_none());
        for i in 0..5 {
            video.group.audio.packet(voice(i), &[0xf8, 7])?;
        }
        let second = video
            .ready(now + Duration::from_millis(189))
            .ok_or(Fault("missing"))?;
        assert_eq!(video.process(&second, false, &tx)?, Step::Frame);
        video.hold(picture(2, FIRST))?;
        assert!(video.ready(now + Duration::from_millis(320)).is_none());
        for i in 5..10 {
            video.group.audio.packet(voice(i), &[0xf8, 8])?;
        }
        let third = video
            .ready(now + Duration::from_millis(330))
            .ok_or(Fault("missing"))?;
        assert_eq!(video.process(&third, false, &tx)?, Step::Frame);
        let head = rx.try_recv().map_err(|_| Fault("missing"))?;
        head.waiting.end(None, 0);
        assert_eq!(head.began, now);
        let audio = head.movie.sound.ok_or(Fault("missing"))?;
        assert_eq!(audio.packets.len(), 10);
        assert_eq!(audio.packets[9].as_ref(), &[0xf8, 8]);
        video.hold(picture(3, NEXT))?;
        assert!(video.ready(now + Duration::from_millis(510)).is_none());
        let fourth = video
            .ready(now + Duration::from_millis(520))
            .ok_or(Fault("missing"))?;
        assert_eq!(video.process(&fourth, false, &tx)?, Step::Frame);
        video.hold(picture(4, NEXT))?;
        video.finish(&tx)?;
        let tail = rx.try_recv().map_err(|_| Fault("missing"))?;
        tail.waiting.end(None, 0);
        assert_eq!(tail.began, now + Duration::from_millis(200));
        assert_eq!(tail.movie.frames.len(), 3);
        assert!(tail.movie.sound.is_none());
        Ok(())
    }

    #[test]
    fn video_loss_keeps_the_real_audio_until_resync_without_inventing_pictures() -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = Instant::now();
        for (key, sound, expected, voice) in [
            (Some(27_000), 20, 27_000, 14_400),
            (Some(27_000), 11, 19_800, 10_560),
            (None, 12, 21_600, 11_520),
            (Some(27_000), 7, 13_500, 6_720),
        ] {
            let (tx, mut rx) = mpsc::channel(3);
            let mut video = Video::default();
            let stamp = |time| Anchor {
                time,
                arrived: now,
                sender: None,
            };
            let pic = |time, independent, contiguous| Packet {
                stamp: stamp(time),
                data: if independent { FIRST } else { NEXT }.into(),
                contiguous,
            };
            for i in 0..3 {
                assert_eq!(
                    video.process(&pic(i * 4500, i == 0, true), false, &tx)?,
                    Step::Frame
                );
            }
            for i in 0..7u8 {
                video
                    .group
                    .audio
                    .packet(stamp(i64::from(i) * 960), &[0xf8, i])?;
            }
            assert_eq!(
                video.process(&pic(18_000, false, false), false, &tx),
                Err(Fault("loss"))
            );
            for i in 7..sound {
                video
                    .group
                    .audio
                    .packet(stamp(i64::from(i) * 960), &[0xf8, i])?;
            }
            assert_eq!(
                video.process(&pic(22_500, false, true), false, &tx)?,
                Step::Waiting
            );
            if let Some(key) = key {
                assert_eq!(
                    video.process(&pic(key, true, true), false, &tx)?,
                    Step::Frame
                );
                assert_eq!(
                    video.process(&pic(key + 4500, false, true), false, &tx)?,
                    Step::Frame
                );
            }
            video.finish(&tx)?;
            let prefix = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
            prefix.waiting.end(None, 0);
            assert_eq!(prefix.movie.frames.len(), 3);
            assert_eq!(prefix.movie.duration(), expected);
            assert_eq!(prefix.source_audio, voice);
            assert_eq!(
                u64::from(prefix.movie.sound.as_ref().ok_or(Fault("audio"))?.ticks()),
                voice
            );
            assert_eq!(
                prefix.holds,
                if expected > 13_500 {
                    vec![[13_500, expected]]
                } else {
                    Vec::new()
                }
            );
            if let Some(key) = key {
                let next = rx.try_recv().map_err(|_| Fault("tail"))?;
                next.waiting.end(None, 0);
                assert!(next.interrupted);
                assert_eq!(next.start, key);
                assert_eq!(next.movie.lengths, [4500; 2]);
                if sound == 20 {
                    assert_eq!(
                        next.movie
                            .sound
                            .ok_or(Fault("audio"))?
                            .packets
                            .iter()
                            .map(|b| b[1])
                            .collect::<Vec<u8>>(),
                        [15, 16, 17, 18, 19]
                    );
                }
            }
            assert!(rx.is_empty());
        }
        Ok(())
    }

    #[test]
    fn a_lost_frame_preserves_the_complete_prefix_and_splits_the_next_recording() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        let mut video = Video::default();
        assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
        let now = Instant::now();
        let stamp = |time| crate::camera::audio::Anchor {
            time,
            arrived: now,
            sender: None,
        };
        video.group.audio.video(stamp(0));
        for i in 0..20_u8 {
            video
                .group
                .audio
                .packet(stamp(i64::from(i) * 960), &[0xf8, i])?;
        }
        assert_eq!(video.accept(NEXT, 4500, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 9000, true, false, &tx)?, Step::Frame);
        assert_eq!(
            video.accept(NEXT, 18_000, false, false, &tx),
            Err(Fault("loss"))
        );
        let prior = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
        prior.waiting.end(None, 0);
        assert!(!prior.interrupted);
        assert_eq!(prior.source_audio, 6720);
        assert_eq!(prior.movie.lengths, [4500; 3]);
        assert_eq!(prior.start + i64::try_from(prior.movie.duration())?, 13_500);
        assert_eq!(video.accept(NEXT, 22_500, true, false, &tx)?, Step::Waiting);
        assert_eq!(video.accept(FIRST, 27_000, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 31_500, true, false, &tx)?, Step::Frame);
        video.finish(&tx)?;
        let after = rx.try_recv().map_err(|_| Fault("missing"))?;
        after.waiting.end(None, 0);
        assert!(after.interrupted);
        assert_eq!(after.movie.lengths, [4500; 2]);
        let voice = after.movie.sound.ok_or(Fault("dropped_audio"))?;
        assert_eq!(voice.ticks(), 4800);
        assert_eq!(
            voice.packets.iter().map(|p| p[1]).collect::<Vec<_>>(),
            [15, 16, 17, 18, 19]
        );
        assert!(rx.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_clock_stall_keeps_every_contiguous_picture_for_an_existing_viewer() -> Result<()> {
        for outlier in [FIRST, NEXT] {
            let feed = live::Feed::default();
            let mut video = Video::new(Some(feed.clone()));
            let (tx, mut rx) = mpsc::channel(2);
            let push = |video: &mut Video, time, data: &'static [u8]| {
                video.process(
                    &Packet {
                        stamp: crate::camera::audio::Anchor {
                            time,
                            arrived: Instant::now(),
                            sender: None,
                        },
                        data: data.into(),
                        contiguous: true,
                    },
                    false,
                    &tx,
                )
            };
            assert_eq!(push(&mut video, 0, FIRST)?, Step::Frame);
            for i in 1..=4 {
                assert_eq!(push(&mut video, i * 4500, NEXT)?, Step::Frame);
            }
            let opening = feed.opening().ok_or(Fault("missing"))?;
            for i in 5..14 {
                assert_eq!(push(&mut video, i * 4500, NEXT)?, Step::Frame);
            }
            let step = push(&mut video, 103_500, outlier)?;
            let last = if outlier == NEXT {
                assert_eq!(step, Step::Frame);
                assert_eq!(push(&mut video, 108_000, FIRST)?, Step::Frame);
                108_000
            } else {
                assert_eq!(step, Step::Recovered);
                103_500
            };
            let saved = rx.try_recv().map_err(|_| Fault("missing"))?;
            saved.waiting.end(None, 0);
            if outlier == NEXT {
                assert_eq!(
                    saved.movie.lengths,
                    [vec![4500; 13], vec![45000, 4500]].concat()
                );
                assert_eq!(saved.holds, [[63_000, 103_500]]);
                assert!(feed.opening().is_some());
            } else {
                assert_eq!(saved.holds, Vec::<[u64; 2]>::new());
                assert_eq!(saved.movie.lengths, [4500; 14]);
                assert!(feed.opening().is_none());
            }
            let mut seq = opening.sequence;
            let sizes: &[usize] = if outlier == NEXT {
                &[4, 4, 2, 1]
            } else {
                &[4, 4, 2]
            };
            for count in sizes {
                let part = futures::FutureExt::now_or_never(feed.read(seq))
                    .flatten()
                    .ok_or(Fault("lost_prefix"))?;
                assert_eq!(part.sequence, seq + 1);
                assert!(!part.independent);
                let nalu = [0, 0, 0, 4, 0x41, 0xe1, 0x14, 0xa0];
                assert_eq!(part.bytes.windows(8).filter(|v| *v == nalu).count(), *count);
                seq = part.sequence;
            }
            assert!(futures::poll!(std::pin::pin!(feed.read(seq))).is_pending());
            assert_eq!(push(&mut video, last + 18_000, NEXT)?, Step::Frame);
            let next = feed.read(seq).await.ok_or(Fault("missing"))?;
            assert!(next.independent);
            if outlier == NEXT {
                assert_eq!(next.sequence, seq + 1);
            } else {
                assert!(next.sequence > seq + 1);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn disconnect_flushes_held_frames_to_both_existing_viewers_and_storage() -> Result<()> {
        let feed = crate::camera::live::Feed::default();
        let mut video = Video::new(Some(feed.clone()));
        let (tx, mut rx) = mpsc::channel(2);
        let now = Instant::now();
        for i in 0..6 {
            let frame = Packet {
                stamp: crate::camera::audio::Anchor {
                    time: i * 4500,
                    arrived: now,
                    sender: None,
                },
                data: if i == 0 { FIRST } else { NEXT }.into(),
                contiguous: true,
            };
            if i < 5 {
                assert_eq!(video.process(&frame, false, &tx)?, Step::Frame);
            } else {
                video.hold(frame)?;
            }
        }
        let opening = feed.opening().ok_or(Fault("missing"))?;
        video.finish(&tx)?;
        feed.interrupt();
        let saved = rx.try_recv().map_err(|_| Fault("missing"))?;
        saved.waiting.end(None, 0);
        assert_eq!(saved.movie.lengths, [4500; 6]);
        assert!(feed.opening().is_none());
        let end = feed
            .read(opening.sequence)
            .await
            .ok_or(Fault("lost_tail"))?;
        assert!(!end.independent);
        let nalu = [0, 0, 0, 4, 0x41, 0xe1, 0x14, 0xa0];
        assert_eq!(end.bytes.windows(8).filter(|v| *v == nalu).count(), 2);
        Ok(())
    }

    #[test]
    fn a_disconnect_drains_a_fresh_keyframe_held_after_packet_loss() -> Result<()> {
        let mut video = Video::default();
        let (tx, mut rx) = mpsc::channel(3);
        for i in [0, 1, 2, 4, 5, 6] {
            let frame = Packet {
                stamp: crate::camera::audio::Anchor {
                    time: i * 4500,
                    arrived: Instant::now(),
                    sender: None,
                },
                data: if i == 0 || i == 5 { FIRST } else { NEXT }.into(),
                contiguous: i != 4,
            };
            if i < 4 {
                assert_eq!(video.process(&frame, false, &tx)?, Step::Frame);
            } else {
                video.hold(frame)?;
            }
        }
        assert_eq!(video.finish(&tx), Err(Fault("loss")));
        let before = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
        before.waiting.end(None, 0);
        assert_eq!(before.movie.lengths, [4500; 3]);
        let after = rx.try_recv().map_err(|_| Fault("lost_tail"))?;
        after.waiting.end(None, 0);
        assert!(after.interrupted);
        assert_eq!(after.start, 22_500);
        assert_eq!(after.movie.lengths, [4500; 2]);
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn a_repeated_picture_with_the_same_timestamp_is_used_once() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        let mut video = Video::default();
        assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Waiting);
        assert_eq!(video.accept(NEXT, 4500, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 4500, true, false, &tx)?, Step::Waiting);
        assert_eq!(video.accept(FIRST, 9000, true, false, &tx)?, Step::Frame);
        let part = rx.try_recv().map_err(|_| Fault("missing"))?;
        part.waiting.end(None, 0);
        assert_eq!(part.movie.lengths, [4500, 4500]);
        assert!(!part.interrupted);
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn a_backward_timestamp_preserves_the_valid_prefix() -> Result<()> {
        for time in [4500, 11250] {
            for picture in [FIRST, NEXT] {
                let mut video = Video::default();
                let (tx, mut rx) = mpsc::channel(2);
                assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
                for at in [4500, 9000, 13500] {
                    assert_eq!(video.accept(NEXT, at, true, false, &tx)?, Step::Frame);
                }
                assert_eq!(
                    video.accept(picture, time, true, false, &tx),
                    Err(Fault("loss"))
                );
                let prefix = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
                prefix.waiting.end(None, 0);
                assert_eq!(prefix.movie.lengths, [4500; 4]);
                assert!(!prefix.interrupted);
                assert_eq!(video.accept(NEXT, 22_500, true, false, &tx)?, Step::Waiting);
                assert_eq!(video.accept(FIRST, 27_000, true, false, &tx)?, Step::Frame);
                assert_eq!(video.accept(NEXT, 31_500, true, false, &tx)?, Step::Frame);
                video.finish(&tx)?;
                let part = rx.try_recv().map_err(|_| Fault("missing"))?;
                part.waiting.end(None, 0);
                assert!(part.interrupted);
                assert_eq!(part.movie.lengths, [4500; 2]);
                assert!(rx.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn a_conflicting_timestamp_needs_an_independent_picture() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        let mut video = Video::default();
        assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 4500, true, false, &tx)?, Step::Frame);
        let mut conflicting = NEXT.to_vec();
        conflicting.push(1);
        assert_eq!(
            video.accept(&conflicting, 4500, true, false, &tx),
            Err(Fault("loss"))
        );
        assert_eq!(video.accept(NEXT, 9000, true, false, &tx)?, Step::Waiting);
        let prefix = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
        prefix.waiting.end(None, 0);
        assert_eq!(prefix.movie.lengths, [4500, 4500]);
        assert_eq!(video.accept(FIRST, 13_500, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 18_000, true, false, &tx)?, Step::Frame);
        video.finish(&tx)?;
        let part = rx.try_recv().map_err(|_| Fault("missing"))?;
        part.waiting.end(None, 0);
        assert!(part.interrupted);
        assert_eq!(part.movie.lengths, [4500, 4500]);
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn a_sustained_rate_change_keeps_every_frame_at_its_original_time() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        let mut video = Video::default();
        let mut times = vec![0, 4500, 9000, 13_500, 18_000, 22_500];
        times.extend((2..=8).map(|n| n * 22_500));
        for &time in &times {
            let data = if time == 0 || time == 180_000 {
                FIRST
            } else {
                NEXT
            };
            assert_eq!(
                video.process(
                    &Packet {
                        data: data.into(),
                        stamp: crate::camera::audio::Anchor {
                            time,
                            arrived: Instant::now(),
                            sender: None
                        },
                        contiguous: true,
                    },
                    false,
                    &tx
                )?,
                Step::Frame
            );
        }
        let part = rx.try_recv().map_err(|_| Fault("missing"))?;
        part.waiting.end(None, 0);
        assert!(!part.interrupted);
        assert_eq!(part.movie.frames.len(), 12);
        assert_eq!(part.movie.duration(), 180_000);
        assert_eq!(
            part.movie.lengths,
            [
                4500, 4500, 4500, 4500, 4500, 22_500, 22_500, 22_500, 22_500, 22_500, 22_500,
                22_500
            ]
        );
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn an_outlying_interval_keeps_the_prefix_and_the_next_independent_picture() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        for next in [FIRST, NEXT] {
            for delta in [18_000, 22_500] {
                let mut video = Video::default();
                let push = |video: &mut Video, time, data: &'static [u8]| {
                    video.process(
                        &Packet {
                            stamp: crate::camera::audio::Anchor {
                                time,
                                arrived: Instant::now(),
                                sender: None,
                            },
                            data: data.into(),
                            contiguous: true,
                        },
                        false,
                        &tx,
                    )
                };
                assert_eq!(push(&mut video, 0, FIRST)?, Step::Frame);
                for time in [4500, 9000, 13_500] {
                    assert_eq!(push(&mut video, time, NEXT)?, Step::Frame);
                }
                let at = 13_500 + delta;
                let result = push(&mut video, at, next);
                if delta == 18_000 {
                    assert_eq!(result?, Step::Frame);
                    if next == NEXT {
                        video.finish(&tx)?;
                    }
                    let part = rx.try_recv().map_err(|_| Fault("missing"))?;
                    part.waiting.end(None, 0);
                    assert_eq!(part.movie.lengths[3], u32::try_from(delta)?);
                    assert!(!part.interrupted);
                    continue;
                }
                let key_time = if next == FIRST {
                    assert_eq!(result?, Step::Recovered);
                    at
                } else {
                    assert_eq!(result?, Step::Frame);
                    assert_eq!(push(&mut video, at + 4500, NEXT)?, Step::Frame);
                    assert!(rx.is_empty());
                    assert_eq!(push(&mut video, at + 9000, FIRST)?, Step::Frame);
                    at + 9000
                };
                let first = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
                first.waiting.end(None, 0);
                if next == NEXT {
                    assert_eq!(first.movie.lengths, [4500, 4500, 4500, 22500, 4500, 4500]);
                    assert_eq!(first.holds, [[18000, 36000]]);
                } else {
                    assert_eq!(first.movie.lengths, [4500; 4]);
                    assert_eq!(first.holds, Vec::<[u64; 2]>::new());
                }
                assert!(!first.interrupted);
                assert_eq!(video.group.frames[0].time, key_time);
                assert_eq!(push(&mut video, key_time + 4500, NEXT)?, Step::Frame);
                video.finish(&tx)?;
                let last = rx.try_recv().map_err(|_| Fault("missing"))?;
                last.waiting.end(None, 0);
                assert_eq!(last.interrupted, next == FIRST);
                assert_eq!(last.movie.lengths, [4500; 2]);
                assert!(rx.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn transport_end_keeps_received_sound_without_inventing_new_pictures() -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = Instant::now();
        for (ended, packets, kept, duration) in [
            (true, 4, 4, 21_600),
            (true, 10, 10, 54_000),
            (true, 90, 71, 381_600),
            (false, 10, 4, 21_600),
        ] {
            let (tx, mut rx) = mpsc::channel(2);
            let mut video = Video::default();
            for n in 0u8..packets {
                let arrived = now + Duration::from_millis(u64::from(n) * 60);
                let time = i64::from(n) * 2880;
                let stamp = Anchor {
                    time,
                    arrived,
                    sender: Some(time),
                };
                video.group.audio.packet(stamp, &[0x18, n])?;
                if n < 4 {
                    let frame = Packet {
                        stamp: Anchor {
                            time: i64::from(n) * 5400,
                            ..stamp
                        },
                        data: if n == 0 { FIRST } else { NEXT }.into(),
                        contiguous: true,
                    };
                    assert_eq!(video.process(&frame, false, &tx)?, Step::Frame);
                }
            }
            if ended {
                video.disconnected(&tx)?;
            } else {
                video.finish(&tx)?;
            }
            let part = rx.try_recv().map_err(|_| Fault("tail"))?;
            part.waiting.end(None, 0);
            assert_eq!(part.movie.frames.len(), 4);
            assert_eq!(part.source_audio, u64::from(kept) * 2880);
            assert_eq!(part.movie.duration(), duration);
            assert_eq!(
                part.holds,
                if duration > 21_600 {
                    vec![[21_600, duration]]
                } else {
                    Vec::new()
                }
            );
            let sound = part.movie.sound.ok_or(Fault("audio"))?;
            assert_eq!(
                sound.packets.iter().map(|p| p[1]).collect::<Vec<_>>(),
                (0..kept).collect::<Vec<u8>>()
            );
            assert!(rx.is_empty());
        }
        Ok(())
    }

    #[test]
    fn sound_preserved_at_a_late_key_stops_at_the_next_picture_the_last_packet_or_the_limit()
    -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = Instant::now();
        for (key, packets, kept, until) in [
            (8, 4, 4, 21_600),
            (8, 6, 6, 32_400),
            (8, 10, 8, 43_200),
            (25, 25, 25, 135_000),
            (100, 90, 71, 381_600),
        ] {
            let (tx, mut rx) = mpsc::channel(2);
            let mut video = Video::default();
            let picture = |at: i64, key: bool| Packet {
                stamp: Anchor {
                    time: at * 5400,
                    arrived: now + Duration::from_millis(at.unsigned_abs() * 60),
                    sender: Some(at * 2880),
                },
                data: if key { FIRST } else { NEXT }.into(),
                contiguous: true,
            };
            for n in 0..4 {
                assert_eq!(video.process(&picture(n, n == 0), false, &tx)?, Step::Frame);
            }
            for n in 0..packets {
                let time = i64::from(n) * 2880;
                video.group.audio.packet(
                    Anchor {
                        time,
                        arrived: now + Duration::from_millis(u64::from(n) * 60),
                        sender: Some(time),
                    },
                    &[0x18, n],
                )?;
            }
            assert_eq!(
                video.process(&picture(key, true), false, &tx)?,
                Step::Recovered
            );
            let prefix = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
            prefix.waiting.end(None, 0);
            assert_eq!(prefix.movie.frames.len(), 4);
            assert_eq!(prefix.movie.duration(), until);
            assert_eq!(
                prefix.holds,
                if until > 21_600 {
                    vec![[21_600, until]]
                } else {
                    Vec::new()
                }
            );
            let sound = prefix.movie.sound.ok_or(Fault("audio"))?;
            assert_eq!(prefix.source_audio, u64::from(kept) * 2880);
            assert_eq!(
                sound.packets.iter().map(|p| p[1]).collect::<Vec<_>>(),
                (0..kept).collect::<Vec<u8>>()
            );
            if packets == 10 {
                assert_eq!(
                    video.process(&picture(key + 1, false), false, &tx)?,
                    Step::Frame
                );
                video.finish(&tx)?;
                let next = rx.try_recv().map_err(|_| Fault("tail"))?;
                next.waiting.end(None, 0);
                assert!(next.interrupted);
                assert_eq!(
                    next.movie
                        .sound
                        .ok_or(Fault("audio"))?
                        .packets
                        .iter()
                        .map(|p| p[1])
                        .collect::<Vec<u8>>(),
                    [8, 9]
                );
            }
            assert!(rx.is_empty());
        }
        Ok(())
    }

    #[test]
    fn a_camera_clock_gap_preserves_sound_and_marks_the_missing_pictures() -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        let (tx, mut rx) = mpsc::channel(2);
        for next in [FIRST, NEXT] {
            let mut video = Video::default();
            video.group.audio.video(stamp(0));
            for i in 0..80u8 {
                video
                    .group
                    .audio
                    .packet(stamp(i64::from(i) * 960), &[0xf8, i])?;
            }
            let push = |video: &mut Video, time, data: &'static [u8]| {
                video.process(
                    &Packet {
                        stamp: stamp(time),
                        data: data.into(),
                        contiguous: true,
                    },
                    false,
                    &tx,
                )
            };
            assert_eq!(push(&mut video, 0, FIRST)?, Step::Frame);
            assert_eq!(push(&mut video, 4500, NEXT)?, Step::Frame);
            let boundary = push(&mut video, 135_000, next);
            if next == NEXT {
                assert_eq!(boundary?, Step::Frame);
                assert_eq!(push(&mut video, 139_500, NEXT)?, Step::Frame);
                video.finish(&tx)?;
                let part = rx.try_recv().map_err(|_| Fault("missing"))?;
                part.waiting.end(None, 0);
                assert_eq!(part.movie.lengths, [4500, 130_500, 4500, 4500]);
                assert_eq!(part.holds, [[9000, 135_000]]);
                assert_eq!(part.source_audio, 76_800);
                assert!(rx.is_empty());
                continue;
            }
            let first = rx.try_recv().map_err(|_| Fault("lost_prefix"))?;
            first.waiting.end(None, 0);
            assert!(!first.interrupted);
            assert_eq!(first.movie.lengths, [4500, 130_500]);
            assert_eq!(first.holds, [[9000, 135_000]]);
            assert_eq!(first.source_audio, 72_000);
            assert_eq!(
                first
                    .movie
                    .sound
                    .ok_or(Fault("audio"))?
                    .packets
                    .iter()
                    .map(|b| b[1])
                    .collect::<Vec<_>>(),
                (0..75).collect::<Vec<u8>>()
            );
            assert_eq!(boundary?, Step::Recovered);
            assert_eq!(push(&mut video, 139_500, NEXT)?, Step::Frame);
            video.finish(&tx)?;
            let after = rx.try_recv().map_err(|_| Fault("missing"))?;
            after.waiting.end(None, 0);
            assert!(after.interrupted);
            assert_eq!(after.movie.lengths, [4500, 4500]);
            assert_eq!(after.source_audio, 4800);
            let sound = after.movie.sound.ok_or(Fault("missing"))?;
            assert_eq!(
                sound.packets.iter().map(|b| b[1]).collect::<Vec<_>>(),
                [75, 76, 77, 78, 79]
            );
            assert!(rx.is_empty());
        }
        Ok(())
    }

    #[test]
    fn the_stall_does_not_extend_the_last_frame_at_disconnect() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(1);
        let mut video = Video::default();
        video.accept(FIRST, 0, true, false, &tx)?;
        video.accept(NEXT, 4500, true, false, &tx)?;
        video.accept(NEXT, 112_500, true, false, &tx)?;
        video.finish(&tx)?;
        let p = rx.try_recv().map_err(|_| Fault("missing"))?;
        p.waiting.end(None, 0);
        assert_eq!(p.movie.lengths, [4500, 108_000, 4500]);
        assert_eq!(p.holds, [[9000, 112_500]]);
        Ok(())
    }

    #[test]
    fn a_clock_reset_at_an_independent_picture_starts_a_fresh_decodable_run() -> Result<()> {
        use crate::camera::audio::Anchor;
        let (tx, mut rx) = mpsc::channel(3);
        let mut video = Video::default();
        let mut push = |time, data: &'static [u8]| {
            video.process(
                &Packet {
                    stamp: Anchor {
                        time,
                        arrived: Instant::now(),
                        sender: None,
                    },
                    data: data.into(),
                    contiguous: true,
                },
                false,
                &tx,
            )
        };
        assert_eq!(push(90_000, FIRST)?, Step::Frame);
        assert_eq!(push(94_500, NEXT)?, Step::Frame);
        assert_eq!(push(0, FIRST)?, Step::Recovered);
        assert_eq!(push(4500, NEXT)?, Step::Frame);
        video.finish(&tx)?;
        let mut kept = Vec::new();
        while let Ok(p) = rx.try_recv() {
            p.waiting.end(None, 0);
            kept.push((p.interrupted, p.start, p.movie.frames.len()));
        }
        assert_eq!(kept, [(false, 90_000, 2), (true, 0, 2)]);
        Ok(())
    }

    #[test]
    fn a_contiguous_delivery_after_a_clock_stall_preserves_the_dependent_frames_and_sound()
    -> Result<()> {
        use crate::camera::audio::Anchor;
        let (tx, mut rx) = mpsc::channel(3);
        let mut video = Video::default();
        let now = Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        for i in 0..100u8 {
            video
                .group
                .audio
                .packet(stamp(i64::from(i) * 960), &[0xf8, i])?;
        }
        let mut push = |time, data: &'static [u8]| {
            video.process(
                &Packet {
                    stamp: stamp(time),
                    data: data.into(),
                    contiguous: true,
                },
                false,
                &tx,
            )
        };
        assert_eq!(push(0, FIRST)?, Step::Frame);
        for at in [4500, 9000, 13_500, 121_500, 126_000, 130_500] {
            assert_eq!(push(at, NEXT)?, Step::Frame);
        }
        assert_eq!(push(135_000, FIRST)?, Step::Frame);
        let p = rx.try_recv().map_err(|_| Fault("missing"))?;
        p.waiting.end(None, 0);
        assert_eq!(p.movie.frames.len(), 7);
        assert_eq!(
            p.movie.lengths,
            [4500, 4500, 4500, 108_000, 4500, 4500, 4500]
        );
        assert_eq!(p.source_audio, 72_000);
        assert_eq!(p.holds, [[18_000, 121_500]]);
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn a_self_contained_key_after_loss_can_be_used_immediately() -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = Instant::now();
        let (tx, mut rx) = mpsc::channel(2);
        for data in [FIRST, &FIRST[FIRST.len() - 9..], NEXT] {
            let mut video = Video::default();
            assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
            let packet = Packet {
                stamp: Anchor {
                    time: 9000,
                    arrived: now,
                    sender: None,
                },
                data: data.into(),
                contiguous: false,
            };
            let result = video.process(&packet, false, &tx);
            if data != FIRST {
                assert_eq!(result, Err(Fault("loss")));
                assert!(video.group.frames.is_empty());
                continue;
            }
            assert_eq!(result, Ok(Step::Recovered));
            assert_eq!(video.group.began, Some(now));
            assert_eq!(video.accept(NEXT, 13_500, true, false, &tx)?, Step::Frame);
            video.finish(&tx)?;
            let fresh = rx.try_recv().map_err(|_| Fault("missing"))?;
            fresh.waiting.end(None, 0);
            assert!(fresh.interrupted);
            assert_eq!(fresh.movie.lengths, [4500, 4500]);
        }
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn a_gap_discards_dependent_pictures_until_an_independent_frame() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        let mut video = Video::default();
        assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
        assert_eq!(
            video.accept(NEXT, 9000, false, false, &tx),
            Err(Fault("loss"))
        );
        assert_eq!(video.accept(NEXT, 18000, true, false, &tx)?, Step::Waiting);
        assert_eq!(video.accept(FIRST, 27000, true, false, &tx)?, Step::Frame);
        assert!(rx.is_empty());
        assert_eq!(video.accept(NEXT, 36000, true, false, &tx)?, Step::Frame);
        video.finish(&tx)?;
        let group = rx.try_recv().map_err(|_| Fault("no_video"))?;
        group.waiting.end(None, 0);
        assert_eq!(group.movie.lengths, [9000, 9000]);
        assert!(group.interrupted);
        Ok(())
    }

    #[test]
    fn a_missing_time_range_cannot_be_reused_on_the_next_key_frame() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        let mut video = Video::default();
        assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 9000, true, false, &tx)?, Step::Frame);
        assert_eq!(
            video.accept(FIRST, 135_000, true, false, &tx),
            Err(Fault("loss"))
        );
        assert_eq!(
            video.accept(NEXT, 144_000, true, false, &tx)?,
            Step::Waiting
        );
        let prefix = rx.try_recv().map_err(|_| Fault("missing"))?;
        prefix.waiting.end(None, 0);
        assert_eq!(prefix.movie.lengths, [9000, 9000]);
        assert!(rx.is_empty());
        assert_eq!(video.accept(FIRST, 153_000, true, false, &tx)?, Step::Frame);
        assert_eq!(video.group.frames[0].time, 153_000);
        assert_eq!(video.accept(NEXT, 162_000, true, false, &tx)?, Step::Frame);
        assert_eq!(video.accept(FIRST, 171_000, true, false, &tx)?, Step::Frame);
        let group = rx.try_recv().map_err(|_| Fault("no_video"))?;
        group.waiting.end(None, 0);
        assert!(group.interrupted);
        assert_eq!(group.movie.frames[0].time, 0);
        assert_eq!(group.movie.frames[1].time, 9000);
        assert_eq!(group.movie.lengths, [9000, 9000]);
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn a_timing_fault_during_compaction_keeps_the_saved_files_and_accepts_the_next_group()
    -> Result<()> {
        use crate::{
            library::{Library, Target},
            verify::Preview,
        };
        use std::fs;
        let root = std::env::temp_dir().join(super::super::random_id()?);
        fs::create_dir(&root)?;
        {
            let library = Library::open(&root, true)?;
            let id = library.add("Door", "ring", "ringLive", "ring:fixture", "", None)?;
            let session = library.session(id, true)?;
            let (tx, mut rx) = mpsc::channel(1);
            let mut video = Video::default();
            let preview = Preview {
                samples: axum::body::Bytes::new(),
                poster: b"thumbnail".as_slice().into(),
                depth: 8,
            };
            let mut parts = Vec::new();
            video.accept(FIRST, 0, true, false, &tx)?;
            for i in 0..3 {
                video.accept(NEXT, 180_000 * i + 90_000, true, false, &tx)?;
                video.accept(FIRST, 180_000 * (i + 1), true, false, &tx)?;
                let mut group = rx.try_recv().map_err(|_| Fault("no_video"))?;
                group.waiting.end(None, 0);
                let mut track = crate::media::sound::Sound::default();
                for n in 0..[35, 31, 34][usize::try_from(i)?] {
                    track.push(axum::body::Bytes::from(vec![0x18, n]), 2880)?;
                }
                group.movie.sound = Some(track);
                let archive = preview.archive(&group.movie)?;
                parts.push(library.store(Target::Capture(id, session), &archive, &[])?);
                if i == 1 {
                    assert!(library.consolidate(&parts)?.is_none());
                    assert!(crate::observe::saw_incident("preserve_parts", "timing"));
                    assert_eq!(library.list()?.0[0].count, 2);
                }
            }
            for clip in &parts {
                assert!(library.open_file(clip.id, false).is_ok());
            }
        }
        assert_eq!(Library::open(&root, true)?.list()?.0[0].count, 3);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn stored_fragments_keep_their_sound_after_consolidation_and_restart() -> Result<()> {
        use crate::{
            camera::audio::Anchor,
            library::{Library, Target},
            verify::Preview,
        };
        use std::{fs, time::Instant};
        let root = std::env::temp_dir().join(super::super::random_id()?);
        fs::create_dir(&root)?;
        let merged;
        {
            let library = Library::open(&root, true)?;
            let id = library.add("Door", "ring", "ringLive", "ring:fixture", "", None)?;
            let session = library.session(id, false)?;
            let mut parts = Vec::new();
            let (tx, mut rx) = mpsc::channel(1);
            let mut video = Video::default();
            let now = Instant::now();
            let stamp = |time| Anchor {
                time,
                arrived: now,
                sender: None,
            };
            video.group.audio.video(stamp(0));
            assert_eq!(video.accept(FIRST, 0, true, false, &tx)?, Step::Frame);
            for n in 0..3 {
                for i in 0..10 {
                    let packet = u8::try_from(n * 10 + i)?;
                    video
                        .group
                        .audio
                        .packet(stamp(i64::from(packet) * 960), &[0xf8, packet])?;
                }
                assert_eq!(
                    video.accept(NEXT, n * 18000 + 9000, true, false, &tx)?,
                    Step::Frame
                );
                assert_eq!(
                    video.accept(FIRST, (n + 1) * 18000, true, false, &tx)?,
                    Step::Frame
                );
                let group = rx.try_recv().map_err(|_| Fault("no_video"))?;
                group.waiting.end(None, 0);
                let preview = Preview {
                    samples: axum::body::Bytes::new(),
                    poster: b"thumbnail".as_slice().into(),
                    depth: 8,
                };
                let mut checked = preview.archive(&group.movie)?;
                checked.timing = Some(crate::library::Timing {
                    start_ms: 1000 + u64::try_from(n)? * 185,
                    end_ms: None,
                    before_ms: if n == 0 { 325 } else { 0 },
                    interrupted: n == 0,
                    fill_ms: 0,
                    silent: false,
                    holds: if n == 1 {
                        vec![[9000, 13500]]
                    } else {
                        Vec::new()
                    },
                });
                parts.push(library.store(Target::Capture(id, session), &checked, &[])?);
            }
            merged = library.consolidate(&parts)?.ok_or(Fault("unmerged"))?.id;
            assert_eq!(library.list()?.0[0].count, 1);
        }
        {
            let library = Library::open(&root, true)?;
            let row = library
                .clips(0, 0, 9_000_000_000_000, i64::MAX, 1)?
                .pop()
                .ok_or(Fault("missing"))?;
            let timing = row.timing.ok_or(Fault("missing"))?;
            assert_eq!(timing.holds, [[27_000, 31_500]]);
            assert_eq!(timing.before_ms, 325);
            assert_eq!(timing.start_ms, 1000);
            assert_eq!(timing.end_ms, Some(1570));
            let (_, movie) = library.confirmed(merged)?;
            assert_eq!(movie.duration(), 54_000);
            assert_eq!(movie.frames.len(), 6);
            let audio = movie.sound.ok_or(Fault("missing"))?;
            assert_eq!(audio.ticks(), 28_800);
            assert_eq!(audio.packets.len(), 30);
            for (n, packet) in audio.packets.iter().enumerate() {
                assert_eq!(packet.as_ref(), &[0xf8, u8::try_from(n)?]);
            }
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn preview_begins_at_idr_and_preserves_capture_times() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(1);
        let mut video = Video::default();
        assert_eq!(video.accept(NEXT, 0, false, true, &tx)?, Step::Waiting);
        assert_eq!(video.accept(FIRST, 9000, true, true, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 18000, true, true, &tx)?, Step::Frame);
        assert!(rx.is_empty());
        assert_eq!(video.accept(FIRST, 30000, true, true, &tx)?, Step::Preview);
        let clip = rx.try_recv().map_err(|_| Fault("no_video"))?;
        clip.waiting.end(None, 0);
        let movie = clip.movie;
        assert_eq!(movie.lengths, [9000, 12000]);
        assert_eq!(
            movie.frames[0].data.as_ref(),
            &[0, 0, 0, 5, 0x65, 0xb8, 0x25, 0x13, 0xc0]
        );
        assert_eq!(movie.frames[1].time, 9000);
        assert!(!movie.frames[1].key);
        assert_eq!((movie.format.width, movie.format.height), (16, 16));
        assert_eq!(movie.format.mime(), "avc1.42c00a");
        let packed = crate::media::parse(&movie.mp4()?.into())?;
        assert_eq!(packed.lengths, [9000, 12000]);
        assert_eq!(packed.frames.len(), 2);
        assert_eq!(&movie.stream()?[4..8], b"ftyp");
        Ok(())
    }

    #[test]
    fn missing_parameter_sets_and_packet_loss_cannot_produce_a_clip() -> Result<()> {
        let (tx, rx) = mpsc::channel(1);
        let mut video = Video::default();
        assert_eq!(
            video.accept(&FIRST[FIRST.len() - 9..], 0, true, false, &tx),
            Err(Fault("format"))
        );
        assert_eq!(video.accept(FIRST, 9000, true, false, &tx)?, Step::Frame);
        assert_eq!(
            video.accept(NEXT, 18000, false, false, &tx),
            Err(Fault("loss"))
        );
        assert_eq!(video.accept(FIRST, 27000, true, false, &tx)?, Step::Frame);
        assert_eq!(
            video.accept(&[0, 0, 0, 1, 0x68, 3], 36000, true, false, &tx),
            Err(Fault("changed_profile"))
        );
        assert!(rx.is_empty());
        Ok(())
    }
}
