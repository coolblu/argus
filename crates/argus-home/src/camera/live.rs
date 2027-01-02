use super::{Bytes, Duration, Fault, Format, Frame, Movie, Result, audio::Audio, watch};
use std::collections::VecDeque;

const PART_TICKS: i64 = 16_200;

#[derive(Clone)]
pub(crate) struct Part {
    pub(crate) sequence: u64,
    end: i64,
    pub(crate) independent: bool,
    pub(crate) codec: String,
    pub(crate) bytes: Bytes,
    pub(crate) sound: bool,
    published: std::time::Instant,
    spacing: Option<Duration>,
}

impl Part {
    pub(crate) fn pacing(&self, now: std::time::Instant) -> String {
        let age = now.saturating_duration_since(self.published).as_millis();
        if let Some(spacing) = self.spacing {
            let spacing = spacing.as_millis();
            format!("part-age;dur={age}, part-interval;dur={spacing}")
        } else {
            format!("part-age;dur={age}")
        }
    }
}

#[derive(Default)]
struct Queue {
    sequence: u64,
    bytes: usize,
    parts: VecDeque<Part>,
    audio: super::audio::Coverage,
    video: super::ring::VideoReport,
    ticks: u64,
    last_end: Option<super::ring::Termination>,
    closed: bool,
    published: Option<std::time::Instant>,
}

impl Queue {
    fn push(&mut self, mut part: Part) {
        if self.closed {
            return;
        }
        part.spacing = self
            .published
            .replace(part.published)
            .and_then(|when| part.published.checked_duration_since(when));
        self.sequence += 1;
        part.sequence = self.sequence;
        self.bytes += part.bytes.len();
        self.parts.push_back(part);
        while self.bytes > 16 * 1024 * 1024 || self.parts.len() > 60 {
            let Some(old) = self.parts.pop_front() else {
                break;
            };
            self.bytes -= old.bytes.len();
        }
    }

    fn opening(&self, now: std::time::Instant) -> Option<Part> {
        if now.saturating_duration_since(self.published?) > Duration::from_millis(1200) {
            return None;
        }
        let last = self.parts.back()?;
        let mut size = 0;
        let mut start = None;
        for (n, part) in self.parts.iter().rev().enumerate() {
            size += part.bytes.len();
            if part.sequence + n as u64 != self.sequence
                || part.codec != last.codec
                || size > 2 * 1024 * 1024
            {
                break;
            }
            if part.independent {
                start = Some((self.parts.len() - n - 1, size));
                if n >= 2 {
                    break;
                }
            }
        }
        let (first, size) = start?;
        let mut data = Vec::with_capacity(size);
        for part in self.parts.range(first..) {
            data.extend_from_slice(&part.bytes);
        }
        Some(Part {
            bytes: data.into(),
            independent: true,
            ..last.clone()
        })
    }

    fn next(&self, after: u64) -> Option<Part> {
        if after > 0
            && let Some(part) = self
                .parts
                .iter()
                .find(|p| p.sequence == after.saturating_add(1))
        {
            return Some(part.clone());
        }
        if self.parts.back()?.sequence != self.sequence {
            return None;
        }
        self.parts
            .iter()
            .rev()
            .find(|p| p.independent && p.sequence > after)
            .cloned()
    }
}

#[derive(Clone)]
pub(super) struct Feed {
    queue: watch::Sender<Queue>,
    speaker: std::sync::Arc<std::sync::Mutex<super::talk::Speaker>>,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            queue: watch::channel(Queue::default()).0,
            speaker: std::sync::Arc::default(),
        }
    }
}

impl Feed {
    pub(super) fn speaker(&self) -> Result<std::sync::MutexGuard<'_, super::talk::Speaker>> {
        self.speaker.lock().map_err(|_| Fault("interrupted"))
    }

    pub(super) fn coverage(&self) -> (super::audio::Coverage, u64, super::ring::VideoReport) {
        let queue = self.queue.borrow();
        (queue.audio, queue.ticks, queue.video)
    }

    pub(super) fn note_recovery(&self, video: super::ring::VideoReport) {
        self.queue.send_if_modified(|q| {
            q.video = video;
            false
        });
    }

    pub(super) fn note_end(&self, end: super::ring::Termination) {
        self.queue.send_modify(|q| q.last_end = Some(end));
    }

    pub(super) fn last_end(&self) -> Option<super::ring::Termination> {
        self.queue.borrow().last_end
    }

    pub(super) fn interrupt(&self) {
        if let Ok(mut speaker) = self.speaker() {
            speaker.enable(false);
        }
        self.queue.send_modify(|q| {
            if q.parts
                .back()
                .is_some_and(|part| part.sequence == q.sequence)
            {
                q.sequence += 1;
            }
            q.published = None;
            q.ticks = 0;
            q.audio = super::audio::Coverage::default();
            q.video = super::ring::VideoReport::default();
        });
    }

    pub(super) fn close(&self) {
        self.interrupt();
        self.queue.send_modify(|q| {
            q.closed = true;
            q.bytes = 0;
            q.parts.clear();
        });
    }

    pub(super) fn opening(&self) -> Option<Part> {
        self.queue.borrow().opening(std::time::Instant::now())
    }

    pub(super) async fn read(&self, after: u64) -> Option<Part> {
        let mut rx = self.queue.subscribe();
        let wait = async {
            loop {
                {
                    let queue = rx.borrow_and_update();
                    if queue.closed {
                        return None;
                    }
                    if let Some(part) = queue.next(after) {
                        return Some(part);
                    }
                }
                rx.changed().await.ok()?;
            }
        };
        tokio::time::timeout(Duration::from_secs(2), wait)
            .await
            .ok()
            .flatten()
    }
}

struct Batch {
    frames: Vec<Frame>,
    end: i64,
    format: Option<Format>,
}

pub(super) struct Stream {
    pending: Option<(std::time::Instant, Batch)>,
    group_len: u32,
    previous_group_len: u32,
    part_start: Option<i64>,
    feed: Feed,
    pub(super) audio: Audio,
    pub(super) video: super::ring::VideoReport,
    frames: Vec<Frame>,
    format: Option<Format>,
    codec: String,
    decode: (u32, u32),
}

impl Stream {
    pub(super) fn new(feed: Feed) -> Self {
        Self {
            feed,
            pending: None,
            group_len: 0,
            previous_group_len: 0,
            part_start: None,
            audio: Audio::default(),
            video: super::ring::VideoReport::default(),
            frames: Vec::new(),
            format: None,
            codec: String::new(),
            decode: (0, 0),
        }
    }

    pub(super) fn reset(&mut self, end: Option<i64>) {
        if let Some((_, batch)) = self.pending.take()
            && end.is_some_and(|limit| batch.end <= limit)
            && let Err(error) = self.publish(batch)
        {
            crate::observe::incident("live_pack", error.0, None);
        }
        if let Some(end) = end {
            self.frames.retain(|frame| frame.time < end);
            if !self.frames.is_empty()
                && let Err(error) = self.emit(end, None)
            {
                crate::observe::incident("live_pack", error.0, None);
            }
        }
        self.frames.clear();
        self.group_len = 0;
        self.previous_group_len = 0;
        self.part_start = None;
        self.decode = (0, 0);
        self.format = None;
        self.audio.discontinuity();
        self.feed.queue.send_modify(|q| {
            if let Some(end) = end {
                let mut sequence = q.sequence;
                while let Some(part) = q.parts.back()
                    && part.sequence == sequence
                    && part.end > end
                {
                    q.bytes -= part.bytes.len();
                    q.parts.pop_back();
                    sequence -= 1;
                }
            } else {
                q.parts.clear();
                q.bytes = 0;
            }
            q.sequence += 1;
        });
    }

    pub(super) fn advance(&mut self, now: std::time::Instant) {
        if self.pending.as_ref().is_some_and(|(arrived, batch)| {
            now.saturating_duration_since(*arrived)
                >= Duration::from_millis(super::audio::MAX_WAIT_MS)
                || !self.audio.awaiting_packet(batch.end)
        }) && let Err(error) = self.flush_pending()
        {
            crate::observe::incident("live_pack", error.0, None);
            self.reset(None);
        }
    }

    pub(super) fn sound(&mut self, stamp: super::audio::Anchor, data: &[u8]) -> Result<()> {
        self.audio.packet(stamp, data)?;
        self.advance(stamp.arrived);
        if let Err(error) = self.release_ready(true) {
            crate::observe::incident("live_pack", error.0, None);
            self.reset(None);
        }
        Ok(())
    }

    fn release_ready(&mut self, from_audio: bool) -> Result<()> {
        let [first, .., last] = self.frames.as_slice() else {
            return Ok(());
        };
        let expected = self.group_len == self.previous_group_len;
        if !from_audio && !expected {
            return Ok(());
        }
        let ahead = self.audio.covers(last.time.saturating_add(PART_TICKS));
        if self.part_start.is_some() {
            if ahead && from_audio {
                self.part_start = None;
            }
            return Ok(());
        }
        if last.time.saturating_sub(first.time) < PART_TICKS / 2 {
            return Ok(());
        }
        let cut = first.time.saturating_add(PART_TICKS / 2);
        let index = self.frames.partition_point(|frame| frame.time < cut);
        if self.frames.len() - index < 2 {
            return Ok(());
        }
        let ready = if ahead {
            from_audio
        } else {
            expected
                && self.pending.is_none()
                && self.audio.covers(last.time)
                && self
                    .audio
                    .spans(first.time, self.frames[index].time, last.time)
        };
        if ready {
            let start = first.time;
            let rest = self.frames.split_off(index);
            self.emit(rest[0].time, None)?;
            self.frames = rest;
            if !ahead {
                self.part_start = Some(start);
            }
        }
        Ok(())
    }

    pub(super) fn picture(
        &mut self,
        frame: &Frame,
        format: &Format,
        arrived: std::time::Instant,
    ) -> Result<()> {
        if let Some(first) = self.frames.first()
            && (frame.key
                || frame
                    .time
                    .saturating_sub(self.part_start.unwrap_or(first.time))
                    >= PART_TICKS)
        {
            self.emit(frame.time, Some(arrived))?;
            self.part_start = None;
        }
        if frame.key {
            self.format = Some(format.clone());
        }
        if self.format.is_some() {
            if frame.key {
                self.previous_group_len = self.group_len;
                self.group_len = 0;
            }
            self.group_len = self.group_len.saturating_add(1);
            self.frames.push(frame.clone());
            self.release_ready(false)?;
        }
        Ok(())
    }

    fn flush_pending(&mut self) -> Result<()> {
        if let Some((_, batch)) = self.pending.take() {
            self.publish(batch)?;
        }
        Ok(())
    }

    fn emit(&mut self, end: i64, arrived: Option<std::time::Instant>) -> Result<()> {
        self.flush_pending()?;
        let frames = std::mem::take(&mut self.frames);
        let format = if frames[0].key {
            self.format.clone()
        } else {
            None
        };
        let batch = Batch {
            frames,
            end,
            format,
        };
        if let Some(arrived) = arrived
            && self.audio.awaiting_packet(end)
        {
            self.pending = Some((arrived, batch));
            return Ok(());
        }
        self.publish(batch)
    }

    fn publish(
        &mut self,
        Batch {
            frames,
            end,
            format,
        }: Batch,
    ) -> Result<()> {
        let start = frames[0].time;
        let independent = frames[0].key;
        let lengths = frames
            .iter()
            .map(|f| f.time)
            .skip(1)
            .chain([end])
            .zip(&frames)
            .map(|(t, f)| {
                u32::try_from(t.saturating_sub(f.time))
                    .ok()
                    .filter(|d| (1..=900_000).contains(d))
                    .ok_or(Fault("timing"))
            })
            .collect::<Result<Vec<_>>>()?;
        let length = lengths.iter().sum::<u32>();
        let mut audio = self.audio.take(start, u64::from(length))?;
        let sound = audio.is_some();
        if audio.is_none() {
            audio = Some(super::audio::quiet(length)?);
        }
        let ticks = audio.as_ref().map_or(0, crate::media::sound::Sound::ticks);
        let bytes = if independent {
            if self.decode.0 > u32::MAX - 120 * 90_000 || self.decode.1 > u32::MAX - 120 * 48_000 {
                self.decode = (0, 0);
            }
            let format = format.ok_or(Fault("format"))?;
            let mut movie = Movie::new(format, frames, 90_000, lengths)?;
            movie.sound = audio;
            self.codec = movie.codecs();
            movie.stream_at(self.decode)?
        } else {
            Movie::continuation(&frames, &lengths, audio.as_ref(), self.decode)?
        };
        self.decode.0 = self.decode.0.checked_add(length).ok_or(Fault("timing"))?;
        self.decode.1 = self.decode.1.checked_add(ticks).ok_or(Fault("timing"))?;
        let part = Part {
            published: std::time::Instant::now(),
            spacing: None,
            sequence: 0,
            end,
            independent,
            codec: self.codec.clone(),
            bytes: bytes.into(),
            sound,
        };
        self.feed.queue.send_modify(|q| {
            q.audio = self.audio.coverage;
            q.video = self.video;
            q.ticks += u64::from(ticks);
            q.push(part);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_format() -> Result<Format> {
        Format::h264(
            &[
                0x67, 0x42, 0xc0, 0x0a, 0xa6, 0x9e, 0x84, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0x52, 0x10,
            ],
            &[0x68, 0xce, 0x3c, 0x80],
        )
    }

    #[tokio::test]
    async fn partial_groups_have_continuous_decode_times_before_the_next_key() -> Result<()> {
        use crate::camera::audio::Anchor;
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        stream.audio.video(stamp(0));
        for n in 0..=4 {
            for i in 0..5 {
                stream
                    .audio
                    .packet(stamp((n * 5 + i) * 960), &[0xf8, 0xff, 0xfe])?;
            }
            stream.picture(
                &Frame {
                    time: n * 9000,
                    key: n == 0,
                    data: Bytes::from_static(&[0, 0, 0, 2, 0x41, 5]),
                },
                &format,
                std::time::Instant::now(),
            )?;
        }
        let first = feed.read(0).await.ok_or(Fault("missing"))?;
        assert_eq!(&first.bytes[4..8], b"ftyp");
        assert!(first.independent && first.sound);
        let next = feed.read(first.sequence).await.ok_or(Fault("missing"))?;
        assert_eq!(&next.bytes[4..8], b"moof");
        assert!(!next.independent && next.sound);
        let clocks = next
            .bytes
            .windows(12)
            .filter(|s| s.starts_with(b"tfdt"))
            .map(|s| u32::from_be_bytes([s[8], s[9], s[10], s[11]]))
            .collect::<Vec<_>>();
        assert_eq!(clocks, [18_000, 9_600]);
        Ok(())
    }

    #[test]
    fn a_delayed_keyframe_releases_ready_video_and_audio_once() -> Result<()> {
        use super::super::audio::Anchor;
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        let frame = |n: u8| {
            let key = n == 0 || n == 4;
            Frame {
                time: i64::from(n) * 4500,
                key,
                data: Bytes::from(vec![0, 0, 0, 2, if key { 0x65 } else { 0x41 }, n]),
            }
        };
        stream.audio.video(stamp(0));
        for n in 0..4 {
            stream.picture(&frame(n), &format, now)?;
        }
        for n in 0..4_u8 {
            stream.sound(stamp(i64::from(n) * 2880), &[0x18, n])?;
        }
        assert!(feed.opening().is_none());
        for n in 4..10_u8 {
            stream.sound(stamp(i64::from(n) * 2880), &[0x18, n])?;
        }
        let early = feed.opening().ok_or(Fault("stalled"))?;
        assert!(early.independent && early.sound);
        assert_eq!(stream.decode, (9000, 5760));
        for n in 4..=12 {
            stream.picture(&frame(n), &format, now)?;
        }
        let queue = feed.queue.borrow();
        assert_eq!(stream.decode, (54_000, 28_800));
        assert_eq!(queue.audio.used, queue.ticks);
        assert_eq!(queue.ticks, 28_800);
        assert_eq!(queue.parts.len(), 4);
        let mut video = Vec::new();
        let mut audio = Vec::new();
        for part in &queue.parts {
            assert!(part.sound);
            let data_start = part
                .bytes
                .windows(4)
                .position(|v| v == b"mdat")
                .ok_or(Fault("missing"))?
                + 4;
            let payload = &part.bytes[data_start..];
            for data in payload.windows(6) {
                if data[..4] == [0, 0, 0, 2] && matches!(data[4], 0x41 | 0x65) {
                    video.push(data[5]);
                }
            }
            for data in payload.windows(2) {
                if data[0] == 0x18 && data[1] < 10 {
                    audio.push(data[1]);
                }
            }
        }
        assert_eq!(video, (0..12).collect::<Vec<_>>());
        assert_eq!(audio, (0..10).collect::<Vec<_>>());
        Ok(())
    }

    #[test]
    fn a_key_interval_can_release_a_prefix_without_moving_the_next_boundary() -> Result<()> {
        use super::super::audio::Anchor;
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        for sound_first in [true, false] {
            let feed = Feed::default();
            let mut stream = Stream::new(feed.clone());
            stream.audio.video(stamp(0));
            let picture = |n| Frame {
                time: n * 4500,
                key: n == 0 || n == 4,
                data: Bytes::from(vec![
                    0,
                    0,
                    0,
                    2,
                    if n == 0 || n == 4 { 0x65 } else { 0x41 },
                    5,
                ]),
            };
            for n in 0..4 {
                stream.sound(stamp(n * 2880), &[0x18, 5])?;
                stream.picture(&picture(n), &format, now)?;
            }
            stream.picture(&picture(4), &format, now)?;
            assert_eq!(stream.decode, (18000, 8640));
            for send_sound in [sound_first, !sound_first] {
                if send_sound {
                    for n in 4..6 {
                        stream.sound(stamp(n * 2880), &[0x18, 5])?;
                    }
                } else {
                    for n in 5..8 {
                        stream.picture(&picture(n), &format, now)?;
                    }
                }
                if send_sound == sound_first {
                    assert_eq!(feed.queue.borrow().sequence, 1);
                }
            }
            let q = feed.queue.borrow();
            assert_eq!(q.sequence, 2);
            assert!(q.parts[1].sound && q.parts[1].independent);
            assert_eq!(stream.decode, (27000, 14400));
            drop(q);
            stream.sound(stamp(6 * 2880), &[0x18, 5])?;
            stream.picture(&picture(8), &format, now)?;
            let q = feed.queue.borrow();
            assert_eq!(q.sequence, 3);
            assert!(q.parts.iter().all(|p| p.sound));
            assert_eq!(q.audio.used, 20160);
            assert_eq!(stream.decode, (36000, 20160));
        }
        Ok(())
    }

    #[test]
    fn an_unexpected_delta_after_a_prefix_still_follows_advancing_audio() -> Result<()> {
        use super::super::audio::Anchor;
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        stream.audio.video(stamp(0));
        stream.group_len = 4;
        let picture = |n| Frame {
            time: n * 4500,
            key: n == 0,
            data: Bytes::from(vec![0, 0, 0, 2, if n == 0 { 0x65 } else { 0x41 }, 5]),
        };
        for n in 0..4 {
            stream.sound(stamp(n * 2880), &[0x18, 5])?;
            stream.picture(&picture(n), &format, now)?;
        }
        assert_eq!(stream.decode, (9000, 5760));
        for n in 4..6 {
            stream.sound(stamp(n * 2880), &[0x18, 5])?;
        }
        for n in 4..6 {
            stream.picture(&picture(n), &format, now)?;
        }
        assert_eq!(stream.decode, (9000, 5760));
        stream.picture(&picture(6), &format, now)?;
        assert_eq!(stream.decode, (27000, 14400));
        assert_eq!(feed.queue.borrow().audio.used, 14400);
        Ok(())
    }

    #[test]
    fn a_short_tail_never_creates_a_silent_part() -> Result<()> {
        use super::super::audio::Anchor;
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        stream.audio.video(stamp(0));
        for n in 0..3 {
            stream.sound(stamp(n * 2880), &[0x18, 5])?;
        }
        stream.group_len = 6;
        for n in 0..=6 {
            let key = n == 0 || n == 6;
            let frame = Frame {
                time: n * 2250,
                key,
                data: Bytes::from(vec![0, 0, 0, 2, if key { 0x65 } else { 0x41 }, 5]),
            };
            stream.picture(&frame, &format, now)?;
        }
        let queue = feed.queue.borrow();
        assert_eq!(queue.parts.len(), 1);
        assert!(queue.parts.iter().all(|part| part.sound));
        assert_eq!(queue.ticks, 5760);
        assert_eq!(queue.audio.used, queue.ticks);
        assert_eq!(stream.decode.0, 13_500);
        Ok(())
    }

    #[test]
    fn a_break_after_an_early_part_forgets_the_old_key_interval() -> Result<()> {
        use super::super::audio::Anchor;
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        stream.audio.video(stamp(0));
        let frame = |n: i64| Frame {
            time: n * 4500,
            key: n % 4 == 0,
            data: Bytes::from(vec![0, 0, 0, 2, if n % 4 == 0 { 0x65 } else { 0x41 }, 5]),
        };
        for n in 0..10 {
            stream.sound(stamp(n * 1920), &[0x10, 5])?;
        }
        for n in 0..8 {
            stream.picture(&frame(n), &format, now)?;
        }
        assert_eq!(stream.part_start, Some(18000));
        stream.reset(Some(36000));
        assert!(stream.part_start.is_none());
        assert_eq!(stream.previous_group_len, 0);
        assert_eq!(stream.group_len, 0);
        let sequence = feed.queue.borrow().sequence;
        for n in 10..15 {
            stream.sound(stamp(n * 1920), &[0x10, 5])?;
        }
        for n in 8..12 {
            stream.picture(&frame(n), &format, now)?;
        }
        assert_eq!(feed.queue.borrow().sequence, sequence);
        Ok(())
    }

    #[test]
    fn a_late_audio_start_cannot_split_off_a_silent_prefix() -> Result<()> {
        use super::super::audio::Anchor;
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        stream.audio.video(Anchor {
            time: 0,
            arrived: now,
            sender: None,
        });
        stream.group_len = 4;
        for n in 0..4 {
            let frame = Frame {
                time: n * 4500,
                key: n == 0,
                data: Bytes::from(vec![0, 0, 0, 2, if n == 0 { 0x65 } else { 0x41 }, 5]),
            };
            stream.picture(&frame, &format, now)?;
        }
        let later = now + Duration::from_millis(120);
        stream.sound(
            Anchor {
                time: 5760,
                arrived: later,
                sender: None,
            },
            &[0x18, 5],
        )?;
        assert!(stream.audio.covers(13500));
        assert!(feed.opening().is_none());
        stream.reset(Some(18000));
        let q = feed.queue.borrow();
        assert_eq!(q.parts.len(), 1);
        assert!(q.parts[0].sound);
        assert_eq!(q.audio.used, 2880);
        Ok(())
    }

    #[test]
    fn pending_live_sound_respects_timeout_and_loss_boundary() -> Result<()> {
        use crate::camera::audio::Anchor;
        let now = std::time::Instant::now();
        let format = fixture_format()?;
        let key = |time| Frame {
            time,
            key: true,
            data: Bytes::from_static(&[0, 0, 0, 2, 0x65, 5]),
        };
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: Some(time),
        };
        let boundary = now + Duration::from_millis(400);
        for limit in [None, Some(18_000), Some(36_000)] {
            let feed = Feed::default();
            let mut stream = Stream::new(feed.clone());
            stream.audio.video(stamp(0));
            stream.picture(&key(0), &format, now)?;
            for i in 0..10 {
                stream.sound(stamp(i * 960), &[0xf8, 7])?;
            }
            stream.picture(&key(18_000), &format, now + Duration::from_millis(200))?;
            for i in 10..15 {
                stream.sound(stamp(i * 960), &[0xf8, 8])?;
            }
            stream.picture(&key(36_000), &format, boundary)?;
            stream.advance(boundary + Duration::from_millis(219));
            assert_eq!(feed.queue.borrow().parts.len(), 1);
            if limit.is_none() {
                stream.advance(boundary + Duration::from_millis(220));
            } else {
                stream.reset(limit);
            }
            stream.advance(boundary + Duration::from_secs(1));
            let queue = feed.queue.borrow();
            if limit == Some(18_000) {
                assert_eq!(queue.parts.len(), 1);
                assert_eq!(queue.ticks, 9600);
            } else {
                assert_eq!(queue.parts.len(), 2);
                assert_eq!(queue.parts[1].end, 36_000);
                assert_eq!(queue.audio.used, 14_400);
                assert_eq!(queue.ticks, 19_200);
            }
        }
        Ok(())
    }

    #[test]
    fn the_last_complete_frames_before_loss_stay_playable_with_audio() -> Result<()> {
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let stamp = |time| super::super::audio::Anchor {
            time,
            arrived: std::time::Instant::now(),
            sender: Some(0),
        };
        stream.audio.video(stamp(0));
        for i in 0..15 {
            stream.audio.packet(stamp(i * 960), &[0xf8, 5])?;
        }
        for n in 0..6 {
            stream.picture(
                &Frame {
                    time: n * 4500,
                    key: n == 0,
                    data: Bytes::from_static(&[0, 0, 0, 2, 0x41, 5]),
                },
                &format,
                std::time::Instant::now(),
            )?;
        }
        let first = feed.opening().ok_or(Fault("missing"))?;
        assert_eq!(first.sequence, 1);
        stream.reset(Some(27_000));
        let queue = feed.queue.borrow();
        let tail = queue.next(first.sequence).ok_or(Fault("lost_tail"))?;
        assert!(!tail.independent && tail.sound);
        assert_eq!(tail.sequence, 2);
        assert_eq!(queue.audio.used, 14_400);
        assert_eq!(queue.ticks, 14_400);
        assert!(queue.next(tail.sequence).is_none());
        assert!(queue.opening(std::time::Instant::now()).is_none());
        drop(queue);
        feed.interrupt();
        assert!(feed.queue.borrow().next(first.sequence).is_some());
        assert!(feed.opening().is_none());
        Ok(())
    }

    #[test]
    fn live_track_survives_a_gap_at_a_key_frame() -> Result<()> {
        use crate::camera::audio::Anchor;
        let feed = Feed::default();
        let mut stream = Stream::new(feed.clone());
        let format = fixture_format()?;
        let now = std::time::Instant::now();
        let stamp = |time| Anchor {
            time,
            arrived: now,
            sender: None,
        };
        stream.audio.video(stamp(0));
        for n in 0..=6 {
            if !(2..4).contains(&n) {
                for i in 0..5 {
                    stream.audio.packet(stamp((n * 5 + i) * 960), &[0xf8, 5])?;
                }
            }
            stream.picture(
                &Frame {
                    time: n * 9000,
                    key: n % 2 == 0,
                    data: Bytes::from_static(&[0, 0, 0, 2, 0x65, 5]),
                },
                &format,
                std::time::Instant::now(),
            )?;
        }
        let queue = feed.queue.borrow();
        assert_eq!(queue.parts.len(), 3);
        let parts = &queue.parts;
        assert!(parts[0].sound && !parts[1].sound && parts[2].sound);
        let clocks = parts[2]
            .bytes
            .windows(12)
            .filter(|s| s.starts_with(b"tfdt"))
            .map(|s| u32::from_be_bytes([s[8], s[9], s[10], s[11]]))
            .collect::<Vec<_>>();
        assert_eq!(clocks, [36_000, 19_200]);
        for part in parts {
            assert!(part.independent && part.codec.ends_with(",opus"));
            assert!(part.bytes.windows(4).any(|s| s == b"Opus"));
        }
        drop(queue);
        for i in 0..10 {
            stream.audio.packet(stamp((40 + i) * 960), &[0xf8, 7])?;
        }
        stream.reset(None);
        stream.audio.video(stamp(72_000));
        for time in [72_000, 90_000] {
            stream.picture(
                &Frame {
                    time,
                    key: true,
                    data: Bytes::from_static(&[0, 0, 0, 2, 0x65, 5]),
                },
                &format,
                std::time::Instant::now(),
            )?;
        }
        let queue = feed.queue.borrow();
        assert_eq!(queue.parts.len(), 1);
        let fresh = &queue.parts[0];
        assert!(fresh.independent && fresh.sound);
        assert_eq!(fresh.sequence, 5);
        Ok(())
    }

    #[test]
    fn waiting_viewers_can_drain_before_a_break_without_replaying_it_on_join() -> Result<()> {
        let mut q = Queue::default();
        let origin = std::time::Instant::now();
        let part = |byte: u8, independent| Part {
            published: origin + Duration::from_millis(u64::from(byte) * 200),
            spacing: None,
            sequence: 0,
            end: 0,
            independent,
            codec: "avc1".to_owned(),
            bytes: Bytes::from(vec![byte]),
            sound: false,
        };
        q.push(part(1, true));
        q.push(part(2, false));
        assert_eq!(
            q.next(0)
                .ok_or(Fault("missing"))?
                .pacing(origin + Duration::from_millis(401)),
            "part-age;dur=201"
        );
        assert_eq!(
            q.next(1)
                .ok_or(Fault("missing"))?
                .pacing(origin + Duration::from_millis(412)),
            "part-age;dur=12, part-interval;dur=200"
        );
        q.sequence += 1;
        assert_eq!(q.next(1).ok_or(Fault("missing"))?.bytes.as_ref(), [2]);
        assert!(q.next(0).is_none());
        assert!(q.opening(std::time::Instant::now()).is_none());
        q.push(part(4, true));
        q.push(part(5, false));
        let opening = q
            .opening(std::time::Instant::now())
            .ok_or(Fault("missing"))?;
        assert_eq!(opening.bytes.as_ref(), [4, 5]);
        assert_eq!(q.next(1).ok_or(Fault("missing"))?.sequence, 2);
        assert_eq!(q.next(2).ok_or(Fault("missing"))?.sequence, 4);
        Ok(())
    }

    #[test]
    fn a_new_view_gets_a_recent_decodable_run_in_one_response() -> Result<()> {
        let mut q = Queue::default();
        for (i, sync) in [true, false, true, false, false, false]
            .into_iter()
            .enumerate()
        {
            q.push(Part {
                published: std::time::Instant::now(),
                spacing: None,
                sequence: 0,
                end: 0,
                independent: sync,
                codec: "avc1".to_owned(),
                sound: i == 5,
                bytes: Bytes::from(vec![u8::try_from(i)?]),
            });
        }
        let recent = q
            .opening(std::time::Instant::now())
            .ok_or(Fault("missing"))?;
        assert_eq!(&recent.bytes[..], &[2, 3, 4, 5]);
        assert_eq!(recent.sequence, 6);
        assert!(recent.independent && recent.sound);
        let continuing = q.next(3).ok_or(Fault("missing"))?;
        assert_eq!(&continuing.bytes[..], &[3]);
        let stale = std::time::Instant::now() + Duration::from_secs(3);
        assert!(q.opening(stale).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn late_viewers_start_at_the_latest_independent_frame() -> Result<()> {
        let feed = Feed::default();
        let get = |after| feed.read(after);
        let send = |flag| {
            feed.queue.send_modify(|q| {
                q.push(Part {
                    published: std::time::Instant::now(),
                    spacing: None,
                    sequence: 0,
                    end: 0,
                    independent: flag,
                    codec: "avc1".to_owned(),
                    sound: false,
                    bytes: Bytes::from_static(b"sample"),
                });
            });
        };
        send(true);
        send(false);
        send(false);
        send(true);
        send(false);
        let part = |p: Option<Part>| p.map(|v| v.sequence);
        assert_eq!(part(get(0).await), Some(4));
        assert_eq!(part(get(1).await), Some(2));
        assert_eq!(part(get(4).await), Some(5));
        for _ in 0..60 {
            send(false);
        }
        send(true);
        assert_eq!(part(get(3).await), Some(66));
        feed.close();
        assert!(get(0).await.is_none());
        Ok(())
    }
}
