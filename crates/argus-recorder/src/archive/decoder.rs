//! One fault-isolated decoder per active source. Never carry reference
//! pictures across fragment boundaries, even for the same camera.
mod timing;
use super::{Fragment, Replay, analysis};
use crate::{
    media::FrameClock,
    samples::{Motion, Preview, Target, readable_i420},
};
use ffmpeg_next::{self as av, Packet, codec, decoder, format, frame};
use rustix::net::{
    self, AddressFamily, SocketFlags, SocketType,
    sockopt::{self, Timeout},
};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

// Private decoder reply: two 90 kHz bounds, the preview delivery count
// and a picture classification with a process-local comparison value.
const REPLY: usize = 22;
// Reserved picture tag on the empty span. H.264 can return INVALIDDATA
// for a failed get_buffer(), even on byte-identical, playable input.
const INCONCLUSIVE: u8 = 0xff;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pictures {
    Unknown,
    Single(u32),
    Unchanged(u32),
    Changing(u32),
}

pub(crate) struct Decoded {
    pub(crate) span: Range<u64>,
    pub(crate) pictures: Pictures,
}

// These checksums are hints only. Never expose them in logs, grant coverage
// or discard an image based on a match. Decoder padding is uninitialized.
#[derive(Default)]
struct Scene {
    first: Option<u32>,
    changed: bool,
    multiple: bool,
    sequence: crc32fast::Hasher,
}

impl Scene {
    fn observe(&mut self, picture: &frame::Video) {
        let mut pixels = crc32fast::Hasher::new();
        pixels.update(&picture.width().to_le_bytes());
        pixels.update(&picture.height().to_le_bytes());
        for i in 0..3 {
            let width = picture.plane_width(i) as usize;
            let stride = picture.stride(i);
            let plane = picture.data(i);
            if stride == width {
                pixels.update(plane);
            } else {
                for line in plane.chunks_exact(stride) {
                    pixels.update(&line[..width]);
                }
            }
        }
        let sum = pixels.finalize();
        self.multiple = self.first.is_some();
        self.changed |= *self.first.get_or_insert(sum) != sum;
        self.sequence.update(&sum.to_le_bytes());
    }

    fn encode(self, reply: &mut [u8; REPLY]) {
        if let Some(first) = self.first {
            let (kind, value) = if self.changed {
                (3, self.sequence.finalize())
            } else if self.multiple {
                (2, first)
            } else {
                (1, first)
            };
            reply[17] = kind;
            reply[18..].copy_from_slice(&value.to_le_bytes());
        }
    }
}

fn decode(
    path: &Path,
    frame: &mut frame::Video,
    mut observe: impl FnMut(&mut frame::Video, u64, bool) -> io::Result<()>,
) -> Result<Range<u64>, Box<dyn std::error::Error>> {
    let mut run = timing::Run::read(&File::open(path)?)?;
    let mut opts = av::Dictionary::new();
    opts.set("protocol_whitelist", "file");
    opts.set("format_whitelist", "mov");
    opts.set("err_detect", "crccheck+explode");
    // The MP4 initialization already identifies the stream. Limit discovery
    // to timing setup and still validate every packet below.
    opts.set("analyzeduration", "1");
    opts.set("fpsprobesize", "0");
    let mut input = format::input_with_dictionary(path, opts)?;
    if input.nb_streams() != 1 {
        return Err("expected one track".into());
    }
    let stream = input.stream(0).ok_or("missing track")?;
    if u32::try_from(stream.id())? != run.track {
        return Err("track ID mismatch".into());
    }
    let clock = stream.time_base();
    if clock != av::Rational(1, 90000) {
        return Err("unexpected timescale".into());
    }
    let mut ctx = codec::context::Context::from_parameters(stream.parameters())?.decoder();
    ctx.set_packet_time_base(clock);
    ctx.check(decoder::Check::CRC | decoder::Check::EXPLODE);
    ctx.set_threading(codec::threading::Config::count(1));
    let mut video = ctx.video()?;
    let mut timing = FrameClock::default();
    let mut first = true;
    loop {
        let mut packet = Packet::empty();
        let eof = match packet.read(&mut input) {
            Ok(()) if !packet.is_corrupt() => {
                video.send_packet(&packet)?;
                false
            }
            Ok(()) => return Err("corrupt packet".into()),
            Err(av::Error::Eof) => {
                video.send_eof()?;
                true
            }
            Err(e) => return Err(e.into()),
        };
        loop {
            match video.receive_frame(frame) {
                Ok(()) => {}
                Err(av::Error::Other {
                    errno: av::error::EAGAIN,
                }) if !eof => break,
                Err(av::Error::Eof) if eof => break,
                Err(e) => return Err(e.into()),
            }
            if frame.is_corrupt() || frame.has_decode_errors() || (first && !frame.is_key()) {
                return Err("damaged or dependent picture".into());
            }
            let pts = frame.pts().ok_or("missing pts")?.try_into()?;
            let duration = frame.packet().duration.try_into()?;
            run.check(duration)?;
            timing.observe(pts, duration)?;
            observe(frame, pts, first)?;
            first = false;
        }
        if eof {
            break;
        }
    }
    let span = timing.ticks()?;
    run.finish(span.start)?;
    i64::try_from(span.end)?;
    Ok(span)
}

// Review and live handoff must identify the very same pictures. Move the
// AVFrame references and copy only the final selection, without row padding.
#[derive(Default)]
struct Selection {
    motion: Motion,
    frames: Vec<(u64, frame::Video)>,
}

impl Selection {
    fn observe(&mut self, picture: &mut frame::Video, pts: u64, first: bool) -> io::Result<()> {
        let (w, h) = (picture.width(), picture.height());
        if !readable_i420(picture)
            || !w.is_multiple_of(2)
            || !h.is_multiple_of(2)
            || self
                .frames
                .first()
                .is_some_and(|(_, p)| (p.width(), p.height()) != (w, h))
        {
            return Err(super::invalid("expected fixed even I420 video"));
        }
        if self.motion.select(picture, pts, first) {
            let mut spare = if self.frames.len() == 2 {
                self.frames.remove(0).1
            } else {
                frame::Video::empty()
            };
            std::mem::swap(&mut spare, picture);
            self.frames.push((pts, spare));
        }
        Ok(())
    }

    fn write(&self, output: impl Write, format: Output) -> io::Result<()> {
        let mut out = io::BufWriter::with_capacity(65536, output);
        let (_, picture) = self
            .frames
            .first()
            .ok_or_else(|| super::invalid("missing picture"))?;
        let (w, h) = (picture.width(), picture.height());
        let count = u32::try_from(self.frames.len()).map_err(io::Error::other)?;
        match format {
            Output::Review => writeln!(out, "frames {count} {w} {h}")?,
            Output::Ticks => writeln!(out, "frames90k {count} {w} {h}")?,
            Output::Batch => {
                // Linux applies RLIMIT_FSIZE to memfds too. Writing past
                // it sends SIGXFSZ before the decoder can report its verdict.
                use rustix::process::{Resource, getrlimit};
                let len = analysis::batch_size(count, w, h).ok_or(io::ErrorKind::InvalidInput)?;
                if getrlimit(Resource::Fsize)
                    .current
                    .is_some_and(|cap| len > cap)
                {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                for v in [count, w, h] {
                    out.write_all(&v.to_le_bytes())?;
                }
            }
        }
        for (pts, picture) in &self.frames {
            let time = if matches!(format, Output::Review) {
                pts / 90
            } else {
                *pts
            };
            out.write_all(&time.to_le_bytes())?;
            for i in 0..3 {
                let width = picture.plane_width(i) as usize;
                let stride = picture.stride(i);
                let plane = picture.data(i);
                if stride == width {
                    out.write_all(plane)?;
                } else {
                    for line in plane.chunks_exact(stride) {
                        out.write_all(&line[..width])?;
                    }
                }
            }
        }
        out.flush()
    }

    fn seal(&self) -> io::Result<File> {
        use rustix::fs::{MemfdFlags, fcntl_add_seals, memfd_create};
        let mut file = File::from(memfd_create(
            "argus-analysis",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        self.write(&file, Output::Batch)?;
        file.rewind()?;
        fcntl_add_seals(&file, analysis::SEALS)?;
        Ok(file)
    }
}

#[derive(Clone, Copy)]
enum Output {
    Review,
    Ticks,
    Batch,
}

pub(super) fn review(input: &File, expected: &Range<u64>, ticks: bool) -> io::Result<()> {
    av::init().map_err(io::Error::other)?;
    let mut selected = Selection::default();
    let path = format!("/proc/self/fd/{}", input.as_raw_fd());
    let actual = decode(
        Path::new(&path),
        &mut frame::Video::empty(),
        |frame, pts, first| selected.observe(frame, pts, first),
    )
    .map_err(|e| super::invalid(&e.to_string()))?;
    if &actual != expected {
        return Err(super::invalid("review time mismatch"));
    }
    selected.write(
        io::stdout().lock(),
        if ticks { Output::Ticks } else { Output::Review },
    )
}

#[derive(Clone, Copy)]
pub(super) enum Request {
    Verify = 1,
    Inspect,
    Select,
}

pub(super) enum Verdict {
    Verified(Decoded, Option<File>),
    Rejected,
    Inconclusive,
}

// A negative verdict permanently excludes the group. A worker that could
// not read its input must instead exit without a verdict, so the supervisor
// retries the checked bytes and preserves pending work if the fault persists.
fn unavailable(error: &(dyn std::error::Error + 'static)) -> bool {
    use av::error::{EACCES, EAGAIN, EINTR, EIO, EMFILE, ENFILE, ENOENT, ENOMEM, ENOSPC, EPERM};
    if let Some(e) = error.downcast_ref::<io::Error>() {
        return !matches!(
            e.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
        );
    }
    matches!(
        error.downcast_ref::<av::Error>(),
        Some(av::Error::Other {
            errno: EACCES
                | EAGAIN
                | EINTR
                | EIO
                | EMFILE
                | ENFILE
                | ENOENT
                | ENOMEM
                | ENOSPC
                | EPERM
        })
    )
}

pub(crate) fn worker(target: Option<&Path>, adaptive: bool) -> io::Result<()> {
    let mut preview = target.map(|path| Preview::new(path, adaptive));
    av::init().map_err(io::Error::other)?;
    // stdin is a read-only view of the shared MP4. The socket carries
    // exactly one outstanding request and its reply, never the video.
    let mut channel = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let mut frame = frame::Video::empty();
    let mut token = [0];
    while channel.read(&mut token)? != 0 {
        let mut scene = (token != [Request::Verify as u8]).then(Scene::default);
        let mut selected = (token == [Request::Select as u8]).then(Selection::default);
        let mut reply = [0; REPLY];
        let span = match decode(
            Path::new("/proc/self/fd/0"),
            &mut frame,
            |picture, pts, first| {
                if let Some(summary) = &mut scene {
                    if readable_i420(picture) {
                        summary.observe(picture);
                    } else {
                        scene = None;
                    }
                }
                if let Some(sample) = &mut preview {
                    sample.observe(picture, pts, first);
                }
                if let Some(batch) = &mut selected
                    && (u64::from(picture.width()) * u64::from(picture.height()) > analysis::PIXELS
                        || batch.observe(picture, pts, first).is_err())
                {
                    selected = None;
                }
                Ok(())
            },
        ) {
            Ok(span) => span,
            Err(e) if unavailable(e.as_ref()) => return Err(io::Error::other(e.to_string())),
            Err(e) => {
                if e.downcast_ref::<av::Error>() == Some(&av::Error::InvalidData) {
                    reply[17] = INCONCLUSIVE;
                    eprintln!("inconclusive decode: {e}");
                } else {
                    eprintln!("rejected fragment: {e}");
                }
                channel.write_all(&reply)?;
                continue;
            }
        };
        reply[..8].copy_from_slice(&span.start.to_le_bytes());
        reply[8..16].copy_from_slice(&span.end.to_le_bytes());
        if let Some(sample) = &mut preview {
            reply[16] = sample.send();
        }
        if let Some(summary) = scene {
            summary.encode(&mut reply);
        }
        if let Some(batch) = selected
            && let Ok(file) = batch.seal()
            && analysis::send(&channel, &reply, &file)
        {
            continue;
        }
        channel.write_all(&reply)?;
    }
    Ok(())
}

struct Process {
    child: Child,
    channel: File,
    sent: u64,
    skipped: u64,
    sampling: bool,
    pairs: u64,
}

impl Process {
    fn spawn(target: Option<&Target>, file: &File) -> io::Result<Self> {
        let (socket, peer) = net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        for direction in [Timeout::Recv, Timeout::Send] {
            sockopt::set_socket_timeout(&socket, direction, Some(Duration::from_secs(15)))?;
        }
        let channel = File::from(socket);
        let view = File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        let child = Command::new(std::env::current_exe()?)
            .arg("decode-worker90k")
            .args(target.map(|t| &t.path))
            .args(target.is_some_and(|t| t.adaptive).then_some("adaptive"))
            .stdin(view)
            .stdout(Stdio::from(peer))
            .spawn()?;
        eprintln!("decoder pid {}", child.id());
        Ok(Self {
            child,
            channel,
            sent: 0,
            skipped: 0,
            sampling: target.is_some(),
            pairs: 0,
        })
    }

    fn request(&mut self, request: Request) -> io::Result<Verdict> {
        self.channel.write_all(&[request as u8])?;
        let mut reply = [0; REPLY];
        let batch = analysis::receive(&self.channel, &mut reply)?;
        let time = |bytes: &[u8]| {
            let mut b = [0; 8];
            b.copy_from_slice(bytes);
            u64::from_le_bytes(b)
        };
        let span = time(&reply[..8])..time(&reply[8..16]);
        if span == (0..0) {
            return match reply[17] {
                INCONCLUSIVE => Ok(Verdict::Inconclusive),
                0 => Ok(Verdict::Rejected),
                _ => Err(super::invalid("invalid rejection")),
            };
        }
        if span.is_empty() || i64::try_from(span.end).is_err() {
            return Err(super::invalid("invalid decoder interval"));
        }
        let sent = reply[16];
        if self.sampling {
            if sent == 1 || sent == 2 {
                self.pairs += u64::from(sent == 2);
                self.sent += 1;
            } else {
                self.skipped += 1;
            }
        }
        let mut value = [0; 4];
        value.copy_from_slice(&reply[18..]);
        let sum = u32::from_le_bytes(value);
        let pictures = match reply[17] {
            1 => Pictures::Single(sum),
            2 => Pictures::Unchanged(sum),
            3 => Pictures::Changing(sum),
            _ => Pictures::Unknown,
        };
        Ok(Verdict::Verified(Decoded { span, pictures }, batch))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.sampling {
            if self.pairs > 0 {
                eprintln!("analysis pairs={}", self.pairs);
            }
            eprintln!("analysis sent={} skipped={}", self.sent, self.skipped);
        }
        if let Err(e) = self.child.kill().and_then(|()| self.child.wait()) {
            eprintln!("worker cleanup: {e}");
        }
    }
}

pub(super) fn scratch() -> io::Result<File> {
    Ok(File::from(rustix::fs::memfd_create(
        "argus-fragment",
        rustix::fs::MemfdFlags::CLOEXEC,
    )?))
}

pub(super) struct Decoder {
    child: Option<Process>,
    target: Option<Target>,
    file: File,
}
impl Decoder {
    pub(super) fn new(target: Option<&Target>) -> io::Result<Self> {
        Ok(Self {
            child: None,
            target: target.cloned(),
            file: scratch()?,
        })
    }

    pub(super) fn stage(
        &mut self,
        dir: &Path,
        fragment: &Fragment,
        prior: Option<&Fragment>,
    ) -> io::Result<Replay> {
        // A common reconnect repeats an entire verified GOP. Compare both
        // stored copies before staging any bytes in the worker's input.
        let replay = if prior.is_some_and(|p| fragment.could_repeat(p)) {
            match fragment.copy_checked(dir, io::sink(), prior)? {
                Replay::Identical => return Ok(Replay::Identical),
                other => other,
            }
        } else {
            Replay::Distinct
        };
        self.file.rewind()?;
        if let Err(e) = fragment.copy_checked(dir, &mut self.file, None) {
            self.file.set_len(0)?;
            return Err(e);
        }
        Ok(replay)
    }

    pub(super) fn check(&mut self, request: Request) -> io::Result<Verdict> {
        // Keep the exact checked bytes until the worker replies, even on restart.
        let result = self.request(request);
        self.file.set_len(0)?;
        result
    }

    fn request(&mut self, request: Request) -> io::Result<Verdict> {
        let mut child = match self.child.take() {
            Some(child) => child,
            None => Process::spawn(self.target.as_ref(), &self.file)?,
        };
        let result = match child.request(request) {
            Ok(verdict @ (Verdict::Verified(..) | Verdict::Rejected)) => verdict,
            first => {
                if let Err(e) = &first {
                    eprintln!("decoder unavailable, retrying fragment: {e}");
                } else {
                    eprintln!("inconclusive decode, retrying fragment");
                }
                drop(child);
                child = Process::spawn(self.target.as_ref(), &self.file)?;
                let second = child.request(request)?;
                if matches!(second, Verdict::Inconclusive) {
                    first?;
                }
                second
            }
        };
        self.child = Some(child);
        Ok(result)
    }
}

#[cfg(test)]
#[test]
fn review_and_handoff_keep_the_two_selected_exact_pictures_without_padding() -> io::Result<()> {
    // A third, separated change displaces the opener. Use a non-aligned
    // width and timestamps beyond f64 integer precision.
    let origin = (1_u64 << 53) + 1;
    let mut selected = Selection::default();
    for (ticks, shade) in [(0, 32), (9_007, 122), (55_008, 41)] {
        let mut frame = frame::Video::new(av::format::Pixel::YUV420P, 162, 96);
        for (i, level) in [shade, 51, 178].into_iter().enumerate() {
            let width = frame.plane_width(i) as usize;
            let stride = frame.stride(i);
            for row in frame.data_mut(i).chunks_exact_mut(stride) {
                row.fill(255);
                row[..width].fill(level);
            }
        }
        selected.observe(&mut frame, origin + ticks, ticks == 0)?;
    }
    let mut pictures = Vec::new();
    for (ticks, shade) in [(9_007, 122), (55_008, 41)] {
        pictures.extend_from_slice(&(origin + ticks).to_le_bytes());
        pictures.extend([shade; 162 * 96]);
        pictures.extend([51; 81 * 48]);
        pictures.extend([178; 81 * 48]);
    }
    let mut review = Vec::new();
    selected.write(&mut review, Output::Ticks)?;
    assert_eq!(
        review.strip_prefix(b"frames90k 2 162 96\n"),
        Some(pictures.as_slice())
    );
    let mut batch = Vec::new();
    selected.seal()?.read_to_end(&mut batch)?;
    let header = [2_u32, 162, 96].map(u32::to_le_bytes);
    assert_eq!(
        batch.strip_prefix(header.as_flattened()),
        Some(pictures.as_slice())
    );
    Ok(())
}
