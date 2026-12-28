//! One fault-isolated decoder per active source. Never carry reference
//! pictures across fragment boundaries, even for the same camera.
mod timing;
use super::{Fragment, Replay, analysis};
use crate::{
    media::FrameClock,
    samples::{Motion, Preview, Target, readable_i420},
};
use ffmpeg_next::{self as av, codec, decoder, format, frame};
use rustix::net::{
    self, AddressFamily, SocketFlags, SocketType,
    sockopt::{self, Timeout},
};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::Duration;

pub(super) const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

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

struct Header {
    bytes: Vec<u8>,
    params: codec::Parameters,
}

fn discover(path: &Path, track: u32) -> Result<codec::Parameters, Box<dyn std::error::Error>> {
    let mut opts = av::Dictionary::new();
    opts.set("protocol_whitelist", "file");
    opts.set("format_whitelist", "mov");
    opts.set("err_detect", "crccheck+explode");
    // The MP4 initialization already identifies the stream. Limit discovery
    // to timing setup and still validate every packet below.
    opts.set("analyzeduration", "1");
    opts.set("fpsprobesize", "0");
    let input = format::input_with_dictionary(path, opts)?;
    if input.nb_streams() != 1 {
        return Err("expected one track".into());
    }
    let stream = input.stream(0).ok_or("missing track")?;
    if u32::try_from(stream.id())? != track {
        return Err("track ID mismatch".into());
    }
    if stream.time_base() != av::Rational(1, 90000) {
        return Err("unexpected timescale".into());
    }
    let params = stream.parameters();
    if !matches!(params.id(), codec::Id::H264 | codec::Id::HEVC) {
        return Err("unexpected video codec".into());
    }
    Ok(params.clone())
}

fn decode(
    path: &Path,
    cache: &mut Option<Header>,
    frame: &mut frame::Video,
    mut observe: impl FnMut(&mut frame::Video, u64, bool) -> io::Result<()>,
) -> Result<Range<u64>, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let mut run = timing::Run::read(&file)?;
    // Discovery can decode the first H.264 picture. Reuse only a verified
    // initialization with byte-identical ftyp and moov, never a codec context.
    let mut bytes = Vec::new();
    if run.init <= 64 * 1024 {
        bytes.resize(run.init, 0);
        file.read_exact_at(&mut bytes, 0)?;
    }
    let params = match cache.take() {
        Some(header) if header.bytes == bytes => header.params,
        _ => discover(path, run.track)?,
    };
    let mut ctx = codec::context::Context::from_parameters(params.clone())?.decoder();
    ctx.set_packet_time_base(av::Rational(1, 90000));
    ctx.check(decoder::Check::CRC | decoder::Check::EXPLODE);
    // Run reuses one packet after draining this synchronous decoder. Frame
    // threads can still read earlier packets after EAGAIN and need separate
    // storage for every in-flight packet.
    ctx.set_threading(codec::threading::Config::count(1));
    let mut video = ctx.video()?;
    let mut timing = FrameClock::default();
    let mut first = true;
    loop {
        let packet = run.packet()?;
        let eof = packet.is_none();
        if let Some(packet) = packet {
            video.send_packet(packet)?;
        } else {
            video.send_eof()?;
        }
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
            run.check(duration, video.frame_rate())?;
            timing.observe(pts, duration)?;
            observe(frame, pts, first)?;
            first = false;
        }
        if eof {
            break;
        }
    }
    let span = timing.ticks()?;
    run.finish(&span)?;
    i64::try_from(span.end)?;
    if !bytes.is_empty() {
        *cache = Some(Header { bytes, params });
    }
    Ok(span)
}

// Review and live handoff select the same pictures. Keep the dimensions
// fixed even when an intervening frame isn't selected.
#[derive(Default)]
struct Selection {
    motion: Motion,
    dimensions: Option<(u32, u32)>,
}

impl Selection {
    fn select(&mut self, picture: &frame::Video, pts: u64, first: bool) -> io::Result<bool> {
        let (w, h) = (picture.width(), picture.height());
        if !readable_i420(picture)
            || !w.is_multiple_of(2)
            || !h.is_multiple_of(2)
            || *self.dimensions.get_or_insert((w, h)) != (w, h)
        {
            return Err(super::invalid("expected fixed even I420 video"));
        }
        Ok(self.motion.select(picture, pts, first))
    }
}

fn write_picture(out: &mut impl Write, time: u64, picture: &frame::Video) -> io::Result<()> {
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
    Ok(())
}

// A requested review writes directly to its output pipe. It needs no
// analysis socket, file-size allowance or shared memory file for pixels.
#[derive(Default)]
struct Review {
    choice: Selection,
    frames: Vec<(u64, frame::Video)>,
}

impl Review {
    fn observe(&mut self, picture: &mut frame::Video, pts: u64, first: bool) -> io::Result<()> {
        if self.choice.select(picture, pts, first)? {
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

    fn write(&self, output: impl Write, ticks: bool) -> io::Result<()> {
        let mut out = io::BufWriter::with_capacity(65536, output);
        let (w, h) = self
            .choice
            .dimensions
            .ok_or_else(|| super::invalid("missing picture"))?;
        let tag = if ticks { "frames90k" } else { "frames" };
        writeln!(out, "{tag} {} {w} {h}", self.frames.len())?;
        for (pts, picture) in &self.frames {
            write_picture(&mut out, if ticks { *pts } else { pts / 90 }, picture)?;
        }
        out.flush()
    }
}

pub(super) fn review(input: &File, expected: &Range<u64>, ticks: bool) -> io::Result<()> {
    av::init().map_err(io::Error::other)?;
    let mut selected = Review::default();
    let path = format!("/proc/self/fd/{}", input.as_raw_fd());
    let actual = decode(
        Path::new(&path),
        &mut None,
        &mut frame::Video::empty(),
        |frame, pts, first| selected.observe(frame, pts, first),
    )
    .map_err(|e| super::invalid(&e.to_string()))?;
    if &actual != expected {
        return Err(super::invalid("review time mismatch"));
    }
    selected.write(io::stdout().lock(), ticks)
}

// Retaining AVFrame references can force the codec to allocate extra
// pictures just to finish verification. Stage candidates as they arrive.
// The file stays private until the entire fragment passes.
#[derive(Default)]
struct Batch {
    choice: Selection,
    file: Option<File>,
    count: u32,
}

impl Batch {
    fn observe(&mut self, picture: &frame::Video, pts: u64, first: bool) -> io::Result<()> {
        use rustix::fs::{MemfdFlags, memfd_create};
        use rustix::process::{Resource, getrlimit};
        if !self.choice.select(picture, pts, first)? {
            return Ok(());
        }
        let (w, h) = (picture.width(), picture.height());
        let count = (self.count + 1).min(2);
        let len = analysis::batch_size(count, w, h).ok_or(io::ErrorKind::InvalidInput)?;
        // Crossing RLIMIT_FSIZE on a memfd can kill the decoder with SIGXFSZ.
        if getrlimit(Resource::Fsize)
            .current
            .is_some_and(|cap| len > cap)
        {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let file = if let Some(file) = &mut self.file {
            file
        } else {
            let mut file = File::from(memfd_create(
                "argus-analysis",
                MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
            )?);
            file.seek(io::SeekFrom::Start(12))?;
            self.file.insert(file)
        };
        if self.count < 2 {
            let header = [count, w, h].map(u32::to_le_bytes);
            file.write_all_at(header.as_flattened(), 0)?;
        } else {
            // A second change displaces the opener. Keep the first
            // change in chronological order without growing a third slot.
            let mut at = 12 + (len - 12) / 2;
            file.seek(io::SeekFrom::Start(12))?;
            while at < len {
                let left = usize::try_from(len - at).map_err(io::Error::other)?;
                let n = rustix::io::retry_on_intr(|| {
                    rustix::fs::copy_file_range(&*file, Some(&mut at), &*file, None, left)
                })?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
        let mut out = io::BufWriter::with_capacity(65536, file);
        write_picture(&mut out, pts, picture)?;
        out.flush()?;
        self.count = count;
        Ok(())
    }

    fn seal(self) -> io::Result<File> {
        let mut file = self.file.ok_or_else(|| super::invalid("missing picture"))?;
        file.rewind()?;
        rustix::fs::fcntl_add_seals(&file, analysis::SEALS)?;
        Ok(file)
    }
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
    let mut header = None;
    let mut token = [0];
    while channel.read(&mut token)? != 0 {
        let mut scene = (token != [Request::Verify as u8]).then(Scene::default);
        let mut selected = (token == [Request::Select as u8]).then(Batch::default);
        let mut reply = [0; REPLY];
        let span = match decode(
            Path::new("/proc/self/fd/0"),
            &mut header,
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
            sockopt::set_socket_timeout(&socket, direction, Some(REPLY_TIMEOUT))?;
        }
        let channel = File::from(socket);
        let view = File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        let child = crate::worker_command()?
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

    pub(super) fn prepare(&mut self) -> io::Result<()> {
        if self.child.is_none() {
            self.child = Some(Process::spawn(self.target.as_ref(), &self.file)?);
        }
        Ok(())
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

    pub(super) fn verify_clip_part(&mut self, init: &[u8], body: &[u8]) -> io::Result<Range<u64>> {
        self.file.rewind()?;
        self.file.write_all(init)?;
        self.file.write_all(body)?;
        match self.check(Request::Verify)? {
            Verdict::Verified(decoded, _) => Ok(decoded.span),
            _ => Err(super::invalid("unverified recovery video")),
        }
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
    let mut selected = Review::default();
    let mut handoff = Batch::default();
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
        handoff.observe(&frame, origin + ticks, ticks == 0)?;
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
    selected.write(&mut review, true)?;
    assert_eq!(
        review.strip_prefix(b"frames90k 2 162 96\n"),
        Some(pictures.as_slice())
    );
    let mut batch = Vec::new();
    handoff.seal()?.read_to_end(&mut batch)?;
    let header = [2_u32, 162, 96].map(u32::to_le_bytes);
    assert_eq!(
        batch.strip_prefix(header.as_flattened()),
        Some(pictures.as_slice())
    );
    Ok(())
}
