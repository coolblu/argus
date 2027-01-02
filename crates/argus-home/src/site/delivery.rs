use super::{App, Fault, Id, IntoResponse, Response, Result, State, StatusCode};
use axum::{
    body::Body,
    http::{HeaderMap, Method, header},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

macro_rules! asset {
    ($name:ident, $file:literal, $mime:literal) => {
        pub(super) async fn $name() -> impl IntoResponse {
            let bytes: &'static [u8] = include_bytes!(concat!("../../../../web/", $file));
            ([(header::CONTENT_TYPE, $mime)], bytes)
        }
    };
}

pub(super) async fn page() -> impl IntoResponse {
    static PAGE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        include_str!("../../../../web/home/index.html").replace(
            "<template id=\"illustrations\"></template>",
            include_str!("../../../../web/home/art.svg"),
        )
    });
    axum::response::Html(PAGE.as_str())
}

asset!(style, "home/home.css", "text/css; charset=utf-8");
asset!(
    appearance,
    "home/appearance.js",
    "text/javascript; charset=utf-8"
);
asset!(script, "home/home.js", "text/javascript; charset=utf-8");
asset!(
    timeline,
    "home/timeline.js",
    "text/javascript; charset=utf-8"
);
asset!(alerts, "home/alerts.js", "text/javascript; charset=utf-8");
asset!(live, "home/live.js", "text/javascript; charset=utf-8");
asset!(talk, "home/talk.js", "text/javascript; charset=utf-8");
asset!(pcm, "home/pcm.js", "text/javascript; charset=utf-8");
asset!(health, "home/health.js", "text/javascript; charset=utf-8");
asset!(
    equipment,
    "home/devices.js",
    "text/javascript; charset=utf-8"
);
asset!(text, "home/text.js", "text/javascript; charset=utf-8");
asset!(flow, "home/flow.js", "text/javascript; charset=utf-8");
asset!(zip, "home/zip.js", "text/javascript; charset=utf-8");
asset!(icon, "icon.svg", "image/svg+xml");
asset!(touch, "touch.png", "image/png");
asset!(small_icon, "home/app-192.png", "image/png");
asset!(big_icon, "home/app-512.png", "image/png");
asset!(
    manifest,
    "home/manifest.webmanifest",
    "application/manifest+json"
);
asset!(worker, "home/sw.js", "text/javascript; charset=utf-8");

fn bounds(value: &str, len: u64) -> Option<(u64, u64)> {
    let (lo, hi) = value.strip_prefix("bytes=")?.split_once('-')?;
    if lo.is_empty() {
        let n = hi.parse::<u64>().ok()?;
        return (n != 0 && len != 0).then_some((len.saturating_sub(n), len));
    }
    let start = lo.parse::<u64>().ok()?;
    let until = if hi.is_empty() {
        len
    } else {
        hi.parse::<u64>().ok()?.saturating_add(1).min(len)
    };
    (start < until).then_some((start, until))
}

pub(super) async fn poster(State(s): State<App>, Id(id): Id<i64>) -> Result<Response> {
    let db = s.library.clone();
    let bytes = tokio::task::spawn_blocking(move || db.poster(id)).await??;
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
}

struct Fragment {
    frames: std::ops::Range<usize>,
    packets: std::ops::Range<usize>,
    decode: (u32, u32),
}

struct Replay {
    movie: crate::media::Movie,
    start: u32,
    duration: u32,
    fragments: std::collections::VecDeque<Fragment>,
    _permit: tokio::sync::SemaphorePermit<'static>,
}

impl Replay {
    const OPUS_STEP: u32 = 120;
    const VIDEO_STEP: u32 = 225;

    fn new(
        movie: crate::media::Movie,
        at: u64,
        permit: tokio::sync::SemaphorePermit<'static>,
    ) -> Result<Self> {
        if movie.scale != 90_000 || at >= movie.duration() {
            return Err(Fault("range"));
        }
        let mut fragments = std::collections::VecDeque::new();
        let mut video = 0u32;
        let mut audio = 0u32;
        let mut packet = 0;
        let mut base = None;
        for frames in &movie.groups {
            let end = video + movie.lengths[frames.clone()].iter().sum::<u32>();
            let first = packet;
            let before = audio;
            if let Some(sound) = &movie.sound {
                while let Some(&ticks) = sound.lengths.get(packet) {
                    if frames.end != movie.frames.len()
                        && (u64::from(audio) + u64::from(ticks / 2)) * 15 >= u64::from(end) * 8
                    {
                        break;
                    }
                    audio = audio.checked_add(ticks).ok_or(Fault("timing"))?;
                    packet += 1;
                }
                if first == packet {
                    return Err(Fault("timing"));
                }
            }
            if u64::from(end) > at {
                let (v, a) = *base.get_or_insert((video, before));
                fragments.push_back(Fragment {
                    frames: frames.clone(),
                    packets: first..packet,
                    decode: (video - v, before - a),
                });
            }
            video = end;
        }
        let (start, skip) = base.ok_or(Fault("range"))?;
        let remaining = video - start;
        let duration = if movie.sound.is_some() {
            let blocks = remaining
                .div_ceil(Self::VIDEO_STEP)
                .max((audio - skip) / Self::OPUS_STEP);
            blocks
                .checked_mul(Self::VIDEO_STEP)
                .ok_or(Fault("timing"))?
        } else {
            remaining
        };
        Ok(Self {
            movie,
            start,
            duration,
            fragments,
            _permit: permit,
        })
    }

    fn next(&mut self) -> Result<Vec<u8>> {
        let fragment = self.fragments.pop_front().ok_or(Fault("range"))?;
        let last = self.fragments.is_empty();
        let mut lengths = self.movie.lengths[fragment.frames.clone()].to_vec();
        if last {
            let remaining = u32::try_from(self.movie.duration())? - self.start;
            *lengths.last_mut().ok_or(Fault("range"))? += self.duration - remaining;
        }
        let mut part = crate::media::Movie::new(
            self.movie.format.clone(),
            self.movie.frames[fragment.frames].to_vec(),
            self.movie.scale,
            lengths,
        )?;
        if let Some(sound) = &self.movie.sound {
            let mut track = crate::media::sound::Sound {
                lengths: sound.lengths[fragment.packets.clone()].to_vec(),
                packets: sound.packets[fragment.packets].to_vec(),
            };
            if last {
                let missing = self.duration / Self::VIDEO_STEP * Self::OPUS_STEP
                    - fragment.decode.1
                    - track.ticks();
                crate::media::sound::silence(&mut track, i64::from(missing))?;
            }
            part.sound = Some(track);
        }
        part.stream_at(fragment.decode)
    }
}

async fn replay(s: App, id: i64, at: u64) -> Result<Response> {
    static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let permit = READERS.try_acquire().map_err(|_| Fault("busy"))?;
    let saved = tokio::task::spawn_blocking(move || {
        let (_, movie) = s.library.confirmed(id)?;
        Replay::new(movie, at, permit)
    })
    .await??;
    let builder = Response::builder()
        .header(header::CONTENT_TYPE, "video/mp4")
        .header("x-codec", saved.movie.codecs())
        .header("x-start", saved.start)
        .header("x-duration", saved.duration);
    let chunks = futures::stream::try_unfold(saved, |mut reader| async move {
        if reader.fragments.is_empty() {
            return Ok::<_, std::io::Error>(None);
        }
        let (data, reader) =
            tokio::task::spawn_blocking(move || reader.next().map(|bytes| (bytes, reader)))
                .await?
                .map_err(|_| std::io::Error::other("recording unavailable"))?;
        Ok(Some((data, reader)))
    });
    builder
        .body(Body::from_stream(chunks))
        .map_err(|_| Fault("range"))
}

pub(super) async fn media(
    State(s): State<App>,
    Id(id): Id<i64>,
    method: Method,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Result<Response> {
    let (clip, file) = s.library.open_file(id, false)?;
    if let Some(value) = uri.query().and_then(|query| query.strip_prefix("replay=")) {
        if method != Method::GET
            || headers.contains_key(header::RANGE)
            || clip.origin != "capture"
            || clip.sequence.is_none()
            || clip.bytes > 68 * 1024 * 1024
        {
            return Err(Fault("range"));
        }
        let at = value.parse::<u64>().map_err(|_| Fault("range"))?;
        drop(file);
        return replay(s, id, at).await;
    }
    let mut input = tokio::fs::File::from_std(file);
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename=\"argus-{id}.mp4\""),
        );
    let size = clip.bytes;
    let (start, until) = if let Some(range) = headers.get(header::RANGE) {
        let Some((a, b)) = range.to_str().ok().and_then(|s| bounds(s, size)) else {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response());
        };
        response = response
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {a}-{}/{size}", b - 1));
        (a, b)
    } else {
        (0, size)
    };
    let length = until - start;
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        input.seek(std::io::SeekFrom::Start(start)).await?;
        Body::from_stream(ReaderStream::with_capacity(input.take(length), 65536))
    };
    response
        .header(header::CONTENT_LENGTH, length)
        .body(body)
        .map_err(|_| Fault("range"))
}

#[cfg(test)]
mod tests {
    use super::bounds;
    #[test]
    fn replay_seeks_at_a_key_frame_and_keeps_original_opus_packets() -> super::Result<()> {
        use crate::media::{Format, Frame, Movie, sound::Sound};
        use axum::body::Bytes;
        static TEST: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let format = Format::h264(
            &[
                0x67, 0x42, 0xc0, 0x0a, 0xa6, 0x9e, 0x84, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0x52, 0x10,
            ],
            &[0x68, 0xce, 0x3c, 0x80],
        )?;
        let frames = (0..18)
            .map(|n| Frame {
                time: n * 4500,
                key: n % 6 == 0,
                data: Bytes::from(vec![0, 0, 0, 2, if n % 6 == 0 { 0x65 } else { 0x41 }, 0x80]),
            })
            .collect();
        let mut movie = Movie::new(format, frames, 90000, vec![4500; 18])?;
        let mut audio = Sound::default();
        for i in 0u8..15 {
            audio.push(Bytes::from(vec![0x18, 0xda, 0xff, i]), 2880)?;
        }
        movie.sound = Some(audio);
        let mut replay = super::Replay::new(
            movie,
            31000,
            TEST.try_acquire().map_err(|_| super::Fault("busy"))?,
        )?;
        assert_eq!(replay.start, 27000);
        assert_eq!(replay.fragments.len(), 2);
        for i in 0u8..2 {
            assert_eq!(
                replay.fragments[0].decode,
                (u32::from(i) * 27000, u32::from(i) * 14400)
            );
            let data = replay.next()?;
            let packets = data
                .windows(4)
                .filter(|w| w[..3] == [0x18, 0xda, 0xff])
                .map(|w| w[3])
                .collect::<Vec<_>>();
            assert_eq!(packets, (5 + i * 5..10 + i * 5).collect::<Vec<_>>());
            assert!(data.windows(4).any(|w| w == b"moof"));
        }
        assert!(replay.fragments.is_empty());
        assert!(TEST.try_acquire().is_err());
        drop(replay);
        assert!(TEST.try_acquire().is_ok());
        Ok(())
    }

    #[test]
    fn replay_aligns_both_tracks_after_a_seek_without_replacing_source_packets() -> super::Result<()>
    {
        use crate::media::{Format, Frame, Movie, sound::Sound};
        use axum::body::Bytes;
        static TEST: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let format = Format::h264(
            &[
                0x67, 0x42, 0xc0, 0x0a, 0xa6, 0x9e, 0x84, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0x52, 0x10,
            ],
            &[0x68, 0xce, 0x3c, 0x80],
        )?;
        for (count, video, audio) in [
            (181u8, 621_225, 331_320),
            (183, 626_400, 334_080),
            (0, 621_004, 0),
        ] {
            let frames = (0u8..218)
                .map(|n| Frame {
                    time: i64::from(n) * 4500 + if n >= 80 { 39 } else { 0 },
                    key: n == 0 || n == 80,
                    data: Bytes::from(vec![
                        0,
                        0,
                        0,
                        2,
                        if n == 0 || n == 80 { 0x65 } else { 0x41 },
                        n,
                    ]),
                })
                .collect();
            let mut lengths = vec![4500; 218];
            lengths[79] += 39;
            lengths[217] += 4;
            let mut movie = Movie::new(format.clone(), frames, 90000, lengths)?;
            if count != 0 {
                let mut sound = Sound::default();
                for n in 0..count {
                    sound.push(Bytes::from(vec![0x18, 0xda, 0xff, n]), 2880)?;
                }
                movie.sound = Some(sound);
            }
            let mut replay = super::Replay::new(
                movie,
                370_000,
                TEST.try_acquire().map_err(|_| super::Fault("busy"))?,
            )?;
            assert_eq!(replay.start, 360_039);
            assert_eq!(replay.duration, video);
            let bytes = replay.next()?;
            assert!(replay.fragments.is_empty());
            let ids = bytes
                .windows(4)
                .filter(|w| w[..3] == [0x18, 0xda, 0xff])
                .map(|w| w[3])
                .collect::<Vec<_>>();
            assert_eq!(ids, (67..count).collect::<Vec<_>>());
            let pictures = bytes
                .windows(6)
                .filter(|w| w[..4] == [0, 0, 0, 2] && matches!(w[4], 0x65 | 0x41))
                .map(|w| w[5])
                .collect::<Vec<_>>();
            assert_eq!(pictures, (80..218).collect::<Vec<_>>());
            let read = |at: usize| {
                u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
            };
            let runs = bytes
                .windows(4)
                .enumerate()
                .filter(|(_, name)| *name == b"trun")
                .map(|(at, _)| {
                    let samples = read(at + 8) as usize;
                    let size = read(at - 4) as usize;
                    let flags = read(at + 4);
                    assert_ne!(flags & 0x100, 0);
                    let start =
                        12 + 4 * usize::from(flags & 1 != 0) + 4 * usize::from(flags & 4 != 0);
                    let stride = (size - 4 - start) / samples;
                    (0..samples)
                        .map(|i| read(at + start + i * stride))
                        .sum::<u32>()
                })
                .collect::<Vec<_>>();
            if count == 0 {
                assert_eq!(runs, [video]);
            } else {
                assert_eq!(runs, [video, audio]);
            }
        }
        Ok(())
    }

    #[test]
    fn ranges_are_inclusive_but_stop_at_the_end_of_the_recording() {
        assert_eq!(bounds("bytes=0-1", 18), Some((0, 2)));
        assert_eq!(bounds("bytes=15-", 18), Some((15, 18)));
        assert_eq!(bounds("bytes=-4", 18), Some((14, 18)));
        assert_eq!(bounds("bytes=15-999", 18), Some((15, 18)));
        for invalid in [
            "bytes=18-",
            "bytes=5-3",
            "bytes=-0",
            "bytes=1-2,4-5",
            "bytes=-",
            "items=3-6",
        ] {
            assert_eq!(bounds(invalid, 18), None);
        }
    }
}
