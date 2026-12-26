//! One fault-isolated decoder per active source. Never carry reference
//! pictures across fragment boundaries, even for the same camera.
use crate::{
    media::FrameClock,
    samples::{Motion, Preview, Target, readable_i420},
};
use ffmpeg_next::{self as av, Packet, codec, decoder, format, frame};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

// Private decoder reply: two millisecond bounds, the preview delivery count
// and a picture classification with a process-local comparison value.
const REPLY: usize = 22;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pictures {
    Unknown,
    Single(u32),
    Unchanged(u32),
    Changing(u32),
}

pub(crate) struct Decoded {
    pub(crate) span: Range<Duration>,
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
) -> Result<Range<Duration>, Box<dyn std::error::Error>> {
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
            timing.observe(pts, frame.packet().duration.try_into()?)?;
            observe(frame, pts, first)?;
            first = false;
        }
        if eof {
            break;
        }
    }
    Ok(timing.bounds()?)
}

// Review runs in a separate read-only process. Retain at most two decoded
// frames by moving their references, without growing the live datagram.
pub(super) fn review(input: &File, expected: &Range<Duration>) -> io::Result<()> {
    av::init().map_err(io::Error::other)?;
    let mut motion = Motion::default();
    let mut selected = [(0, frame::Video::empty()), (0, frame::Video::empty())];
    let mut count = 0;
    let mut dimensions = None;
    let path = format!("/proc/self/fd/{}", input.as_raw_fd());
    let actual = decode(
        Path::new(&path),
        &mut frame::Video::empty(),
        |frame, pts, first| {
            let (w, h) = (frame.width(), frame.height());
            if !readable_i420(frame)
                || !w.is_multiple_of(2)
                || !h.is_multiple_of(2)
                || *dimensions.get_or_insert((w, h)) != (w, h)
            {
                return Err(super::invalid("expected fixed even I420 video"));
            }
            if motion.select(frame, pts, first) {
                if count == selected.len() {
                    selected.swap(0, 1);
                    count -= 1;
                }
                selected[count].0 = pts / 90;
                std::mem::swap(&mut selected[count].1, frame);
                count += 1;
            }
            Ok(())
        },
    )
    .map_err(|e| super::invalid(&e.to_string()))?;
    if &actual != expected {
        return Err(super::invalid("review time mismatch"));
    }
    let (w, h) = dimensions.ok_or_else(|| super::invalid("missing review picture"))?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    writeln!(out, "frames {count} {w} {h}")?;
    for (time, picture) in &selected[..count] {
        out.write_all(&time.to_le_bytes())?;
        for i in 0..3 {
            let width = picture.plane_width(i) as usize;
            let height = picture.plane_height(i) as usize;
            let stride = picture.stride(i);
            for line in picture.data(i).chunks_exact(stride).take(height) {
                out.write_all(&line[..width])?;
            }
        }
    }
    out.flush()
}

pub(crate) fn worker(target: Option<&Path>, adaptive: bool) -> io::Result<()> {
    let mut preview = target.map(|path| Preview::new(path, adaptive));
    av::init().map_err(io::Error::other)?;
    // stdin is a read-only view of the shared MP4. The socket carries
    // exactly one outstanding request and its reply, never the video.
    let mut channel = UnixStream::from(io::stdout().as_fd().try_clone_to_owned()?);
    let mut frame = frame::Video::empty();
    let mut token = [0];
    while channel.read(&mut token)? != 0 {
        let mut scene = (token == [2]).then(Scene::default);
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
                Ok(())
            },
        ) {
            Ok(span) => span,
            Err(e) => {
                eprintln!("rejected fragment: {e}");
                Duration::ZERO..Duration::ZERO
            }
        };
        let start = u64::try_from(span.start.as_millis()).map_err(io::Error::other)?;
        let end = u64::try_from(span.end.as_millis()).map_err(io::Error::other)?;
        let mut reply = [0; REPLY];
        reply[..8].copy_from_slice(&start.to_le_bytes());
        reply[8..16].copy_from_slice(&end.to_le_bytes());
        if !span.is_empty()
            && let Some(sample) = &mut preview
        {
            reply[16] = sample.send();
        }
        if let Some(summary) = scene {
            summary.encode(&mut reply);
        }
        channel.write_all(&reply)?;
    }
    Ok(())
}

struct Process {
    child: Child,
    channel: UnixStream,
    sent: u64,
    skipped: u64,
    sampling: bool,
    pairs: u64,
}

impl Process {
    fn spawn(target: Option<&Target>, file: &File) -> io::Result<Self> {
        let (channel, peer) = UnixStream::pair()?;
        channel.set_read_timeout(Some(Duration::from_secs(15)))?;
        channel.set_write_timeout(Some(Duration::from_secs(15)))?;
        let view = File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        let child = Command::new(std::env::current_exe()?)
            .arg("decode-worker")
            .args(target.map(|t| &t.path))
            .args(target.is_some_and(|t| t.adaptive).then_some("adaptive"))
            .stdin(view)
            .stdout(Stdio::from(OwnedFd::from(peer)))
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

    fn request(&mut self, inspect: bool) -> io::Result<Option<Decoded>> {
        self.channel.write_all(&[if inspect { 2 } else { 1 }])?;
        let mut reply = [0; REPLY];
        self.channel.read_exact(&mut reply)?;
        let time = |bytes: &[u8]| {
            let mut b = [0; 8];
            b.copy_from_slice(bytes);
            Duration::from_millis(u64::from_le_bytes(b))
        };
        let span = time(&reply[..8])..time(&reply[8..16]);
        let sent = reply[16];
        if self.sampling && !span.is_empty() {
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
        Ok((!span.is_empty()).then_some(Decoded { span, pictures }))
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

    pub(super) fn input(&mut self) -> io::Result<&mut File> {
        // Discard a partial write or a fragment that failed checksum.
        self.file.set_len(0)?;
        self.file.rewind()?;
        Ok(&mut self.file)
    }

    pub(super) fn check(&mut self, inspect: bool) -> io::Result<Option<Decoded>> {
        // Keep the exact checked bytes until the worker replies, even on restart.
        let span = self.request(inspect)?;
        self.file.set_len(0)?;
        Ok(span)
    }

    fn request(&mut self, inspect: bool) -> io::Result<Option<Decoded>> {
        if let Some(child) = &mut self.child {
            match child.request(inspect) {
                Ok(span) => return Ok(span),
                Err(e) => eprintln!("decoder unavailable, retrying fragment: {e}"),
            }
        }
        self.child = None;
        self.child
            .insert(Process::spawn(self.target.as_ref(), &self.file)?)
            .request(inspect)
    }
}
