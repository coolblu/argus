//! One supervisor per camera. Backpressure is confined to that camera's socket.

#[cfg(all(target_os = "linux", feature = "archive"))]
pub(super) mod service;

use crate::catalog;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl, statvfs};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    flag,
};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, SyncSender, TrySendError},
};
use std::thread;
use std::time::{Duration, Instant};

pub(super) const POLL: Duration = Duration::from_millis(100);
const STAGE: &str = ".capture-watch";

struct Settings {
    idle: Duration,
    source_format: Option<&'static str>,
    reserve: u64,
    queue: usize,
    segment_secs: u64,
    fragments: Option<usize>,
    #[cfg(all(target_os = "linux", feature = "archive"))]
    sample_socket: Option<crate::samples::Target>,
    #[cfg(all(target_os = "linux", feature = "archive"))]
    monitor: Option<service::Monitor>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(10),
            source_format: None,
            reserve: 512 << 20,
            queue: 8,
            segment_secs: 2,
            fragments: None,
            #[cfg(all(target_os = "linux", feature = "archive"))]
            sample_socket: None,
            #[cfg(all(target_os = "linux", feature = "archive"))]
            monitor: None,
        }
    }
}

impl Settings {
    fn parse(options: &[String]) -> io::Result<Self> {
        let mut settings = Self::default();
        for pair in options.chunks(2) {
            let [key, value] = pair else {
                return Err(io::Error::other("missing option value"));
            };
            #[cfg(all(target_os = "linux", feature = "archive"))]
            if matches!(key.as_str(), "--sample-socket" | "--adaptive-socket") && !value.is_empty()
            {
                if settings.sample_socket.is_some() {
                    return Err(io::Error::other("specify one sampling socket"));
                }
                settings.sample_socket = Some(crate::samples::Target {
                    path: PathBuf::from(value),
                    adaptive: key == "--adaptive-socket",
                });
                continue;
            }
            let n: u64 = value.parse().map_err(io::Error::other)?;
            match key.as_str() {
                #[cfg(all(target_os = "linux", feature = "archive"))]
                "--archive-fragments" if n > 0 => {
                    settings.fragments = Some(usize::try_from(n).map_err(io::Error::other)?);
                }
                "--idle-ms" if n >= 100 => settings.idle = Duration::from_millis(n),
                "--segment-seconds" if n > 0 => settings.segment_secs = n,
                "--reserve-mib" => {
                    settings.reserve = n
                        .checked_mul(1 << 20)
                        .ok_or_else(|| io::Error::other("reserve too large"))?;
                }
                "--queue" if (1..=65536).contains(&n) => {
                    settings.queue = usize::try_from(n).map_err(io::Error::other)?;
                }
                _ => return Err(io::Error::other(format!("invalid watch option {key}"))),
            }
        }
        if settings.fragments.is_some() && options.iter().any(|s| s == "--segment-seconds") {
            return Err(io::Error::other("archive cuts follow source keyframes"));
        }
        #[cfg(all(target_os = "linux", feature = "archive"))]
        if settings.fragments.is_none() && settings.sample_socket.is_some() {
            return Err(io::Error::other("sampling requires an archive"));
        }
        Ok(settings)
    }

    fn headroom(&self, stage: &Path) -> io::Result<()> {
        #[cfg(all(target_os = "linux", feature = "archive"))]
        if let Some(monitor) = &self.monitor {
            return monitor.headroom(0);
        }
        let stat = statvfs(stage)?;
        let free = stat.f_bavail.saturating_mul(stat.f_frsize);
        if free < self.reserve {
            return Err(io::Error::new(
                ErrorKind::StorageFull,
                format!(
                    "storage pressure: {free} bytes available, preserving {} bytes",
                    self.reserve
                ),
            ));
        }
        Ok(())
    }
}

pub(super) fn lock(dir: &Path) -> io::Result<File> {
    let stage = dir.join(STAGE);
    fs::create_dir_all(&stage)?;
    let lock = File::open(stage)?;
    lock.try_lock()
        .map_err(|e| io::Error::other(format!("camera lock: {e}")))?;
    Ok(lock)
}

// A commit is durable before we announce it. One short write by the
// sole sender fits PIPE_BUF. Losing a log reader must never stop capture.
pub(super) fn notify(message: std::fmt::Arguments<'_>) {
    static WARN: std::sync::Once = std::sync::Once::new();
    let out = io::stdout();
    let mut fds = [PollFd::new(&out, PollFlags::OUT)];
    if matches!(
        poll(&mut fds, Some(&rustix::event::Timespec::default())),
        Ok(1)
    ) && fds[0].revents() == PollFlags::OUT
        && writeln!(out.lock(), "verified {message}").is_ok()
    {
        return;
    }
    WARN.call_once(|| eprintln!("event=notification_unavailable check archive coverage"));
}

fn validate(db: &rusqlite::Connection, dir: &Path, ready: &Path) -> io::Result<bool> {
    match catalog::publish(db, dir, ready) {
        Ok(()) => Ok(true),
        Err(e) if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::InvalidData) => {
            eprintln!("rejected {}: {e}", ready.display());
            fs::rename(ready, ready.with_extension("rejected"))?;
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

fn reconcile(db: &rusqlite::Connection, dir: &Path) -> io::Result<()> {
    let mut rejected = 0;
    for entry in fs::read_dir(dir.join(STAGE))? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file()
            && path.extension().is_some_and(|ext| ext == "ready")
            && !validate(db, dir, &path)?
        {
            rejected += 1;
        }
    }
    eprintln!("reconciled staging, {rejected} rejected");
    Ok(())
}

// A partial restore can leave only the staging directory. Creating an
// unrelated clip catalog would prevent a later archive restart.
fn is_archive(dir: &Path) -> io::Result<bool> {
    if dir.join("archive").try_exists()? {
        return Ok(true);
    }
    for entry in fs::read_dir(dir.join(STAGE))? {
        if entry?
            .path()
            .extension()
            .is_some_and(|ext| ext == "pending")
        {
            return Err(io::Error::other("missing archive for pending media"));
        }
    }
    Ok(false)
}

pub(super) fn recover(dir: &Path) -> io::Result<()> {
    let _lock = lock(dir)?;
    if is_archive(dir)? {
        #[cfg(all(target_os = "linux", feature = "archive"))]
        return crate::archive::recover(dir);
        #[cfg(not(all(target_os = "linux", feature = "archive")))]
        return Err(io::Error::other("archive feature required"));
    }
    reconcile(&catalog::open(dir)?, dir)
}

pub(super) fn run(dir: &Path, socket: &Path, options: &[String]) -> io::Result<()> {
    run_configured(dir, socket, &Settings::parse(options)?)
}

fn run_configured(dir: &Path, socket: &Path, cfg: &Settings) -> io::Result<()> {
    let _lock = lock(dir)?;
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [SIGTERM, SIGINT] {
        flag::register(sig, Arc::clone(&stop))?;
    }
    let stage = dir.join(STAGE);
    #[cfg(all(target_os = "linux", feature = "archive"))]
    if let Some(fragments) = cfg.fragments {
        let record = || {
            crate::archive::run(
                dir,
                socket,
                cfg.queue,
                cfg.sample_socket.as_ref(),
                &stop,
                cfg.monitor.as_ref(),
                |writer| {
                    supervise(&stage, socket, cfg, &stop, |stream| {
                        crate::archive::capture(
                            writer,
                            stream,
                            fragments,
                            cfg.idle,
                            cfg.source_format,
                            &stop,
                            |input, feed, mux| {
                                pump(input, feed, cfg, &stage, &stop, mux, || Ok(()))
                            },
                        )
                    })
                },
            )
        };
        return match &cfg.monitor {
            Some(monitor) => monitor.observe(socket, &stop, record),
            None => record(),
        };
    }
    if is_archive(dir)? {
        return Err(io::Error::other(
            "use --archive-fragments for an archive directory",
        ));
    }
    let db = catalog::open(dir)?;
    reconcile(&db, dir)?;
    let (tx, rx) = mpsc::sync_channel::<ClosedClip>(cfg.queue);
    thread::scope(|scope| {
        let shutdown = Arc::clone(&stop);
        let verifier = scope.spawn(move || {
            let mut peak_wait = Duration::ZERO;
            let mut peak_total = Duration::ZERO;
            for ClosedClip { ready, closed } in rx {
                let age = closed.elapsed();
                peak_wait = peak_wait.max(age);
                if age >= Duration::from_secs(2) {
                    eprintln!("verification lag {} ms", age.as_millis());
                }
                if let Err(e) = validate(&db, dir, &ready) {
                    shutdown.store(true, Ordering::Relaxed);
                    return Err(e);
                }
                peak_total = peak_total.max(closed.elapsed());
            }
            eprintln!(
                "verification peak wait_ms={} total_ms={}",
                peak_wait.as_millis(),
                peak_total.as_millis()
            );
            Ok(())
        });
        let outcome = supervise(&stage, socket, cfg, &stop, |stream| {
            session(&stage, stream, cfg, &tx, &stop)
        });
        drop(tx);
        verifier
            .join()
            .map_err(|_| io::Error::other("verifier failed"))??;
        outcome
    })
}

// An empty reconnect must never spawn a muxer. Leave queued input untouched
// so a simultaneous shutdown drains it through the ordinary packet pump.
fn has_input(input: &UnixStream, idle: Duration, stop: &AtomicBool) -> io::Result<bool> {
    let started = Instant::now();
    let mut fds = [PollFd::new(input, PollFlags::IN)];
    loop {
        let remaining = idle.saturating_sub(started.elapsed());
        if stop.load(Ordering::Relaxed) || remaining.is_zero() {
            break;
        }
        let timeout = POLL.min(remaining).try_into().map_err(io::Error::other)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => {}
            Ok(_) => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(rustix::io::ioctl_fionread(input)? != 0)
}

// A stalled producer can fill its listen queue. On Linux a nonblocking
// Unix connect then returns EAGAIN, so the ordinary reconnect loop can run.
#[cfg(target_os = "linux")]
pub(crate) fn connect(path: &Path) -> io::Result<UnixStream> {
    use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    let fd = net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    net::connect(&fd, &SocketAddrUnix::new(path)?)?;
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

fn supervise(
    stage: &Path,
    socket: &Path,
    cfg: &Settings,
    stop: &AtomicBool,
    mut session: impl FnMut(UnixStream) -> io::Result<()>,
) -> io::Result<()> {
    let mut delay = POLL;
    while !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        #[cfg(not(target_os = "linux"))]
        let connect = UnixStream::connect;
        let connection = cfg.headroom(stage).and_then(|()| connect(socket));
        let connected = connection.is_ok();
        let result = connection.and_then(|input| {
            #[cfg(all(target_os = "linux", feature = "archive"))]
            if let Some(monitor) = &cfg.monitor {
                monitor.transition(service::State::Idle);
            }
            if has_input(&input, cfg.idle, stop)? {
                cfg.headroom(stage)?;
                #[cfg(all(target_os = "linux", feature = "archive"))]
                if let Some(monitor) = &cfg.monitor {
                    monitor.transition(service::State::Receiving);
                }
                session(input)
            } else {
                Ok(())
            }
        });
        #[cfg(all(target_os = "linux", feature = "archive"))]
        if let Some(monitor) = &cfg.monitor {
            monitor.transition(
                if result
                    .as_ref()
                    .is_err_and(|e| e.kind() == ErrorKind::StorageFull)
                {
                    service::State::Pressure
                } else {
                    service::State::Waiting
                },
            );
        }
        if let Err(e) = &result {
            eprintln!("session stopped: {e}");
        }
        if stop.load(Ordering::Relaxed) {
            // A stop while waiting for capacity or a source has no active
            // media to drain. Preserve any failure from an actual session.
            return if connected { result } else { Ok(()) };
        }
        if started.elapsed() >= Duration::from_secs(4) && result.is_ok() {
            delay = POLL;
        }
        eprintln!("reconnect in {} ms", delay.as_millis());
        let deadline = Instant::now() + delay;
        while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
        }
        delay = (delay * 2).min(Duration::from_secs(5));
    }
    Ok(())
}

struct ClosedClip {
    ready: PathBuf,
    closed: Instant,
}

struct Closures {
    reader: BufReader<ChildStdout>,
    line: Vec<u8>,
}

impl Closures {
    fn new(mux: &mut Child) -> io::Result<Self> {
        let pipe = mux
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing segment list"))?;
        fcntl_setfl(&pipe, fcntl_getfl(&pipe)? | OFlags::NONBLOCK)?;
        Ok(Self {
            reader: BufReader::new(pipe),
            line: Vec::new(),
        })
    }

    fn drain(&mut self, stage: &Path, tx: &SyncSender<ClosedClip>) -> io::Result<()> {
        loop {
            match self.reader.read_until(b'\n', &mut self.line) {
                Ok(0) if !self.line.is_empty() => {
                    return Err(io::Error::other("partial close event"));
                }
                Ok(0) => return Ok(()),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
                Ok(_) => {}
            }
            let name = std::str::from_utf8(&self.line)
                .map_err(io::Error::other)?
                .trim_end();
            if Path::new(name).extension().is_none_or(|ext| ext != "part")
                || Path::new(name).file_name().is_none_or(|s| s != name)
            {
                return Err(io::Error::other("unexpected segment name"));
            }
            let file = stage.join(name);
            let ready = file.with_extension("ready");
            // Only an explicit close event earns a recoverable name. A mux
            // worker can finish its open file after the supervisor dies.
            fs::rename(&file, &ready)?;
            self.line.clear();
            match tx.try_send(ClosedClip {
                ready,
                closed: Instant::now(),
            }) {
                Ok(()) => {}
                Err(TrySendError::Full(job)) => {
                    eprintln!("verification queue full, applying source backpressure");
                    tx.send(job)
                        .map_err(|_| io::Error::other("verifier unavailable"))?;
                }
                Err(TrySendError::Disconnected(_)) => {
                    return Err(io::Error::other("verifier unavailable"));
                }
            }
        }
    }
}

// A packetized elementary stream declares up to 65,535 bytes after its
// six-byte prefix. With ordinary 184-byte TS payloads this is 357 packets.
const PES_PACKETS: usize = (u16::MAX as usize + 6).div_ceil(184);

// A truncated PES can make FFmpeg mark the preceding picture corrupt.
// Keep one explicitly sized video PES, including any intervening tables
// and stuffing, in transport order until its last payload arrives.
struct VideoPes {
    pid: [u8; 2],
    remaining: usize,
    packets: usize,
}

fn ts_pid(packet: &[u8; 188]) -> [u8; 2] {
    [packet[1] & 0x1f, packet[2]]
}

fn pending_video(packet: &[u8; 188], pending: Option<VideoPes>) -> Option<VideoPes> {
    let start = packet[1] & 0x40 != 0;
    if !start && pending.is_none() {
        return None;
    }
    let payload = crate::mux::payload(packet)?;
    let pid = ts_pid(packet);
    let mut video = if start && let Some(len) = crate::mux::video_length(payload) {
        if len == 0 {
            return None;
        }
        VideoPes {
            pid,
            remaining: usize::from(len) + 6,
            packets: 0,
        }
    } else {
        let mut held = pending.filter(|p| p.packets < PES_PACKETS)?;
        if held.pid != pid || payload.is_empty() {
            // These packets use buffer space but contribute no video.
            // Release the span now if the remaining bytes cannot fit.
            held.packets += 1;
            return (held.remaining <= (PES_PACKETS - held.packets) * 184).then_some(held);
        }
        if start {
            return None;
        }
        held
    };
    video.remaining = video.remaining.checked_sub(payload.len())?;
    video.packets += 1;
    (video.remaining != 0).then_some(video)
}

fn pump(
    input: &mut UnixStream,
    feed: &mut impl Write,
    cfg: &Settings,
    stage: &Path,
    stop: &AtomicBool,
    mux: &mut Child,
    mut progress: impl FnMut() -> io::Result<()>,
) -> io::Result<bool> {
    input.set_read_timeout(Some(POLL))?;
    let mut received = Instant::now();
    let mut checked = Instant::now();
    let mut remainder = 0;
    let mut forwarded = false;
    let mut buf = vec![0; 188 * (PES_PACKETS + 1)];
    let mut pending = None;
    let mut remaining = None;
    let end = loop {
        // Drain just the bytes already queued when shutdown is observed.
        // Waiting for EOF could hang forever on a live producer.
        if remaining.is_none() && stop.load(Ordering::Relaxed) {
            remaining = Some(
                usize::try_from(rustix::io::ioctl_fionread(&*input)?).map_err(io::Error::other)?,
            );
        }
        if remaining == Some(0) {
            break Ok(());
        }
        progress()?;
        if checked.elapsed() >= POLL {
            cfg.headroom(stage)?;
            checked = Instant::now();
        }
        let capacity = buf.len() - remainder;
        let count = remaining.map_or(capacity, |left| capacity.min(left));
        match input.read(&mut buf[remainder..remainder + count]) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                if let Some(left) = &mut remaining {
                    *left -= n;
                }
                if cfg.source_format.is_some() {
                    // The mux worker admits only complete pictures. Do not
                    // apply TS alignment to length-delimited records.
                    feed.write_all(&buf[..n])?;
                    forwarded = true;
                    received = Instant::now();
                    continue;
                }
                let total = remainder + n;
                let (packets, _) = buf[..total].as_chunks::<188>();
                // Never allow the muxer to resynchronize past an unexpected
                // source clock header and publish on the wrong timeline.
                let mut valid = remainder / 188;
                for packet in &packets[valid..] {
                    if packet[0] != 0x47 {
                        break;
                    }
                    pending = pending_video(packet, pending);
                    valid += 1;
                }
                let sync = valid == packets.len();
                let held = pending.as_ref().map_or(0, |p| p.packets);
                let whole = 188 * (valid - held);
                if whole != 0 {
                    feed.write_all(&buf[..whole])?;
                    buf.copy_within(whole..total, 0);
                    forwarded = true;
                }
                if !sync {
                    break Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "lost MPEG-TS sync at packet boundary",
                    ));
                }
                remainder = total - whole;
                received = Instant::now();
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                // Active writers see EPIPE. A quiet producer must also
                // reconnect promptly if the muxer exits during a pause.
                if mux.try_wait()?.is_some() {
                    return Err(io::Error::other("muxer exited during capture"));
                }
                if received.elapsed() >= cfg.idle {
                    // Closing stdin lets the muxer flush a complete final GOP.
                    eprintln!("source idle, draining before reconnect");
                    break Ok(());
                }
            }
            Err(e) => break Err(e),
        }
    };
    if let Some(video) = &pending {
        // At a cutoff, exclude only the unfinished video. Do not include
        // the partial or out-of-sync packet after the held prefix.
        let packets = buf.as_chunks_mut::<188>().0;
        let mut kept = 0;
        for i in 0..video.packets {
            if ts_pid(&packets[i]) != video.pid {
                packets[kept] = packets[i];
                kept += 1;
            }
        }
        feed.write_all(&buf[..kept * 188])?;
    }
    end?;
    if pending.is_some() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "incomplete video PES",
        ));
    }
    if remainder != 0 {
        eprintln!("partial transport packet: {remainder} trailing bytes excluded");
    }
    Ok(forwarded)
}

fn session(
    stage: &Path,
    mut input: UnixStream,
    cfg: &Settings,
    tx: &SyncSender<ClosedClip>,
    stop: &AtomicBool,
) -> io::Result<()> {
    let (mut mux, mut feed) = start_mux(stage, cfg)?;
    let result = (|| {
        feed.set_write_timeout(Some(cfg.idle))?;
        let mut events = Closures::new(&mut mux)?;
        let sent = pump(&mut input, &mut feed, cfg, stage, stop, &mut mux, || {
            events.drain(stage, tx)
        });
        drop(feed);
        drain_mux(
            &mut mux,
            || cfg.idle,
            stop,
            sent,
            || events.drain(stage, tx),
        )
    })();
    if mux.try_wait()?.is_none() {
        mux.kill()?;
        mux.wait()?;
    }
    result
}

pub(super) fn drain_mux(
    mux: &mut Child,
    timeout: impl Fn() -> Duration,
    stop: &AtomicBool,
    sent: io::Result<bool>,
    mut progress: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let end = Instant::now();
    loop {
        progress()?;
        if let Some(status) = mux.try_wait()? {
            // Even a failed input can leave complete video in the muxer.
            // Drain its final close records before returning the source error.
            let closed = progress();
            let forwarded = sent?;
            // The muxer rejects an idle connection closed before its first packet.
            // Once given input, a mux failure must survive a concurrent stop.
            if !status.success() && (forwarded || !stop.load(Ordering::Relaxed)) {
                return Err(io::Error::other(format!("muxer exited: {status}")));
            }
            return closed;
        }
        if end.elapsed() > timeout().max(Duration::from_secs(5)) {
            mux.kill()?;
            mux.wait()?;
            return Err(io::Error::new(ErrorKind::TimedOut, "muxer close timeout"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn start_mux(stage: &Path, cfg: &Settings) -> io::Result<(Child, UnixStream)> {
    // A private socket gives the writer a deadline and closes the muxer's
    // input on supervisor death, even if the upstream source is still live.
    let (feed, read_end) = UnixStream::pair()?;
    let mux = Command::new(std::env::current_exe()?)
        .current_dir(stage)
        .args(["mux-worker90k", "segments"])
        .arg(cfg.segment_secs.to_string())
        .stdin(Stdio::from(OwnedFd::from(read_end)))
        .stdout(Stdio::piped())
        .spawn()?;
    Ok((mux, feed))
}

#[cfg(test)]
#[test]
fn cutoff_keeps_the_complete_video_and_interleaved_packets_in_wire_order() -> io::Result<()> {
    let packet = |prefix: &[u8]| {
        let mut bytes = [0xff; 188];
        bytes[..prefix.len()].copy_from_slice(prefix);
        bytes
    };
    // Each video PES needs two 184-byte payloads (6-byte prefix + 362).
    let first = packet(&[0x47, 0x41, 0, 0x10, 0, 0, 1, 0xe0, 1, 0x6a, 0x80, 0, 0]);
    let last = packet(&[0x47, 1, 0, 0x11]);
    let mut cut = first;
    cut[3] = 0x12;
    let adaptation = packet(&[0x47, 1, 0, 0x22, 183, 0]);
    let pat = packet(&[0x47, 0x40, 0, 0x10, 0, 0]);
    let pmt = packet(&[0x47, 0x50, 0, 0x10, 0, 2]);
    let null = packet(&[0x47, 0x1f, 0xff, 0x10]);
    let (mut source, mut input) = UnixStream::pair()?;
    source.write_all([first, null, last, cut, pat, adaptation, pmt, null].as_flattened())?;
    drop(source);

    // Video playback alone cannot reveal a lost or reordered table.
    let (mut feed, read_end) = UnixStream::pair()?;
    let mut sink = Command::new("cat")
        .stdin(Stdio::from(OwnedFd::from(read_end)))
        .stdout(Stdio::piped())
        .spawn()?;
    let result = pump(
        &mut input,
        &mut feed,
        &Settings {
            reserve: 0,
            ..Settings::default()
        },
        Path::new("."),
        &AtomicBool::new(false),
        &mut sink,
        || Ok(()),
    );
    drop(feed);
    let sent = sink.wait_with_output()?;
    assert!(sent.status.success());
    assert_eq!(
        sent.stdout,
        [first, null, last, pat, pmt, null].as_flattened()
    );
    assert!(result.is_err_and(|e| e.kind() == ErrorKind::InvalidData));
    Ok(())
}
