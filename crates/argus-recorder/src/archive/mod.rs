//! Append-only fragmented MP4.
//! Only complete, independently decoded moof/mdat pairs enter coverage.
#[cfg(feature = "archive")]
mod analysis;
mod decoder;
#[cfg(feature = "archive")]
mod feed;
mod index;
#[cfg(feature = "archive")]
mod recovery;
#[cfg(feature = "archive")]
use crate::watch::service::Monitor;
#[cfg(feature = "archive")]
pub(crate) use analysis::Offer;
#[cfg(feature = "archive")]
pub(crate) use decoder::{Decoded, Pictures, worker};
use decoder::{Decoder, Request, Verdict};
#[cfg(feature = "archive")]
pub(crate) use feed::feed;
#[cfg(feature = "archive")]
pub(crate) use index::migrate;
#[cfg(feature = "archive")]
use index::open;
#[cfg(feature = "archive")]
use rusqlite::params;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
#[cfg(feature = "archive")]
use rustix::event::{PollFd, PollFlags, poll};
#[cfg(feature = "archive")]
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::collections::VecDeque;
use std::fs::{self, File};
#[cfg(feature = "archive")]
use std::io::ErrorKind;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::ops::Range;
#[cfg(feature = "archive")]
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
#[cfg(feature = "archive")]
use std::os::unix::fs::MetadataExt;
#[cfg(feature = "archive")]
use std::os::unix::net::UnixStream;
use std::path::Path;
#[cfg(feature = "archive")]
use std::path::PathBuf;
#[cfg(feature = "archive")]
use std::process::{Child, Stdio};
#[cfg(feature = "archive")]
use std::sync::Once;
#[cfg(feature = "archive")]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(feature = "archive")]
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread;
#[cfg(feature = "archive")]
use std::time::{Duration, Instant, SystemTime};

use crate::fragment::{MAX_BYTES, invalid};
#[cfg(feature = "archive")]
const RETAIN_BYTES: usize = 1 << 20;

#[cfg(feature = "archive")]
enum Part<'a> {
    Init(Vec<u8>),
    Media(&'a [u8]),
}

// An EOF between boxes is clean only at a fragment boundary.
#[cfg(feature = "archive")]
fn pair<'a>(input: &mut impl Read, buf: &'a mut Vec<u8>) -> io::Result<Option<Part<'a>>> {
    // Release unusual bursts before waiting for another group. Keep the
    // initialized prefix for normal groups, even after a smaller one.
    if buf.capacity() > RETAIN_BYTES {
        *buf = Vec::new();
    }
    let mut end = 0;
    let mut tail = [0; 4];
    for i in 0..2 {
        let mut size = [0; 4];
        if i == 0 {
            if input.read(&mut size[..1])? == 0 {
                return Ok(None);
            }
            input.read_exact(&mut size[1..])?;
        } else {
            input.read_exact(&mut size)?;
        }
        let n = u32::from_be_bytes(size) as usize;
        if n < 8 || n as u64 + end as u64 > MAX_BYTES {
            return Err(invalid("invalid MP4 box size"));
        }
        let start = end;
        end += n;
        if end > buf.len() {
            buf.reserve_exact(end - buf.len());
            buf.resize(end, 0);
        }
        buf[start..start + 4].copy_from_slice(&size);
        input.read_exact(&mut buf[start + 4..end])?;
        match (i, &buf[start + 4..start + 8]) {
            (0, b"ftyp") => tail = *b"moov",
            (0, b"moof") => tail = *b"mdat",
            (1, tag) if tag == tail => {}
            _ => return Err(invalid("unexpected MP4 box")),
        }
    }
    Ok(Some(if tail == *b"moov" {
        buf.truncate(end);
        buf.shrink_to_fit();
        Part::Init(std::mem::take(buf))
    } else {
        Part::Media(&buf[..end])
    }))
}

#[derive(PartialEq, Eq)]
struct Fragment {
    id: u64,
    init: u64,
    offset: u64,
    len: u64,
    crc: u32,
}

enum Replay {
    Distinct,
    Identical,
    PriorUnavailable(io::Error),
}

impl Fragment {
    #[cfg(feature = "archive")]
    fn new(id: u64, init: &[u8], offset: u64, body: &[u8]) -> io::Result<Self> {
        if init.len() as u64 + body.len() as u64 > MAX_BYTES {
            return Err(invalid("fragment too large"));
        }
        let mut hash = crc32fast::Hasher::new();
        hash.update(init);
        hash.update(body);
        Ok(Self {
            id,
            init: init.len() as u64,
            offset,
            len: body.len() as u64,
            crc: hash.finalize(),
        })
    }

    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            init: row.get(1)?,
            offset: row.get(2)?,
            len: row.get(3)?,
            crc: row.get(4)?,
        })
    }

    fn open(&self, dir: &Path) -> io::Result<File> {
        self.init
            .checked_add(self.len)
            .filter(|n| {
                *n <= MAX_BYTES
                    && self.init <= self.offset
                    && self.offset.checked_add(self.len).is_some()
            })
            .ok_or_else(|| invalid("invalid byte range"))?;
        let path = dir.join(format!("archive/{}.mp4", self.id));
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(invalid("expected regular file"));
        }
        File::open(path)
    }

    fn could_repeat(&self, other: &Self) -> bool {
        (self.init, self.len, self.crc) == (other.init, other.len, other.crc)
    }

    // Failure to reread an earlier copy must not suppress the current one.
    fn copy_checked(
        &self,
        dir: &Path,
        mut dest: impl Write,
        prior: Option<&Self>,
    ) -> io::Result<Replay> {
        let mut file = self.open(dir)?;
        let mut replay = Replay::Distinct;
        let mut compare = None;
        if let Some(p) = prior
            && self.could_repeat(p)
        {
            match p.open(dir) {
                Ok(file) => compare = Some((file, p.offset)),
                Err(e) => replay = Replay::PriorUnavailable(e),
            }
        }
        // The decoder reads only after the complete stored range passes CRC.
        // Bound scratch even for very large GOPs and stream coverage to a sink.
        let mut buf = [0_u8; 16 * 1024];
        let mut old = [0_u8; 16 * 1024];
        let mut hash = crc32fast::Hasher::new();
        for (offset, len) in [(0, self.init), (self.offset, self.len)] {
            file.seek(SeekFrom::Start(offset))?;
            let mut left = len;
            while left != 0 {
                let n = usize::try_from(left.min(buf.len() as u64)).map_err(io::Error::other)?;
                file.read_exact(&mut buf[..n])?;
                if let Some((other, body)) = &compare {
                    let base = if offset == 0 { 0 } else { *body };
                    match other.read_exact_at(&mut old[..n], base + (len - left)) {
                        Ok(()) if old[..n] == buf[..n] => {}
                        Ok(()) => compare = None,
                        Err(e) => {
                            replay = Replay::PriorUnavailable(e);
                            compare = None;
                        }
                    }
                }
                hash.update(&buf[..n]);
                dest.write_all(&buf[..n])?;
                left -= n as u64;
            }
        }
        if hash.finalize() != self.crc {
            return Err(invalid("stored fragment changed"));
        }
        Ok(if compare.is_some() {
            Replay::Identical
        } else {
            replay
        })
    }
}

// A pending name may be the last surviving link after a partial restore.
// Keep the original inode identity across the verifier queue.
#[cfg(feature = "archive")]
struct Pending {
    id: u64,
    path: PathBuf,
    identity: (u64, u64),
}

#[cfg(feature = "archive")]
impl Pending {
    fn new(id: u64, path: PathBuf, file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            id,
            path,
            identity: (meta.dev(), meta.ino()),
        })
    }

    fn check(&self, path: &Path) -> io::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || (meta.dev(), meta.ino()) != self.identity {
            return Err(io::Error::other("conflicting archive or pending file"));
        }
        Ok(())
    }

    fn retain(&self, dir: &Path) -> io::Result<()> {
        self.check(&self.path)?;
        let archive = dir.join(format!("archive/{}.mp4", self.id));
        match self.check(&archive) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                fs::hard_link(&self.path, &archive)?;
                self.check(&archive)?;
                File::open(dir.join("archive"))?.sync_all()
            }
            result => result,
        }
    }

    fn seal(&self, dir: &Path, unresolved: Option<u64>) -> io::Result<()> {
        self.retain(dir)?;
        if unresolved != Some(self.id) {
            fs::remove_file(&self.path)?;
        }
        Ok(())
    }
}

#[cfg(feature = "archive")]
enum Job {
    Prepare,
    Verify(Fragment, Instant, Duration),
    Seal(Pending),
}

#[cfg(feature = "archive")]
#[derive(Clone, Copy, Default)]
pub(crate) struct Metrics {
    pub(crate) offer: Offer,
    pub(crate) sync: Duration,
    pub(crate) queue: Duration,
    pub(crate) read: Duration,
    pub(crate) decode: Duration,
    pub(crate) index: Duration,
}

#[cfg(feature = "archive")]
impl std::fmt::Display for Metrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "sync_us={} queue_us={} read_us={} decode_us={} index_us={}",
            self.sync.as_micros(),
            self.queue.as_micros(),
            self.read.as_micros(),
            self.decode.as_micros(),
            self.index.as_micros()
        )
    }
}

#[cfg(feature = "archive")]
pub(super) struct Writer<'a> {
    dir: &'a Path,
    tx: &'a SyncSender<Job>,
    monitor: Option<&'a Monitor>,
    prepare: Once,
    pressure: AtomicUsize,
}

// A full queue can block the muxer's output until a decoder times out
// and its replacement answers. Only extend a wait that overlaps pressure.
#[cfg(feature = "archive")]
const VERIFY_GRACE: Duration = decoder::REPLY_TIMEOUT.saturating_mul(2);

#[cfg(feature = "archive")]
impl Writer<'_> {
    fn send(&self, job: Job) -> io::Result<()> {
        match self.tx.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(job)) => {
                self.pressure.fetch_add(1, Ordering::Relaxed);
                eprintln!("verification queue full, applying source backpressure");
                let result = self.tx.send(job);
                self.pressure.fetch_add(1, Ordering::Relaxed);
                result.map_err(|_| io::Error::other("verifier exited"))
            }
            Err(TrySendError::Disconnected(_)) => Err(io::Error::other("verifier exited")),
        }
    }

    fn delayed_since(&self, before: usize) -> bool {
        // A single writer increments on entry and exit. An odd start
        // or a change also covers a queue that just became writable.
        before & 1 != 0 || self.pressure.load(Ordering::Relaxed) != before
    }
}

#[cfg(feature = "archive")]
pub(super) struct MuxInput<'a> {
    socket: UnixStream,
    writer: &'a Writer<'a>,
}

#[cfg(feature = "archive")]
impl Write for MuxInput<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // Overlap process startup with the first GOP. A silent source
        // needs no decoder and reconnects share the same verifier.
        if !data.is_empty() {
            self.writer.prepare.call_once(|| {
                if let Err(e) = self.writer.tx.try_send(Job::Prepare) {
                    eprintln!("could not schedule verifier preparation: {e}");
                }
            });
        }
        let before = self.writer.pressure.load(Ordering::Relaxed);
        match self.socket.write(data) {
            Err(e)
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                    && self.writer.delayed_since(before) =>
            {
                // write_all advances past every short write. Only this
                // unsent suffix may be retried after the queue drains.
                let timeout = VERIFY_GRACE.try_into().map_err(io::Error::other)?;
                let mut fds = [PollFd::new(&self.socket, PollFlags::OUT)];
                if poll(&mut fds, Some(&timeout))? == 0 {
                    return Err(e);
                }
                self.socket.write(data)
            }
            result => result,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

#[cfg(feature = "archive")]
fn write_stream(writer: &Writer<'_>, mut input: impl Read, limit: usize) -> io::Result<()> {
    let Writer { dir, monitor, .. } = *writer;
    let mut scratch = Vec::new();
    let Some(first) = pair(&mut input, &mut scratch)? else {
        return Ok(());
    };
    let Part::Init(mut init) = first else {
        return Err(invalid("missing initialization"));
    };
    while let Some(part) = pair(&mut input, &mut scratch)? {
        let mut body = match part {
            Part::Init(header) => {
                init = header;
                continue;
            }
            Part::Media(chunk) => chunk,
        };
        if let Some(guard) = monitor {
            guard.headroom((init.len() + body.len()) as u64)?;
        }
        let id = u64::try_from(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_micros(),
        )
        .map_err(io::Error::other)?;
        let pending = dir.join(format!(".capture-watch/{id}.pending"));
        let mut file = File::create_new(&pending)?;
        File::open(dir.join(".capture-watch"))?.sync_all()?;
        fs::hard_link(&pending, dir.join(format!("archive/{id}.mp4")))?;
        File::open(dir.join("archive"))?.sync_all()?;
        let pending = Pending::new(id, pending, &file)?;
        file.write_all(&init)?;
        let mut offset = init.len() as u64;
        for i in 1..=limit {
            let frag = Fragment::new(id, &init, offset, body)?;
            file.write_all(body)?;
            let written = Instant::now();
            file.sync_data()?;
            let closed = Instant::now();
            offset += frag.len;
            writer.send(Job::Verify(frag, closed, closed.duration_since(written)))?;
            if i == limit {
                break;
            }
            let Some(part) = pair(&mut input, &mut scratch)? else {
                break;
            };
            // A new independent movie after a transport error must
            // start a new physical file, even before normal rotation.
            let next = match part {
                Part::Init(header) => {
                    init = header;
                    break;
                }
                Part::Media(chunk) => chunk,
            };
            if let Some(guard) = monitor
                && let Err(e) = guard.headroom(next.len() as u64)
            {
                writer.send(Job::Seal(pending))?;
                return Err(e);
            }
            body = next;
        }
        writer.send(Job::Seal(pending))?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceClock {
    Media,
    UnixMs,
}

// A timed producer maps the zero of a connection's local media clock to
// Unix milliseconds. Apply this offset on MP4 output, after the 33-bit
// transport clock. Never guess from receipt time or scan media for a header.
#[cfg(feature = "archive")]
fn origin(input: &mut UnixStream, idle: Duration, stop: &AtomicBool) -> io::Result<u64> {
    let mut header = [0; 16];
    let started = Instant::now();
    let mut remaining = &mut header[..];
    while !remaining.is_empty() {
        let wait = idle.saturating_sub(started.elapsed());
        if wait.is_zero() {
            return Err(io::Error::new(ErrorKind::TimedOut, "source clock timeout"));
        }
        input.set_read_timeout(Some(wait.min(crate::watch::POLL)))?;
        match input.read(remaining) {
            Ok(0) => return Err(invalid("incomplete source clock")),
            Ok(n) => remaining = &mut remaining[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) && !stop.load(Ordering::Relaxed) => {}
            Err(e) => return Err(e),
        }
    }
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&header[8..]);
    let ms = u64::from_le_bytes(bytes);
    // The source clock must also fit the signed microsecond time base.
    if &header[..8] != b"ARGUS01\n" || ms == 0 || ms > i64::MAX.unsigned_abs() / 1000 {
        return Err(invalid("invalid source clock"));
    }
    Ok(ms)
}

#[cfg(feature = "archive")]
pub(super) fn capture(
    writer: &Writer<'_>,
    mut input: UnixStream,
    limit: usize,
    idle: Duration,
    source_format: Option<&str>,
    stop: &AtomicBool,
    pump: impl FnOnce(&mut UnixStream, &mut MuxInput<'_>, &mut Child) -> io::Result<bool>,
) -> io::Result<()> {
    let timed = writer
        .monitor
        .is_some_and(|m| m.clock() == SourceClock::UnixMs);
    let epoch_ms = if timed {
        origin(&mut input, idle, stop)?
    } else {
        0
    };
    let (socket, peer) = UnixStream::pair()?;
    socket.set_write_timeout(Some(idle))?;
    let mut feed = MuxInput { socket, writer };
    let mut mux = crate::worker_command()?
        .arg("mux-worker90k")
        .arg(epoch_ms.to_string())
        .args(source_format)
        .stdin(Stdio::from(OwnedFd::from(peer)))
        .stdout(Stdio::piped())
        .spawn()?;
    let out = mux
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing mux output"))?;
    thread::scope(|scope| {
        let output = scope.spawn(move || write_stream(writer, out, limit));
        let sent = pump(&mut input, &mut feed, &mut mux);
        let before = writer.pressure.load(Ordering::Relaxed);
        drop(feed);
        let deadline = || {
            if writer.delayed_since(before) {
                idle.saturating_add(VERIFY_GRACE)
            } else {
                idle
            }
        };
        let drained = crate::watch::drain_mux(&mut mux, deadline, stop, sent, || Ok(()));
        let saved = output
            .join()
            .map_err(|_| io::Error::other("archive writer failed"))?;
        if let Err(e) = saved {
            // A budget denial occurs before a write. A kernel ENOSPC can
            // leave a torn file and requires pending-file recovery on restart.
            let budget = e.kind() == ErrorKind::StorageFull && e.raw_os_error().is_none();
            if !budget && !matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::InvalidData) {
                stop.store(true, Ordering::Relaxed);
            }
            return Err(e);
        }
        drained
    })
}

#[cfg(feature = "archive")]
struct Verifier {
    decoder: Decoder,
    max_wait: Duration,
    max_total: Duration,
    slowest: Metrics,
    // Jobs are ordered by file. An interrupted writer can omit Seal,
    // so an unresolved group must only pin its own pending name.
    unresolved: Option<u64>,
}

#[cfg(feature = "archive")]
impl Verifier {
    fn new(target: Option<&crate::samples::Target>) -> io::Result<Self> {
        Ok(Self {
            decoder: Decoder::new(target)?,
            max_wait: Duration::ZERO,
            max_total: Duration::ZERO,
            slowest: Metrics::default(),
            unresolved: None,
        })
    }

    // Each successful decode earns its own durable acknowledgment. A later
    // read or index failure must not roll back an already verified prefix.
    fn process(
        &mut self,
        dir: &Path,
        db: &Connection,
        job: Job,
        monitor: Option<&Monitor>,
        mut publisher: Option<&mut analysis::Publisher>,
    ) -> io::Result<()> {
        let (f, closed, sync) = match job {
            Job::Prepare => {
                // Do not stop capture on a speculative launch error. The
                // checked request still has to succeed after data sync.
                if let Err(e) = self.decoder.prepare().and_then(|()| index::prepare(db)) {
                    eprintln!("could not prepare verifier: {e}");
                }
                return Ok(());
            }
            Job::Seal(pending) => return pending.seal(dir, self.unresolved.take()),
            Job::Verify(f, closed, sync) => (f, closed, sync),
        };
        let dequeued = Instant::now();
        let age = dequeued.duration_since(closed);
        self.max_wait = self.max_wait.max(age);
        if age >= Duration::from_secs(2) {
            eprintln!("verification lag {} ms", age.as_millis());
        }
        self.decoder.stage(dir, &f, None)?;
        let checked = Instant::now();
        let request = if publisher
            .as_deref_mut()
            .is_some_and(analysis::Publisher::ready)
        {
            Request::Select
        } else if monitor.is_some() {
            Request::Inspect
        } else {
            Request::Verify
        };
        let verdict = self.decoder.check(request)?;
        let Verdict::Verified(evidence, batch) = verdict else {
            if matches!(verdict, Verdict::Inconclusive) {
                self.unresolved = Some(f.id);
                eprintln!(
                    "event=decode_unresolved id={} pos={} pending=1",
                    f.id, f.offset
                );
            }
            if let Some(monitor) = monitor {
                monitor.verdict(closed, None);
            }
            eprintln!("rejected fragment {} at {}", f.id, f.offset);
            return Ok(());
        };
        let decoded_at = Instant::now();
        let Range { start, end } = evidence.span;
        let commit_id = index::admit(db, &f, start, end)?;
        let committed = Instant::now();
        let offer = publisher.map_or(Offer::Disabled, |channel| {
            channel.publish(
                batch.as_ref(),
                [f.id, f.offset, f.crc.into(), start, end, commit_id],
            )
        });
        let metrics = Metrics {
            offer,
            sync,
            queue: age,
            read: checked.duration_since(dequeued),
            decode: decoded_at.duration_since(checked),
            index: committed.duration_since(decoded_at),
        };
        let total = committed.duration_since(closed);
        if total > self.max_total {
            self.max_total = total;
            self.slowest = metrics;
        }
        if let Some(monitor) = monitor {
            monitor.verdict(closed, Some((evidence, metrics)));
        }
        if start.is_multiple_of(90) && end.is_multiple_of(90) {
            crate::watch::notify(format_args!(
                "archive/{}.mp4 {} {} {}",
                f.id,
                f.offset,
                start / 90,
                end / 90
            ));
        } else {
            crate::watch::notify(format_args!(
                "archive/{}.mp4 {} {start} {end} ticks90k",
                f.id, f.offset
            ));
        }
        // At 6–7 pages per fragment, SQLite's automatic 1,000-page
        // checkpoint can make a committing camera pay for two extra syncs.
        // Move that work after publication. PASSIVE never waits for a reader
        // and SQLite retains its normal limit if a snapshot pins the WAL.
        if commit_id.is_multiple_of(128)
            && let Err(error) = db.query_row("PRAGMA main.wal_checkpoint(PASSIVE)", [], |_| Ok(()))
        {
            eprintln!("event=archive_checkpoint_failed {error}");
        }
        Ok(())
    }
}

#[cfg(feature = "archive")]
pub(super) fn recover(dir: &Path) -> io::Result<()> {
    reconcile(dir, &open(dir, None)?)
}

#[cfg(feature = "archive")]
fn reconcile(dir: &Path, db: &Connection) -> io::Result<()> {
    let mut verifier = Verifier::new(None)?;
    for entry in fs::read_dir(dir.join(".capture-watch"))? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() || path.extension().is_none_or(|e| e != "pending") {
            continue;
        }
        let id = path
            .file_stem()
            .and_then(|s| s.to_str()?.parse::<u64>().ok())
            .ok_or_else(|| invalid("invalid pending name"))?;
        let mut file = File::open(&path)?;
        file.sync_data()?;
        let pending = Pending::new(id, path, &file)?;
        let mut scan = || -> io::Result<()> {
            let mut scratch = Vec::new();
            let Some(Part::Init(init)) = pair(&mut file, &mut scratch)? else {
                return Err(invalid("missing initialization"));
            };
            pending.retain(dir)?;
            let mut offset = init.len() as u64;
            while let Some(part) = pair(&mut file, &mut scratch)? {
                let Part::Media(body) = part else {
                    return Err(invalid("unexpected second initialization"));
                };
                let f = Fragment::new(id, &init, offset, body)?;
                offset += f.len;
                let existing = db
                    .query_row(
                        "SELECT init,len,crc FROM fragments WHERE id=? AND pos=?",
                        params![id, f.offset],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()
                    .map_err(io::Error::other)?;
                if let Some(stored) = existing {
                    if stored != (f.init, f.len, f.crc) {
                        eprintln!("changed fragment {id} at {}", f.offset);
                    }
                    continue;
                }
                // Only malformed archive bytes justify quarantine. An
                // incomplete worker reply must leave this file retryable.
                verifier
                    .process(
                        dir,
                        db,
                        Job::Verify(f, Instant::now(), Duration::ZERO),
                        None,
                        None,
                    )
                    .map_err(io::Error::other)?;
            }
            Ok(())
        };
        match scan() {
            Ok(()) => {
                // A previous repair may have linked the file but failed its directory sync.
                File::open(dir.join("archive"))?.sync_all()?;
                pending.seal(dir, verifier.unresolved.take())?;
            }
            Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof) => {
                eprintln!("incomplete archive {id}: {e}");
                pending.check(&pending.path)?;
                if verifier.unresolved.take() == Some(id) {
                    // Retry the complete prefix before quarantining this tail.
                    continue;
                }
                renameat_with(
                    CWD,
                    &pending.path,
                    CWD,
                    pending.path.with_extension("rejected"),
                    RenameFlags::NOREPLACE,
                )?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(feature = "archive")]
pub(super) fn run(
    dir: &Path,
    source: &Path,
    queue: usize,
    sample_socket: Option<&crate::samples::Target>,
    stop: &AtomicBool,
    monitor: Option<&Monitor>,
    supervise: impl FnOnce(&Writer<'_>) -> io::Result<()>,
) -> io::Result<()> {
    if dir.join("coverage.sqlite").try_exists()? {
        return Err(io::Error::other("use a separate directory for archives"));
    }
    fs::create_dir_all(dir.join("archive"))?;
    let db = open(
        dir,
        Some(monitor.map_or(SourceClock::Media, Monitor::clock)),
    )?;
    reconcile(dir, &db)?;
    if let Some(guard) = monitor {
        let latest = db
            .query_row(
                "SELECT end90 FROM history_ranges ORDER BY start90 DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        guard.resume(latest);
    }
    let (tx, rx) = mpsc::sync_channel(queue);
    let mut worker = Verifier::new(sample_socket)?;
    let (epoch, _) = index::identity(&db)?;
    let mut publisher = monitor.and_then(|_| match analysis::Publisher::open(source, epoch) {
        Ok(publisher) => Some(publisher),
        Err(e) => {
            eprintln!("event=analysis_disabled kind={:?}", e.kind());
            None
        }
    });
    thread::scope(|scope| {
        let (quit, done) = mpsc::channel::<()>();
        if let Some(guard) = monitor
            && let Some(since) = guard.recover_since_ms()
        {
            scope.spawn(move || recovery::follow(dir, source, guard, since, &done));
        }
        let verifier = scope.spawn(move || {
            for job in rx {
                if let Err(e) = worker.process(dir, &db, job, monitor, publisher.as_mut()) {
                    stop.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
            eprintln!(
                "verification peak wait_ms={} total_ms={} total_us={} {}",
                worker.max_wait.as_millis(),
                worker.max_total.as_millis(),
                worker.max_total.as_micros(),
                worker.slowest
            );
            Ok(())
        });
        let outcome = supervise(&Writer {
            dir,
            tx: &tx,
            monitor,
            prepare: Once::new(),
            pressure: AtomicUsize::new(0),
        });
        drop(quit);
        drop(tx);
        verifier
            .join()
            .map_err(|_| io::Error::other("verifier failed"))??;
        outcome
    })
}

fn reader(dir: &Path) -> io::Result<(Connection, SourceClock, [u8; 16], u64)> {
    let db = Connection::open_with_flags(
        dir.join("archive/index.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)?;
    let clock = index::clock(&db)?;
    let (epoch, edits) = index::validate(&db)?;
    Ok((db, clock, epoch, edits))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Units {
    Milliseconds,
    Ticks,
}

impl Units {
    fn print_fragment(self, f: &Fragment, times: &Range<u64>) -> io::Result<()> {
        let scale = self.scale();
        if !times.start.is_multiple_of(scale) || !times.end.is_multiple_of(scale) {
            return Err(invalid(
                "fractional fragment boundary, retry with --ticks90k",
            ));
        }
        let kind = if self == Units::Ticks {
            "fragment90k"
        } else {
            "fragment"
        };
        writeln!(
            io::stdout().lock(),
            "{kind} archive/{}.mp4 {} {} {} {} {}",
            f.id,
            f.init,
            f.offset,
            f.len,
            times.start / scale,
            times.end / scale
        )
    }

    fn scale(self) -> u64 {
        match self {
            Self::Milliseconds => 90,
            Self::Ticks => 1,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Milliseconds => "ms",
            Self::Ticks => "ticks90k",
        }
    }

    fn window(self, start: &str, end: &str) -> io::Result<Range<u64>> {
        let ticks = |s: &str| {
            s.parse::<u64>()
                .ok()
                .and_then(|v| v.checked_mul(self.scale()))
                .filter(|&v| i64::try_from(v).is_ok())
                .ok_or_else(|| invalid("invalid archive timestamp"))
        };
        let window = ticks(start)?..ticks(end)?;
        if window.is_empty() {
            return Err(invalid("expected START < END"));
        }
        Ok(window)
    }
}

pub(super) fn query(dir: &Path, action: &str, args: &[String]) -> io::Result<()> {
    let (mut second, args) = match args {
        #[cfg(feature = "native-fragment")]
        [flag, rest @ ..] if action == "native-verify" && flag == "--parallel" => {
            (Some(Decoder::native()?), rest)
        }
        _ => (None, args),
    };
    let (units, args) = match args {
        [mode, rest @ ..] if mode == "--ticks90k" => (Units::Ticks, rest),
        _ => (Units::Milliseconds, args),
    };
    let (db, clock, ..) = reader(dir)?;
    let mut decoder = match action {
        #[cfg(feature = "archive")]
        "verify" => Some(Decoder::new(None)?),
        #[cfg(feature = "native-fragment")]
        "native-verify" => Some(Decoder::native()?),
        _ => None,
    };
    let mut respond = |start: &str, end: &str| {
        let window = units.window(start, end)?;
        // A persistent reader can see a new index format between requests.
        if index::clock(&db)? != clock {
            return Err(invalid("archive clock changed during query"));
        }
        match action {
            "history" => indexed(&db, window, units),
            #[cfg(feature = "archive")]
            "review" => decoder::review(
                &review_input(dir, &db, &window)?,
                &window,
                units == Units::Ticks,
            ),
            _ => media_window(dir, &db, window, units, decoder.as_mut(), second.as_mut()),
        }
    };
    match args {
        [start, end] => return respond(start, end),
        [mode] if mode == "--stdin" => {}
        _ => return Err(invalid("expected [--ticks90k] (START END | --stdin)")),
    }
    let mut input = io::stdin().lock();
    let mut line = String::new();
    loop {
        line.clear();
        if input.by_ref().take(64).read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut fields = line.split_ascii_whitespace();
        let (Some(start), Some(end), None) = (fields.next(), fields.next(), fields.next()) else {
            return Err(invalid("expected START END"));
        };
        if !line.ends_with('\n') {
            return Err(invalid("missing newline or oversized archive request"));
        }
        respond(start, end)?;
        writeln!(io::stdout().lock(), "done")?;
    }
}

fn indexed(db: &Connection, window: Range<u64>, units: Units) -> io::Result<()> {
    // An arbitrarily slow reader must not pin the live WAL. Snapshot just
    // the disjoint ranges for this reply in SQLite's spillable temp store.
    let Range { start: lo, end: hi } = window;
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS reply(start90 INTEGER PRIMARY KEY,end90 INTEGER);
                      DELETE FROM temp.reply;",
    )
    .map_err(io::Error::other)?;
    db.prepare_cached(
        "INSERT INTO temp.reply SELECT start90,end90 FROM history_ranges
         WHERE start90 >= coalesce((SELECT max(start90) FROM history_ranges WHERE start90<=?1),?1)
         AND start90 < ?2 AND end90 > ?1",
    )
    .and_then(|mut stmt| stmt.execute([lo, hi]))
    .map_err(io::Error::other)?;
    let mut stmt = db
        .prepare_cached("SELECT start90,end90 FROM temp.reply ORDER BY start90")
        .map_err(io::Error::other)?;
    let rows = stmt
        .query_map([], |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)))
        .map_err(io::Error::other)?;
    let scale = units.scale();
    let mut end = lo / scale;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for row in rows {
        let (start, stop) = row.map_err(io::Error::other)?;
        // Only whole units of merged coverage count. Rounding each GOP
        // before merging could invent a gap at every fractional boundary.
        let begin = start.max(lo).div_ceil(scale);
        let last = stop.min(hi) / scale;
        if begin >= last {
            continue;
        }
        if begin > end {
            writeln!(out, "unknown {end}..{begin} {}", units.label())?;
        }
        end = last;
        writeln!(out, "indexed {begin}..{end} {}", units.label())?;
    }
    if end < hi / scale {
        writeln!(out, "unknown {end}..{} {}", hi / scale, units.label())?;
    }
    out.flush()
}

// Release the SQLite read transaction before touching any media or pipe.
// The complete order key keeps same-time replays across page boundaries.
// A reconnect can append behind that key. Only include commits visible
// when this request read its upper bound.
fn page(
    db: &Connection,
    lo: u64,
    after: [u64; 4],
    until: [u64; 4],
    through: u64,
) -> io::Result<Vec<(Fragment, Range<u64>)>> {
    let mut stmt = db
        .prepare_cached(
            "SELECT id,init,pos,len,crc,start90,end90 FROM fragments
         WHERE (start90,end90,id,pos) > (?1,?2,?3,?4)
         AND (start90,end90,id,pos) <= (?5,?6,?7,?8) AND end90 > ?9 AND commit_id <= ?10
         ORDER BY start90,end90,id,pos LIMIT 64",
        )
        .map_err(io::Error::other)?;
    let [start, end, id, pos] = after;
    let [last_start, last_end, last_id, last_pos] = until;
    let rows = stmt
        .query_map(
            [
                start, end, id, pos, last_start, last_end, last_id, last_pos, lo, through,
            ],
            |row| Ok((Fragment::from_row(row)?, row.get(5)?..row.get(6)?)),
        )
        .map_err(io::Error::other)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(io::Error::other)
}

// A reconnect may repeat an entire GOP. Check every identical-time
// copy before emitting pixels. A matching CRC alone cannot prove equality.
#[cfg(feature = "codec-shadow")]
pub(super) fn shadow_export(dir: &Path, start: &str, end: &str) -> io::Result<()> {
    let window = Units::Ticks.window(start, end)?;
    let (db, ..) = reader(dir)?;
    decoder::shadow::export(review_input(dir, &db, &window)?, &window)
}

#[cfg(feature = "archive")]
fn review_input(dir: &Path, db: &Connection, window: &Range<u64>) -> io::Result<File> {
    let Range { start, end } = *window;
    let (until, through): (_, u64) = db
        .prepare_cached(
            "SELECT id,pos,(SELECT max(commit_id) FROM fragments)
         FROM fragments WHERE start90=? AND end90=?
         ORDER BY id DESC,pos DESC LIMIT 1",
        )
        .map_err(io::Error::other)?
        .query_row([start, end], |row| {
            Ok(([start, end, row.get(0)?, row.get(1)?], row.get(2)?))
        })
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("missing exact review interval"))?;
    let mut input = decoder::scratch()?;
    let mut first = None;
    let mut after = [start, end, 0, 0];
    while after < until {
        let rows = page(db, start, after, until, through)?;
        if rows.is_empty() {
            return Err(invalid("incomplete review interval"));
        }
        for (fragment, _) in rows {
            after = [start, end, fragment.id, fragment.offset];
            if let Some(prior) = &first {
                match fragment.copy_checked(dir, io::sink(), Some(prior)) {
                    Ok(Replay::Identical) => {}
                    Ok(Replay::Distinct) => return Err(invalid("ambiguous review interval")),
                    Ok(Replay::PriorUnavailable(e)) | Err(e) => {
                        return Err(invalid(&format!("ambiguous review interval: {e}")));
                    }
                }
            } else {
                fragment.copy_checked(dir, &mut input, None)?;
                first = Some(fragment);
            }
        }
    }
    Ok(input)
}

fn snapshot(db: &Connection, end: u64) -> io::Result<([u64; 4], u64, u64)> {
    // A live recorder can append faster than a scrub decodes. Freeze its
    // upper key and maximum lookback together, before reading any media.
    Ok(db
        .prepare_cached(
            "SELECT start90,end90,id,pos,(SELECT max(end90-start90) FROM fragments),
               (SELECT max(commit_id) FROM fragments)
         FROM fragments WHERE start90 < ?1 ORDER BY start90 DESC,end90 DESC,id DESC,pos DESC LIMIT 1",
        )
        .map_err(io::Error::other)?
        .query_row([end], |row| {
            Ok((
                [row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?],
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .optional()
        .map_err(io::Error::other)?
        .unwrap_or(([0; 4], 0, 0)))
}

enum GroupCheck {
    Checked(Replay),
    Unreadable(io::Error),
    Invalid,
}

fn check_group(
    dir: &Path,
    decoder: Option<&mut Decoder>,
    f: &Fragment,
    times: &Range<u64>,
    prior: Option<&Fragment>,
) -> io::Result<GroupCheck> {
    let Some(d) = decoder else {
        return Ok(match f.copy_checked(dir, io::sink(), prior) {
            Ok(replay) => GroupCheck::Checked(replay),
            Err(e) => GroupCheck::Unreadable(e),
        });
    };
    match d.stage(dir, f, prior) {
        Err(e) => Ok(GroupCheck::Unreadable(e)),
        Ok(Replay::Identical) => Ok(GroupCheck::Checked(Replay::Identical)),
        Ok(replay) => match d.check(Request::Verify)? {
            Verdict::Verified(e, ..) if e.span == *times => Ok(GroupCheck::Checked(replay)),
            _ => Ok(GroupCheck::Invalid),
        },
    }
}

fn media_window(
    dir: &Path,
    db: &Connection,
    window: Range<u64>,
    units: Units,
    mut decoder: Option<&mut Decoder>,
    mut second: Option<&mut Decoder>,
) -> io::Result<()> {
    let lo = window.start;
    let (until, longest, through) = snapshot(db, window.end)?;
    let mut after = [lo.saturating_sub(longest), 0, 0, 0];
    let mut spans: Vec<Range<u64>> = Vec::new();
    let mut damaged = false;
    // Reconnects can interleave copies of different recordings at the
    // same time. Keep at most one page of representatives, never pixels.
    let mut interval = 0..0;
    let mut copies = VecDeque::new();
    while after < until {
        let rows = page(db, lo, after, until, through)?;
        if rows.is_empty() {
            break;
        }
        let mut rows = rows.into_iter().peekable();
        let mut ahead = None;
        while let Some((f, times)) = rows.next() {
            after = [times.start, times.end, f.id, f.offset];
            if interval != times {
                copies.clear();
                interval = times.clone();
            }
            let prior = copies.iter().rev().find(|p| f.could_repeat(p));
            let check = if let Some(result) = ahead.take() {
                result
            } else if let Some(peer) = second.as_deref_mut()
                && let Some((next, span)) = rows.peek()
                && *span != times
            {
                thread::scope(|scope| {
                    let job = thread::Builder::new()
                        .spawn_scoped(scope, || check_group(dir, Some(peer), next, span, None))?;
                    let current = check_group(dir, decoder.as_deref_mut(), &f, &times, prior);
                    ahead = Some(
                        job.join()
                            .map_err(|_| io::Error::other("parallel verifier failed"))?,
                    );
                    current
                })
            } else {
                check_group(dir, decoder.as_deref_mut(), &f, &times, prior)
            };
            let replay = match check? {
                GroupCheck::Checked(Replay::Identical) => continue,
                GroupCheck::Checked(replay) => replay,
                GroupCheck::Unreadable(e) => {
                    damaged = true;
                    eprintln!(
                        "excluded changed or missing fragment {} at {}: {e}",
                        f.id, f.offset
                    );
                    continue;
                }
                GroupCheck::Invalid => {
                    damaged = true;
                    eprintln!("excluded invalid fragment {} at {}", f.id, f.offset);
                    continue;
                }
            };
            match replay {
                Replay::PriorUnavailable(e) => {
                    damaged = true;
                    eprintln!("earlier copy at {} ticks90k unavailable: {e}", times.start);
                }
                Replay::Distinct if !copies.is_empty() => {
                    eprintln!("conflicting footage at {} ticks90k", times.start);
                }
                _ => {}
            }
            units.print_fragment(&f, &times)?;
            if copies.len() == 64 {
                copies.pop_front();
            }
            copies.push_back(f);
            if let Some(last) = spans.last_mut()
                && last.end >= times.start
            {
                last.end = last.end.max(times.end);
            } else {
                spans.push(times);
            }
        }
    }
    for gap in argus_timeline::recording_gaps(window, &spans) {
        writeln!(
            io::stdout().lock(),
            "unknown {}..{} {}",
            gap.start / units.scale(),
            gap.end / units.scale(),
            units.label()
        )?;
    }
    if decoder.is_some() && damaged {
        return Err(invalid("damaged archive evidence"));
    }
    Ok(())
}

#[cfg(feature = "archive")]
#[cfg(test)]
#[test]
fn unreadable_prior_cannot_hide_a_valid_replay() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("argus-prior-{}", std::process::id()));
    fs::create_dir(&dir)?;
    fs::create_dir(dir.join("archive"))?;
    let body = vec![42; 24_000];
    let prior = Fragment::new(1, b"init", 4, &body)?;
    let current = Fragment::new(2, b"init", 8, &body)?;
    let mut file = File::create_new(dir.join("archive/2.mp4"))?;
    file.write_all(b"init----")?;
    file.write_all(&body)?;
    for truncated in [false, true] {
        if truncated {
            fs::write(
                dir.join("archive/1.mp4"),
                [b"init".as_slice(), &body[..20_000]].concat(),
            )?;
        }
        let mut out = Vec::new();
        let result = current.copy_checked(&dir, &mut out, Some(&prior))?;
        let expected = if truncated {
            ErrorKind::UnexpectedEof
        } else {
            ErrorKind::NotFound
        };
        assert!(matches!(result, Replay::PriorUnavailable(e) if e.kind() == expected));
        assert_eq!(&out[..4], b"init");
        assert_eq!(&out[4..], body);
    }
    let mut changed = body.clone();
    changed[23_999] = 43;
    fs::write(
        dir.join("archive/1.mp4"),
        [b"init".as_slice(), &changed].concat(),
    )?;
    assert!(matches!(
        current.copy_checked(&dir, io::sink(), Some(&prior))?,
        Replay::Distinct
    ));
    fs::remove_dir_all(dir)
}

#[cfg(feature = "archive")]
#[cfg(test)]
#[test]
fn smaller_fragments_reuse_storage_without_exposing_old_bytes() -> io::Result<()> {
    let big = b"\0\0\0\x08moof\0\0\0\x10mdatabcdefgh";
    let small = b"\0\0\0\x08moof\0\0\0\x09mdatZ";
    let input = [&big[..], &small[..], &big[..], &small[..16]].concat();
    let mut reader = input.as_slice();
    let mut scratch = Vec::new();
    assert!(matches!(pair(&mut reader, &mut scratch)?, Some(Part::Media(b)) if b == big));
    let budget = allocation_counter::measure(|| {
        for expected in [&small[..], &big[..]] {
            assert!(
                matches!(pair(&mut reader, &mut scratch), Ok(Some(Part::Media(b))) if b == expected)
            );
        }
    });
    assert_eq!(budget.count_total, 0);
    assert!(
        matches!(pair(&mut reader, &mut scratch), Err(e) if e.kind() == ErrorKind::UnexpectedEof)
    );
    Ok(())
}

#[cfg(feature = "archive")]
#[cfg(test)]
#[test]
fn a_large_keyframe_does_not_pin_its_buffer_while_idle() -> io::Result<()> {
    let mut scratch = Vec::new();
    let mut input = b"\0\0\0\x08moof\0\x10\0\0mdat".chain(io::repeat(42));
    assert!(
        matches!(pair(&mut input, &mut scratch)?, Some(Part::Media(b)) if b.len() == (1<<20) + 8)
    );
    assert!(pair(&mut io::empty(), &mut scratch)?.is_none());
    assert_eq!(scratch.capacity(), 0);
    Ok(())
}
