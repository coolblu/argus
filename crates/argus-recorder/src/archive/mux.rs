//! Copy the first video track without the `FFmpeg` CLI's discontinuity
//! correction. Even with `-copyts` it can move a picture to the predicted
//! next DTS at rollover, hiding a loss and shifting every later picture.
use super::invalid;
use av::{Packet, Rational, codec, format};
use ffmpeg_next as av;
use std::io;

const CLOCK: Rational = Rational(1, 90_000);
const WRAP: i64 = 1 << 33;

fn output(video: &format::stream::Stream<'_>) -> io::Result<format::context::Output> {
    let id = video.parameters().id();
    if video.time_base() != CLOCK || !matches!(id, codec::Id::H264 | codec::Id::HEVC) {
        return Err(invalid("expected 90 kHz H.264 or HEVC video"));
    }
    let mut out = format::output_as("pipe:1", "mp4")?;
    // A TS codec tag is invalid in MP4. Use the codec option to clear
    // it when copying the headers. No packets go through this context.
    let ctx = codec::context::Context::from_parameters(video.parameters())?;
    let mut options = av::Dictionary::new();
    options.set("codec_tag", "0");
    options.set("threads", "1");
    let opened = ctx.decoder().open_as_with(av::decoder::find(id), options)?;
    let mut track = out.add_stream_with(&opened)?;
    track.set_time_base(CLOCK);
    track.set_avg_frame_rate(video.avg_frame_rate());
    track.set_rate(video.rate());

    let mut options = av::Dictionary::new();
    options.set("movie_timescale", "90000");
    options.set("video_track_timescale", "90000");
    options.set(
        "movflags",
        "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
    );
    options.set("flush_packets", "1");
    if out.write_header_with(options)?.iter().next().is_some()
        || out.stream(0).is_none_or(|s| s.time_base() != CLOCK)
    {
        return Err(invalid("unsupported fragmented MP4 settings"));
    }
    Ok(out)
}

pub(crate) fn mux(epoch_ms: u64) -> io::Result<()> {
    let mut offset = i64::try_from(epoch_ms)
        .ok()
        .and_then(|ms| ms.checked_mul(90))
        .ok_or_else(|| invalid("invalid source clock"))?;
    av::init()?;
    av::log::set_level(av::log::Level::Error);
    let mut options = av::Dictionary::new();
    options.set("protocol_whitelist", "pipe");
    options.set("format_whitelist", "mpegts");
    options.set("correct_ts_overflow", "0");
    options.set("analyzeduration", "500000");
    let mut input = format::input_with_dictionary("pipe:0", options)?;
    let video = input
        .streams()
        .find(|s| s.parameters().medium() == av::media::Type::Video)
        .ok_or_else(|| invalid("missing video"))?;
    let index = video.index();
    let mut out = output(&video)?;
    let mut previous: Option<i64> = None;
    let mut started = false;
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
        if packet.is_corrupt() {
            break Err(invalid("corrupt video packet"));
        }
        let Some(raw) = packet.pts() else {
            break Err(invalid("missing video timestamp"));
        };
        // The demuxer can clear DTS on an early rollover. This profile
        // has no reordering, so a supplied DTS must agree with the PTS.
        if packet.dts().is_some_and(|dts| dts != raw) || !(0..WRAP).contains(&raw) {
            break Err(invalid("invalid or reordered video timestamp"));
        }
        // Count wraps even before the first keyframe. The MOV writer
        // silently replaces a delta of INT_MAX or larger with one tick.
        if let Some(last) = previous {
            let step = (raw - last).rem_euclid(WRAP);
            if !(1..i64::from(i32::MAX)).contains(&step) {
                break Err(invalid("invalid or out-of-range video timestamp jump"));
            }
            if raw < last {
                offset = offset
                    .checked_add(WRAP)
                    .ok_or_else(|| invalid("clock overflow"))?;
            }
        }
        previous = Some(raw);
        if !started && !packet.is_key() {
            continue;
        }
        started = true;
        let time = offset
            .checked_add(raw)
            .ok_or_else(|| invalid("clock overflow"))?;
        packet.set_pts(Some(time));
        packet.set_dts(Some(time));
        packet.set_position(-1);
        packet.set_stream(0);
        packet.write_interleaved(&mut out)?;
    };
    // Flush the complete prefix on an input failure. The independent
    // verifier decides which of those groups can be indexed.
    out.write_trailer()?;
    result
}
