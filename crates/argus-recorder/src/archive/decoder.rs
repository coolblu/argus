//! One fault-isolated decoder per active source. Never carry reference
//! pictures across fragment boundaries, even for the same camera.
#[cfg(feature = "codec-shadow")]
pub(super) mod shadow;
#[cfg(feature = "archive")]
use super::analysis;
use super::{Fragment, Replay};
use crate::fragment::REPLY;
#[cfg(feature = "archive")]
use crate::fragment::{Codec, Run, invalid};
#[cfg(feature = "archive")]
use crate::{
    media::FrameClock,
    samples::{Motion, Preview, Target, readable_i420},
};
#[cfg(feature = "archive")]
use ffmpeg_next::{self as av, codec, decoder, frame};
#[cfg(feature = "archive")]
use ffmpeg_next::{Packet, Rational};
use rustix::net::{
    self, AddressFamily, SocketFlags, SocketType,
    sockopt::{self, Timeout},
};
use std::fs::File;
#[cfg(feature = "archive")]
use std::io::Read;
use std::io::{self, Seek, Write};
use std::ops::Range;
#[cfg(feature = "archive")]
use std::os::fd::AsFd;
use std::os::fd::AsRawFd;
#[cfg(feature = "archive")]
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::Duration;

pub(super) const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

// Reserved picture tag on the empty span. H.264 can return INVALIDDATA
// for a failed get_buffer(), even on byte-identical, playable input.
const INCONCLUSIVE: u8 = 0xff;

#[cfg(feature = "archive")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pictures {
    Unknown,
    Single(u32),
    Unchanged(u32),
    Changing(u32),
}

pub(crate) struct Decoded {
    pub(crate) span: Range<u64>,
    #[cfg(feature = "archive")]
    pub(crate) pictures: Pictures,
}

// These checksums are hints only. Never expose them in logs, grant coverage
// or discard an image based on a match. Decoder padding is uninitialized.
#[cfg(feature = "archive")]
#[derive(Default)]
struct Scene {
    first: Option<u32>,
    changed: bool,
    multiple: bool,
    sequence: crc32fast::Hasher,
}

#[cfg(feature = "archive")]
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

#[cfg(feature = "archive")]
impl Run<'_> {
    // When the opener outweighs all following H.264 pictures, frame
    // threads can cost more than they save. Long or high-resolution
    // groups still benefit from parallel reconstruction even at low rates.
    fn start(&mut self) -> io::Result<(Option<Packet>, usize)> {
        let pixels = u64::from(self.video.pixels) * u64::from(self.remaining());
        let opener = self.packet()?;
        let serial = self.video.id == Codec::H264
            && (1..=20 * 1920 * 1080).contains(&pixels)
            && opener
                .as_ref()
                .is_some_and(|p| p.size() as u64 >= self.remaining_bytes());
        Ok((opener, if serial { 1 } else { 2 }))
    }

    fn packet(&mut self) -> io::Result<Option<Packet>> {
        let Some(sample) = self.sample()? else {
            return Ok(None);
        };
        // Frame threads may still read a previous packet after receive_frame
        // reports EAGAIN. Each sample needs its own ref-counted backing.
        let mut packet = Packet::new(sample.size);
        let data = packet
            .data_mut()
            .ok_or(io::Error::from(io::ErrorKind::OutOfMemory))?;
        sample.read_into(data)?;
        packet.set_pts(Some(sample.pts));
        packet.set_dts(Some(sample.pts));
        packet.set_duration(sample.duration.into());
        Ok(Some(packet))
    }
    fn check(&self, duration: u64, rate: Option<Rational>) -> io::Result<()> {
        // Packet durations come from the container. Check the codec's own
        // clock after decoding, including in-band changes to the sequence.
        let rate = rate.ok_or_else(|| invalid("missing encoded frame rate"))?;
        if u64::from(self.step()) != duration
            || rate.numerator() <= 0
            || rate.denominator() <= 0
            || i64::from(rate.numerator()) * i64::from(self.step())
                != 90_000 * i64::from(rate.denominator())
        {
            return Err(invalid("declared timing differs from decoded timing"));
        }
        Ok(())
    }
}

#[cfg(feature = "archive")]
fn decode(
    path: &Path,
    frame: &mut frame::Video,
    thread_override: Option<usize>,
    mut observe: impl FnMut(&mut frame::Video, u64, bool) -> io::Result<()>,
) -> Result<Range<u64>, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let mut run = Run::read(&file)?;
    let (mut packet, threads) = run.start()?;
    let codec = decoder::find(match run.video.id {
        Codec::H264 => codec::Id::H264,
        Codec::Hevc => codec::Id::HEVC,
    })
    .ok_or("missing video decoder")?;
    let mut ctx = codec::context::Context::new_with_codec(codec).decoder();
    ctx.set_extradata(Some(&run.video.config));
    ctx.set_packet_time_base(av::Rational(1, 90000));
    ctx.check(decoder::Check::CRC | decoder::Check::EXPLODE);
    ctx.set_threading(codec::threading::Config {
        kind: codec::threading::Type::Frame,
        count: thread_override.unwrap_or(threads),
    });
    let mut video = ctx.video()?;
    let mut timing = FrameClock::default();
    let mut first = true;
    loop {
        let eof = packet.is_none();
        if let Some(packet) = packet {
            video.send_packet(&packet)?;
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
        packet = run.packet()?;
    }
    let span = timing.ticks()?;
    run.finish(&span)?;
    i64::try_from(span.end)?;
    Ok(span)
}

// Review and live handoff select the same pictures. Keep the dimensions
// fixed even when an intervening frame isn't selected.
#[cfg(feature = "archive")]
#[derive(Default)]
struct Selection {
    motion: Motion,
    dimensions: Option<(u32, u32)>,
}

#[cfg(feature = "archive")]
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

#[cfg(feature = "archive")]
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
#[cfg(feature = "archive")]
#[derive(Default)]
struct Review {
    choice: Selection,
    frames: Vec<(u64, frame::Video)>,
}

#[cfg(feature = "archive")]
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

#[cfg(feature = "archive")]
pub(super) fn review(input: &File, expected: &Range<u64>, ticks: bool) -> io::Result<()> {
    av::init().map_err(io::Error::other)?;
    let mut selected = Review::default();
    let path = format!("/proc/self/fd/{}", input.as_raw_fd());
    let actual = decode(
        Path::new(&path),
        &mut frame::Video::empty(),
        None,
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
#[cfg(feature = "archive")]
#[derive(Default)]
struct Batch {
    choice: Selection,
    file: Option<File>,
    count: u32,
}

#[cfg(feature = "archive")]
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
#[repr(u8)]
pub(super) enum Request {
    Verify = crate::fragment::VERIFY,
    #[cfg(feature = "archive")]
    Inspect,
    #[cfg(feature = "archive")]
    Select,
}

pub(super) enum Verdict {
    Verified(Decoded, #[cfg(feature = "archive")] Option<File>),
    Rejected,
    Inconclusive,
}

// A negative verdict permanently excludes the group. A worker that could
// not read its input must instead exit without a verdict, so the supervisor
// retries the checked bytes and preserves pending work if the fault persists.
#[cfg(feature = "archive")]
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

#[cfg(feature = "archive")]
pub(crate) fn worker(target: Option<&Path>, adaptive: bool) -> io::Result<()> {
    let mut preview = target.map(|path| Preview::new(path, adaptive));
    av::init().map_err(io::Error::other)?;
    // stdin is a read-only view of the shared MP4. The socket carries
    // exactly one outstanding request and its reply, never the video.
    let mut channel = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let mut frame = frame::Video::empty();
    let mode = std::env::var_os("ARGUS_SHADOW_VERIFY");
    let path = Path::new("/proc/self/fd/0");
    let mut token = [0];
    while channel.read(&mut token)? != 0 {
        let mut scene = (token != [Request::Verify as u8]).then(Scene::default);
        let mut selected = (token == [Request::Select as u8]).then(Batch::default);
        let mut reply = [0; REPLY];
        let observe = |picture: &mut frame::Video, pts, first| {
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
        };
        let result = match mode.as_deref() {
            None => decode(path, &mut frame, None, observe),
            #[cfg(feature = "codec-shadow")]
            Some(value) if value == "1" => shadow::checked(path, &mut frame, observe),
            _ => {
                return Err(io::Error::other(
                    "ARGUS_SHADOW_VERIFY requires codec-shadow and value 1",
                ));
            }
        };
        let span = match result {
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
    fn spawn(
        worker: &str,
        target: Option<&(std::path::PathBuf, bool)>,
        file: &File,
    ) -> io::Result<Self> {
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
        let mut command = crate::worker_command()?;
        // Each fragment frees large picture planes. glibc otherwise raises
        // the mmap threshold and retains those pages between decode bursts.
        #[cfg(target_env = "gnu")]
        if std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_none() {
            let threshold = if worker == "native-worker90k" {
                "4194304"
            } else {
                "32768"
            };
            command.env("MALLOC_MMAP_THRESHOLD_", threshold);
        }
        #[cfg(target_env = "gnu")]
        if worker == "native-worker90k" && std::env::var_os("MALLOC_TRIM_THRESHOLD_").is_none() {
            command.env("MALLOC_TRIM_THRESHOLD_", "16777216");
        }
        let child = command
            .arg(worker)
            .args(target.map(|t| &t.0))
            .args(target.is_some_and(|t| t.1).then_some("adaptive"))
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
        #[cfg(feature = "archive")]
        let batch = analysis::receive(&self.channel, &mut reply)?;
        #[cfg(not(feature = "archive"))]
        {
            let message = rustix::io::retry_on_intr(|| {
                net::recvmsg(
                    &self.channel,
                    &mut [io::IoSliceMut::new(&mut reply)],
                    &mut net::RecvAncillaryBuffer::default(),
                    net::RecvFlags::empty(),
                )
            })?;
            if message.bytes != REPLY
                || message
                    .flags
                    .intersects(net::ReturnFlags::TRUNC | net::ReturnFlags::CTRUNC)
                || reply[16..].iter().any(|&x| x != 0)
            {
                return Err(super::invalid("invalid native verdict"));
            }
        }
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
        #[cfg(not(feature = "archive"))]
        return Ok(Verdict::Verified(Decoded { span }));
        #[cfg(feature = "archive")]
        {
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
    worker: &'static str,
    child: Option<Process>,
    target: Option<(std::path::PathBuf, bool)>,
    file: File,
}
impl Decoder {
    #[cfg(feature = "archive")]
    pub(super) fn new(target: Option<&Target>) -> io::Result<Self> {
        Ok(Self {
            worker: "decode-worker90k",
            child: None,
            target: target.map(|t| (t.path.clone(), t.adaptive)),
            file: scratch()?,
        })
    }

    #[cfg(feature = "native-fragment")]
    pub(super) fn native() -> io::Result<Self> {
        Ok(Self {
            worker: "native-worker90k",
            child: None,
            target: None,
            file: scratch()?,
        })
    }

    #[cfg(feature = "archive")]
    pub(super) fn prepare(&mut self) -> io::Result<()> {
        if self.child.is_none() {
            self.child = Some(Process::spawn(
                self.worker,
                self.target.as_ref(),
                &self.file,
            )?);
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

    #[cfg(feature = "archive")]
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
            None => Process::spawn(self.worker, self.target.as_ref(), &self.file)?,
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
                child = Process::spawn(self.worker, self.target.as_ref(), &self.file)?;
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

#[cfg(feature = "archive")]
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
