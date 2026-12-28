//! Copy the first video track without the `FFmpeg` CLI's discontinuity
//! correction. Even with `-copyts` it can move a picture to the predicted
//! next DTS at rollover, hiding a loss and shifting every later picture.
#[cfg(target_os = "linux")]
mod export;
#[cfg(target_os = "linux")]
pub(super) use export::{Export, read_clip};
mod rtp;
mod transport;
mod units;
use av::format::context::{Output, StreamIo};
use av::{Packet, Rational, codec, format};
use ffmpeg_next as av;
use std::fs::File;
use std::io::{self, Write};
use std::time::SystemTime;

pub(super) const CLIP: &str = "stream.part";
const CLOCK: Rational = Rational(1, 90_000);
const WRAP: i64 = 1 << 33;
const MAX_PICTURE: usize = 4 * 1024 * 1024;

pub(super) fn payload(packet: &[u8; 188]) -> Option<&[u8]> {
    match packet[3] >> 4 {
        1 => Some(&packet[4..]),
        2 if packet[1] & 0x40 == 0 && packet[4] == 183 => Some(&[]),
        3 if packet[4] < 183 => Some(&packet[5 + usize::from(packet[4])..]),
        _ => None,
    }
}

pub(super) fn video_length(payload: &[u8]) -> Option<u16> {
    match payload {
        [0, 0, 1, 0xe0..=0xef, hi, lo, ..] => Some(u16::from_be_bytes([*hi, *lo])),
        _ => None,
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

enum Target {
    Archive,
    Clip,
    Segments { interval: i64, prefix: u128 },
}

struct Movie {
    out: Output,
    segment: Option<String>,
}

#[derive(Default)]
struct Cuts {
    expected: Option<i64>,
    target: Option<i64>,
    deferred: u8,
}

impl Cuts {
    fn start(&mut self, time: i64, packet: &Packet, interval: i64) -> bool {
        // Never bridge an outage to wait for a better cut. The MP4 writer
        // would extend the last sample across the gap, losing a valid clip.
        if self.expected.is_some_and(|next| next != time) {
            self.target = None;
        }
        self.expected = time
            .checked_add(packet.duration())
            .filter(|&end| end > time);
        if !packet.is_key() || self.target.is_some_and(|cut| time < cut) {
            return false;
        }
        // At 15 and 30 fps a fixed GOP with any whole-ms keys has one
        // in every three. Bound the wait even for incompatible streams.
        if self.target.is_some() && time % 90 != 0 && self.deferred < 2 {
            self.deferred += 1;
            return false;
        }
        self.deferred = 0;
        let late = time - self.target.unwrap_or(time);
        self.target = time
            .checked_add(interval - late % interval)
            .filter(|_| time % 90 == 0);
        true
    }
}

impl Movie {
    fn close(mut self) -> io::Result<()> {
        self.out.write_trailer()?;
        drop(self.out);
        if let Some(name) = self.segment {
            // Only a closed segment may be marked ready by the supervisor.
            writeln!(io::stdout().lock(), "{name}")?;
        }
        Ok(())
    }
}

fn file(name: &str) -> io::Result<Output> {
    let io = StreamIo::from_write_seek(File::create_new(name)?)?;
    Ok(format::output_to_stream(io, Some(name), Some("mp4"))?)
}

fn output(
    params: codec::Parameters,
    rate: Rational,
    avg: Rational,
    target: &Target,
    n: u64,
) -> io::Result<Movie> {
    let (mut out, segment) = match target {
        Target::Archive => (format::output_as("pipe:1", "mp4")?, None),
        Target::Clip => (file(CLIP)?, None),
        Target::Segments { prefix, .. } => {
            let name = format!("{prefix}-{n:09}.part");
            (file(&name)?, Some(name))
        }
    };
    let mut options = av::Dictionary::new();
    match target {
        Target::Archive => options.set(
            "movflags",
            "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
        ),
        Target::Clip => options.set("movflags", "+faststart"),
        Target::Segments { .. } => {}
    }
    options.set("flush_packets", "1");
    write_header(&mut out, params, rate, avg, options)?;
    Ok(Movie { out, segment })
}

fn write_header(
    out: &mut Output,
    params: codec::Parameters,
    rate: Rational,
    avg: Rational,
    mut options: av::Dictionary<'_>,
) -> io::Result<()> {
    let id = params.id();
    // A TS codec tag is invalid in MP4. Use the codec option to clear
    // it when copying the headers. No packets go through this context.
    let ctx = codec::context::Context::from_parameters(params)?;
    let mut decoder_options = av::Dictionary::new();
    decoder_options.set("codec_tag", "0");
    decoder_options.set("threads", "1");
    let opened = ctx
        .decoder()
        .open_as_with(av::decoder::find(id), decoder_options)?;
    let mut track = out.add_stream_with(&opened)?;
    track.set_time_base(CLOCK);
    track.set_avg_frame_rate(avg);
    track.set_rate(rate);

    options.set("movie_timescale", "90000");
    options.set("video_track_timescale", "90000");
    if out.write_header_with(options)?.iter().next().is_some()
        || out.stream(0).is_none_or(|s| s.time_base() != CLOCK)
    {
        return Err(invalid("unsupported MP4 settings"));
    }
    Ok(())
}

struct Clock {
    offset: i64,
    previous: Option<i64>,
}

impl Clock {
    fn advance(&mut self, packet: &Packet) -> io::Result<i64> {
        let raw = packet
            .pts()
            .ok_or_else(|| invalid("missing video timestamp"))?;
        // The demuxer can clear DTS on an early rollover. This profile
        // has no reordering, so a supplied DTS must agree with the PTS.
        if packet.dts().is_some_and(|dts| dts != raw) || !(0..WRAP).contains(&raw) {
            return Err(invalid("invalid or reordered video timestamp"));
        }
        // Count wraps even before the first keyframe. The MOV writer
        // silently replaces a delta of INT_MAX or larger with one tick.
        if let Some(last) = self.previous {
            let step = (raw - last).rem_euclid(WRAP);
            if !(1..i64::from(i32::MAX)).contains(&step) {
                return Err(invalid("invalid or out-of-range video timestamp jump"));
            }
            if raw < last {
                self.offset = self
                    .offset
                    .checked_add(WRAP)
                    .ok_or_else(|| invalid("clock overflow"))?;
            }
        }
        self.previous = Some(raw);
        self.offset
            .checked_add(raw)
            .ok_or_else(|| invalid("clock overflow"))
    }
}

fn epoch(ms: &str) -> io::Result<i64> {
    ms.parse::<i64>()
        .ok()
        .filter(|ms| *ms >= 0)
        .and_then(|ms| ms.checked_mul(90))
        .ok_or_else(|| invalid("invalid source clock"))
}

pub(super) fn run(args: &[String]) -> io::Result<()> {
    av::init()?;
    av::log::set_level(av::log::Level::Error);
    let (target, offset) = match args {
        [mode] if mode == "clip" => (Target::Clip, 0),
        [mode, seconds] if mode == "segments" => {
            let interval = seconds
                .parse::<i64>()
                .ok()
                .filter(|s| *s > 0)
                .and_then(|s| s.checked_mul(90_000))
                .ok_or_else(|| invalid("invalid segment duration"))?;
            let prefix = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos();
            (Target::Segments { interval, prefix }, 0)
        }
        #[cfg(target_os = "linux")]
        [mode, start] if mode == "recover" => {
            let time = start
                .parse::<i64>()
                .ok()
                .filter(|t| *t >= 0)
                .ok_or_else(|| invalid("invalid clip clock"))?;
            return read_clip(Export::Archive(time)).map(drop);
        }
        [ms] => (Target::Archive, epoch(ms)?),
        [ms, format] => return units::record(format, epoch(ms)?),
        _ => return Err(invalid("invalid mux worker arguments")),
    };
    copy(&target, offset)
}

fn copy(target: &Target, offset: i64) -> io::Result<()> {
    let mut clock = Clock {
        offset,
        previous: None,
    };
    let mut transport = transport::Tracker::default();
    let mut input = transport.open()?;
    let video = input
        .streams()
        .find(|s| s.parameters().medium() == av::media::Type::Video)
        .ok_or_else(|| invalid("missing video"))?;
    let index = video.index();
    if video.time_base() != CLOCK
        || !matches!(video.parameters().id(), codec::Id::H264 | codec::Id::HEVC)
    {
        return Err(invalid("expected 90 kHz H.264 or HEVC video"));
    }
    let pid = u16::try_from(video.id())
        .ok()
        .filter(|id| *id < 8191)
        .ok_or_else(|| invalid("bad PID"))?;
    let mut movie: Option<Movie> = None;
    let mut cuts = Cuts::default();
    let mut number = 0;
    let mut damaged = false;
    let result = loop {
        let mut packet = Packet::empty();
        match packet.read(&mut input) {
            Err(av::Error::Eof) => break Ok(()),
            Err(e) => break Err(e.into()),
            Ok(()) => {}
        }
        if packet.stream() != index {
            continue;
        }
        let action = match transport.check(pid, &packet) {
            Ok(action) => action,
            Err(e) => break Err(e),
        };
        if !matches!(action, transport::Action::Copy) {
            if matches!(target, Target::Clip) || clock.previous.is_none() {
                break Err(invalid("unrecoverable transport error"));
            }
            if let Some(prior) = movie.take() {
                prior.close()?;
                eprintln!("transport error, waiting for a clean video keyframe");
                cuts = Cuts::default();
            }
            damaged = true;
            if matches!(action, transport::Action::Discard) {
                continue;
            }
        }
        let time = match clock.advance(&packet) {
            Ok(time) => time,
            Err(e) => break Err(e),
        };
        let start = match target {
            Target::Segments { interval, .. } => cuts.start(time, &packet, *interval),
            Target::Archive | Target::Clip => packet.is_key() && movie.is_none(),
        };
        if start {
            if let Some(prior) = movie.take() {
                prior.close()?;
            }
            let stream = input
                .stream(index)
                .ok_or_else(|| invalid("missing video"))?;
            movie = Some(output(
                stream.parameters(),
                stream.rate(),
                stream.avg_frame_rate(),
                target,
                number,
            )?);
            number += 1;
        }
        let Some(current) = &mut movie else {
            continue;
        };
        packet.set_pts(Some(time));
        packet.set_dts(Some(time));
        packet.set_position(-1);
        packet.set_stream(0);
        packet.write_interleaved(&mut current.out)?;
    };
    // Flush the complete prefix on an input failure. The independent
    // verifier decides which of those groups can be indexed.
    if let Some(current) = movie {
        current.close()?;
    }
    result?;
    if damaged || transport.pending(pid)? {
        return Err(invalid("transport errors in video"));
    }
    Ok(())
}
