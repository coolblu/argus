//! Read one completed app export without exposing a media URL or file name.
use super::{MAX_PICTURE, invalid, write_header};
use crate::media::FrameClock;
use av::codec::packet::side_data::Type;
use av::format::context::StreamIo;
use av::{Packet, Rational, codec, format};
use ffmpeg_next as av;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::Path;

fn open() -> io::Result<format::context::Input> {
    let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    if !file.metadata()?.is_file() {
        return Err(invalid("redirect a completed MP4 file on stdin"));
    }
    av::init()?;
    av::log::set_level(av::log::Level::Quiet);
    let mut options = av::Dictionary::new();
    options.set("format_whitelist", "mov,mp4,m4a,3gp,3g2,mj2");
    options.set("protocol_whitelist", "");
    let stream = StreamIo::from_read_seek(file)?;
    format::input_from_stream(stream, None, Some(options))
        .map_err(|_| invalid("cannot open local MP4"))
}

fn ticks(value: i64, base: Rational) -> io::Result<i64> {
    let n = i128::from(value) * i128::from(base.numerator()) * 90_000;
    let d = i128::from(base.denominator());
    if d <= 0 || base.numerator() <= 0 || n < 0 || n % d != 0 {
        return Err(invalid("expected exact 90 kHz sample timing"));
    }
    i64::try_from(n / d).map_err(|_| invalid("timestamp overflow"))
}

#[derive(Clone, Copy)]
pub(crate) enum Export<'a> {
    Inspect,
    File(&'a Path),
    Archive(i64),
}

fn output(
    target: Export<'_>,
    video: &format::stream::Stream<'_>,
) -> io::Result<Option<format::context::Output>> {
    Ok(match target {
        Export::Archive(_) => Some(
            super::output(
                video.parameters(),
                video.rate(),
                video.avg_frame_rate(),
                &super::Target::Archive,
                0,
            )?
            .out,
        ),
        Export::Inspect => None,
        Export::File(dest) => {
            // A local file can keep its index at the end. Avoid a second pass
            // moving every sample for progressive download.
            let io = StreamIo::from_write_seek(File::create_new(dest)?)?;
            let mut out = format::output_to_stream(io, None, Some("mp4"))?;
            write_header(
                &mut out,
                video.parameters(),
                video.rate(),
                video.avg_frame_rate(),
                av::Dictionary::new(),
            )?;
            Some(out)
        }
    })
}

pub(crate) fn read_clip(target: Export<'_>) -> io::Result<FrameClock> {
    let mut input = open()?;
    let mut tracks = input
        .streams()
        .filter(|s| s.parameters().medium() == av::media::Type::Video);
    let video = tracks.next().ok_or_else(|| invalid("no video track"))?;
    if tracks.next().is_some() {
        return Err(invalid("ambiguous video tracks"));
    }
    let codec = match video.parameters().id() {
        codec::Id::H264 => "h264",
        codec::Id::HEVC => "hevc",
        _ => return Err(invalid("expected H.264 or HEVC")),
    };
    let index = video.index();
    let base = video.time_base();
    let count = video.frames();
    if count <= 0 {
        return Err(invalid("expected a finalized MP4 sample table"));
    }
    if matches!(target, Export::Inspect) {
        let rate = video.avg_frame_rate();
        writeln!(
            io::stdout().lock(),
            "codec={codec} samples={count} avg_fps={}/{}",
            rate.numerator(),
            rate.denominator()
        )?;
    }
    let mut movie = output(target, &video)?;
    let mut origin = None;
    let mut seen = 0;
    let mut clock = FrameClock::default();
    loop {
        let mut packet = Packet::empty();
        match packet.read(&mut input) {
            Err(av::Error::Eof) => break,
            Err(e) => return Err(e.into()),
            Ok(()) => {}
        }
        if packet.stream() != index {
            continue;
        }
        if packet.is_corrupt() || !(1..=MAX_PICTURE).contains(&packet.size()) {
            return Err(invalid("damaged or oversized video sample"));
        }
        if seen == 0 && !packet.is_key() {
            return Err(invalid("missing initial keyframe"));
        }
        if packet
            .side_data()
            .any(|item| matches!(item.kind(), Type::NewExtraData | Type::ParamChange))
        {
            return Err(invalid("video configuration changed within clip"));
        }
        let pts = packet
            .pts()
            .filter(|&p| packet.dts() == Some(p))
            .ok_or_else(|| invalid("missing or reordered timestamps"))?;
        let relative = pts
            .checked_sub(*origin.get_or_insert(pts))
            .ok_or_else(|| invalid("timestamp overflow"))?;
        let time = ticks(relative, base)?;
        let duration = ticks(packet.duration(), base)?;
        clock.observe(time.cast_unsigned(), duration.cast_unsigned())?;
        if let Some(dest) = &mut movie {
            let time = match target {
                Export::Archive(start) => start
                    .checked_add(time)
                    .ok_or_else(|| invalid("archive time overflow"))?,
                _ => time,
            };
            packet.set_pts(Some(time));
            packet.set_dts(Some(time));
            packet.set_duration(duration);
            packet.set_position(-1);
            packet.set_stream(0);
            packet.write_interleaved(dest)?;
        }
        seen += 1;
    }
    // EOF can also mean that a download stopped between whole samples.
    if seen != count {
        return Err(invalid("incomplete MP4 video sample table"));
    }
    if let Some(mut dest) = movie {
        dest.write_trailer()?;
    }
    Ok(clock)
}
