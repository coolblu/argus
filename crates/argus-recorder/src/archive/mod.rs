//! Append-only fragmented MP4. The muxer owns codec and timestamp details.
//! Only complete, independently decoded moof/mdat pairs enter coverage.
mod decoder;
use super::media;
use crate::watch::service::Monitor;
use decoder::Decoder;
pub(crate) use decoder::{Decoded, Pictures, worker};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::fs::{self, File};
use std::io::{self, BufRead, ErrorKind, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

// Bound allocations even for a damaged size field or a missing keyframe.
const MAX_BYTES: u64 = 64 << 20;

fn invalid(msg: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, msg.to_owned())
}

// Only accept the narrow layout produced by our single-track FFmpeg command.
// An EOF between boxes is clean only at a fragment boundary.
fn pair(input: &mut impl Read, first: [u8; 4], second: [u8; 4]) -> io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    for tag in [first, second] {
        let mut size = [0; 4];
        if input.read(&mut size[..1])? == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(ErrorKind::UnexpectedEof.into());
        }
        input.read_exact(&mut size[1..])?;
        let n = u32::from_be_bytes(size) as usize;
        if n < 8 || n as u64 + buf.len() as u64 > MAX_BYTES {
            return Err(invalid("invalid MP4 box size"));
        }
        let start = buf.len();
        buf.extend_from_slice(&size);
        buf.resize(start + n, 0);
        input.read_exact(&mut buf[start + 4..])?;
        if buf[start + 4..start + 8] != tag {
            return Err(invalid("unexpected MP4 box"));
        }
    }
    Ok(Some(buf))
}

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
            && (p.init, p.len, p.crc) == (self.init, self.len, self.crc)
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

enum Job {
    Verify(Fragment, Instant, Duration),
    Seal(PathBuf),
}

#[derive(Default)]
pub(crate) struct Latency {
    pub(crate) sync: Duration,
    pub(crate) queue: Duration,
    pub(crate) read: Duration,
    pub(crate) decode: Duration,
    pub(crate) index: Duration,
}

fn send(tx: &SyncSender<Job>, job: Job) -> io::Result<()> {
    match tx.try_send(job) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(job)) => {
            eprintln!("verification queue full, applying source backpressure");
            tx.send(job)
                .map_err(|_| io::Error::other("verifier exited"))
        }
        Err(TrySendError::Disconnected(_)) => Err(io::Error::other("verifier exited")),
    }
}

pub(super) struct Writer<'a> {
    dir: &'a Path,
    tx: &'a SyncSender<Job>,
    monitor: Option<&'a Monitor>,
}

fn write_stream(writer: &Writer<'_>, mut input: impl Read, limit: usize) -> io::Result<()> {
    let Writer { dir, tx, monitor } = *writer;
    let Some(init) = pair(&mut input, *b"ftyp", *b"moov")? else {
        return Ok(());
    };
    while let Some(mut body) = pair(&mut input, *b"moof", *b"mdat")? {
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
        file.write_all(&init)?;
        let mut offset = init.len() as u64;
        for i in 1..=limit {
            let frag = Fragment::new(id, &init, offset, &body)?;
            file.write_all(&body)?;
            drop(body);
            let written = Instant::now();
            file.sync_data()?;
            let closed = Instant::now();
            offset += frag.len;
            send(
                tx,
                Job::Verify(frag, closed, closed.duration_since(written)),
            )?;
            if i == limit {
                break;
            }
            let Some(next) = pair(&mut input, *b"moof", *b"mdat")? else {
                break;
            };
            if let Some(guard) = monitor
                && let Err(e) = guard.headroom(next.len() as u64)
            {
                send(tx, Job::Seal(pending))?;
                return Err(e);
            }
            body = next;
        }
        send(tx, Job::Seal(pending))?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceClock {
    Media,
    UnixMs,
}

// A timed producer maps the zero of a connection's local TS clock to
// Unix milliseconds. Apply this offset on MP4 output, after the 33-bit
// transport clock. Never guess from receipt time or scan media for a header.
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
    // FFmpeg parses duration options in signed microseconds.
    if &header[..8] != b"ARGUS01\n" || ms == 0 || ms > i64::MAX.unsigned_abs() / 1000 {
        return Err(invalid("invalid source clock"));
    }
    Ok(ms)
}

pub(super) fn capture(
    writer: &Writer<'_>,
    mut input: UnixStream,
    limit: usize,
    idle: Duration,
    stop: &AtomicBool,
    pump: impl FnOnce(&mut UnixStream, &mut UnixStream, &mut Child) -> io::Result<bool>,
) -> io::Result<()> {
    let timed = writer
        .monitor
        .is_some_and(|m| m.clock() == SourceClock::UnixMs);
    let mut command = media::copy_video();
    if timed {
        let ms = origin(&mut input, idle, stop)?;
        command.args(["-output_ts_offset", &format!("{ms}ms")]);
    }
    let (mut feed, peer) = UnixStream::pair()?;
    let mut mux = command
        .args([
            "-movie_timescale",
            "90000",
            "-video_track_timescale",
            "90000",
            "-movflags",
            "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
            "-flush_packets",
            "1",
            "-f",
            "mp4",
            "pipe:1",
        ])
        .stdin(Stdio::from(OwnedFd::from(peer)))
        .stdout(Stdio::piped())
        .spawn()?;
    // Command retains its copy of stdin. A dead muxer must wake the
    // packet pump immediately, even with a long source idle timeout.
    drop(command);
    let out = mux
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing mux output"))?;
    thread::scope(|scope| {
        let writer = scope.spawn(move || write_stream(writer, out, limit));
        let sent = pump(&mut input, &mut feed, &mut mux);
        drop(feed);
        let drained = crate::watch::drain_mux(&mut mux, idle, stop, sent, || Ok(()));
        let saved = writer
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

fn schema_version(db: &Connection) -> io::Result<i64> {
    let version = db
        .prepare_cached("PRAGMA user_version")
        .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
        .map_err(io::Error::other)?;
    match version {
        0..=2 => Ok(version),
        _ => Err(io::Error::new(
            ErrorKind::InvalidInput,
            "unsupported archive schema",
        )),
    }
}

fn open(dir: &Path, writer: Option<SourceClock>) -> io::Result<Connection> {
    let path = dir.join("archive/index.sqlite");
    let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let existing = path
        .try_exists()?
        .then(|| Connection::open_with_flags(&path, flags - OpenFlags::SQLITE_OPEN_CREATE))
        .transpose()
        .map_err(io::Error::other)?;
    // An orphaned MP4 carries no clock domain. Never reset it to a
    // relative timeline by recreating an index during recovery.
    if !existing
        .as_ref()
        .map(|db| db.table_exists(None, "fragments"))
        .transpose()
        .map_err(io::Error::other)?
        .unwrap_or(false)
    {
        for path in ["archive", ".capture-watch"] {
            for entry in fs::read_dir(dir.join(path))? {
                if entry?
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "mp4" || ext == "pending")
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        "missing archive index",
                    ));
                }
            }
        }
    }
    let mut db = match existing {
        Some(db) => db,
        None => Connection::open_with_flags(path, flags).map_err(io::Error::other)?,
    };
    let version = schema_version(&db)?;
    let wrong_clock =
        || io::Error::new(ErrorKind::InvalidInput, "source clock differs from archive");
    if version != 0 && writer.is_some_and(|clock| (clock == SourceClock::UnixMs) != (version == 2))
    {
        return Err(wrong_clock());
    }
    // New indexes write smaller WAL frames for each individual commit.
    // SQLite leaves the page size of populated databases unchanged.
    db.execute_batch("PRAGMA page_size=1024; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
       CREATE TABLE IF NOT EXISTS fragments(
          id INTEGER NOT NULL, init INTEGER NOT NULL, pos INTEGER NOT NULL, len INTEGER NOT NULL, crc INTEGER NOT NULL,
          start INTEGER NOT NULL, end INTEGER NOT NULL CHECK(end>start), PRIMARY KEY(id,pos)
       ) WITHOUT ROWID;
       CREATE INDEX IF NOT EXISTS times ON fragments(start,end);
       CREATE INDEX IF NOT EXISTS spans ON fragments(end-start);").map_err(io::Error::other)?;
    if version == 0 {
        let tx = db.transaction().map_err(io::Error::other)?;
        tx.execute_batch(include_str!("history.sql"))
            .map_err(io::Error::other)?;
        if writer == Some(SourceClock::UnixMs) {
            // Only an empty archive can opt in. Version 2 uses the same
            // range index, but prevents older writers from mixing clocks.
            if tx
                .query_row("SELECT EXISTS(SELECT 1 FROM fragments)", [], |row| {
                    row.get::<_, bool>(0)
                })
                .map_err(io::Error::other)?
                || fs::read_dir(dir.join(".capture-watch"))?
                    .next()
                    .transpose()?
                    .is_some()
            {
                return Err(wrong_clock());
            }
            tx.pragma_update(None, "user_version", 2)
                .map_err(io::Error::other)?;
        }
        tx.commit().map_err(io::Error::other)?;
    }
    Ok(db)
}

// Each successful decode earns its own durable acknowledgment. A later
// read or index failure must not roll back an already verified prefix.
fn process(
    dir: &Path,
    db: &Connection,
    decoder: &mut Decoder,
    job: Job,
    peaks: &mut [Duration; 2],
    monitor: Option<&Monitor>,
) -> io::Result<()> {
    let (f, closed, sync) = match job {
        Job::Seal(path) => return fs::remove_file(path),
        Job::Verify(f, closed, sync) => (f, closed, sync),
    };
    let dequeued = Instant::now();
    let age = dequeued.duration_since(closed);
    peaks[0] = peaks[0].max(age);
    if age >= Duration::from_secs(2) {
        eprintln!("verification lag {} ms", age.as_millis());
    }
    f.copy_checked(dir, decoder.input()?, None)?;
    let checked = Instant::now();
    let Some(evidence) = decoder.check(monitor.is_some())? else {
        if let Some(monitor) = monitor {
            monitor.verdict(closed, None);
        }
        eprintln!("rejected fragment {} at {}", f.id, f.offset);
        return Ok(());
    };
    let decoded_at = Instant::now();
    let (start, end) = (ms(evidence.span.start)?, ms(evidence.span.end)?);
    let inserted = db
        .prepare_cached("INSERT INTO fragments VALUES(?,?,?,?,?,?,?)")
        .and_then(|mut stmt| {
            stmt.execute(params![f.id, f.init, f.offset, f.len, f.crc, start, end])
        })
        .map_err(io::Error::other)?;
    if inserted != 1 {
        return Err(io::Error::other(
            "archive index did not insert the fragment",
        ));
    }
    let committed = Instant::now();
    peaks[1] = peaks[1].max(committed.duration_since(closed));
    if let Some(monitor) = monitor {
        let latency = Latency {
            sync,
            queue: age,
            read: checked.duration_since(dequeued),
            decode: decoded_at.duration_since(checked),
            index: committed.duration_since(decoded_at),
        };
        monitor.verdict(closed, Some((evidence, latency)));
    }
    crate::watch::notify(format_args!(
        "archive/{}.mp4 {} {start} {end}",
        f.id, f.offset
    ));
    Ok(())
}

pub(super) fn recover(dir: &Path) -> io::Result<()> {
    reconcile(dir, &open(dir, None)?)
}

fn reconcile(dir: &Path, db: &Connection) -> io::Result<()> {
    let mut decoder = Decoder::new(None)?;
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
        let mut scan = || -> io::Result<()> {
            let init = pair(&mut file, *b"ftyp", *b"moov")?
                .ok_or_else(|| invalid("missing initialization"))?;
            let mut offset = init.len() as u64;
            while let Some(body) = pair(&mut file, *b"moof", *b"mdat")? {
                let f = Fragment::new(id, &init, offset, &body)?;
                drop(body);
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
                process(
                    dir,
                    db,
                    &mut decoder,
                    Job::Verify(f, Instant::now(), Duration::ZERO),
                    &mut [Duration::ZERO; 2],
                    None,
                )?;
            }
            Ok(())
        };
        match scan() {
            Ok(()) => fs::remove_file(path)?,
            Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof) => {
                eprintln!("incomplete archive {id}: {e}");
                fs::rename(&path, path.with_extension("rejected"))?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) fn run(
    dir: &Path,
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
                "SELECT end FROM history_ranges ORDER BY start DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        guard.resume(latest.map(Duration::from_millis));
    }
    let (tx, rx) = mpsc::sync_channel(queue);
    let mut decoder = Decoder::new(sample_socket)?;
    thread::scope(|scope| {
        let verifier = scope.spawn(move || {
            let mut peaks = [Duration::ZERO; 2];
            for job in rx {
                if let Err(e) = process(dir, &db, &mut decoder, job, &mut peaks, monitor) {
                    stop.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
            eprintln!(
                "verification peak wait_ms={} total_ms={}",
                peaks[0].as_millis(),
                peaks[1].as_millis()
            );
            Ok(())
        });
        let outcome = supervise(&Writer {
            dir,
            tx: &tx,
            monitor,
        });
        drop(tx);
        verifier
            .join()
            .map_err(|_| io::Error::other("verifier failed"))??;
        outcome
    })
}

fn reader(dir: &Path) -> io::Result<Connection> {
    Connection::open_with_flags(
        dir.join("archive/index.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)
}

fn ms(t: Duration) -> io::Result<u64> {
    u64::try_from(t.as_millis()).map_err(io::Error::other)
}

pub(super) fn query(dir: &Path, action: &str, window: Option<Range<Duration>>) -> io::Result<()> {
    let db = reader(dir)?;
    let mut decoder = (action == "verify")
        .then(|| Decoder::new(None))
        .transpose()?;
    let mut respond = |window: Range<Duration>| {
        // A persistent reader can see a new index format between requests.
        schema_version(&db)?;
        match action {
            "history" => indexed(&db, window),
            "review" => review(dir, &db, &window),
            _ => media_window(dir, &db, window, decoder.as_mut()),
        }
    };
    if let Some(window) = window {
        return respond(window);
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
            return Err(invalid("expected START_MS END_MS"));
        };
        if !line.ends_with('\n') {
            return Err(invalid("missing newline or oversized archive request"));
        }
        respond(crate::time_window(start, end)?)?;
        writeln!(io::stdout().lock(), "done")?;
    }
}

fn indexed(db: &Connection, window: Range<Duration>) -> io::Result<()> {
    // An arbitrarily slow reader must not pin the live WAL. Snapshot just
    // the disjoint ranges for this reply in SQLite's spillable temp store.
    let (lo, hi) = (ms(window.start)?, ms(window.end)?);
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS reply(start INTEGER PRIMARY KEY,end INTEGER);
                      DELETE FROM temp.reply;",
    )
    .map_err(io::Error::other)?;
    db.prepare_cached(
        "INSERT INTO temp.reply SELECT start,end FROM history_ranges
         WHERE start >= coalesce((SELECT max(start) FROM history_ranges WHERE start<=?1),?1)
         AND start < ?2 AND end > ?1",
    )
    .and_then(|mut stmt| stmt.execute([lo, hi]))
    .map_err(io::Error::other)?;
    let mut stmt = db
        .prepare_cached("SELECT start,end FROM temp.reply ORDER BY start")
        .map_err(io::Error::other)?;
    let rows = stmt
        .query_map([], |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)))
        .map_err(io::Error::other)?;
    let mut end = lo;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for row in rows {
        let (start, stop) = row.map_err(io::Error::other)?;
        if start > end {
            writeln!(out, "unknown {end}..{start} ms")?;
        }
        let begin = start.max(lo);
        end = stop.min(hi);
        writeln!(out, "indexed {begin}..{end} ms")?;
    }
    if end < hi {
        writeln!(out, "unknown {end}..{hi} ms")?;
    }
    out.flush()
}

// Release the SQLite read transaction before touching any media or pipe.
// The complete order key keeps same-time replays across page boundaries.
fn page(
    db: &Connection,
    lo: u64,
    after: [u64; 4],
    until: [u64; 4],
) -> io::Result<Vec<(Fragment, Range<u64>)>> {
    let mut stmt = db
        .prepare_cached(
            "SELECT id,init,pos,len,crc,start,end FROM fragments
         WHERE (start,end,id,pos) > (?1,?2,?3,?4)
         AND (start,end,id,pos) <= (?5,?6,?7,?8) AND end > ?9
         ORDER BY start,end,id,pos LIMIT 64",
        )
        .map_err(io::Error::other)?;
    let [start, end, id, pos] = after;
    let [last_start, last_end, last_id, last_pos] = until;
    let rows = stmt
        .query_map(
            [
                start, end, id, pos, last_start, last_end, last_id, last_pos, lo,
            ],
            |row| Ok((Fragment::from_row(row)?, row.get(5)?..row.get(6)?)),
        )
        .map_err(io::Error::other)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(io::Error::other)
}

// A reconnect may repeat an entire GOP. Check every identical-time
// copy before emitting pixels. A matching CRC alone cannot prove equality.
fn review(dir: &Path, db: &Connection, window: &Range<Duration>) -> io::Result<()> {
    let (start, end) = (ms(window.start)?, ms(window.end)?);
    let until = db
        .prepare_cached(
            "SELECT id,pos FROM fragments WHERE start=? AND end=?
         ORDER BY id DESC,pos DESC LIMIT 1",
        )
        .map_err(io::Error::other)?
        .query_row([start, end], |row| {
            Ok([start, end, row.get(0)?, row.get(1)?])
        })
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("missing exact review interval"))?;
    let mut input = decoder::scratch()?;
    let mut first = None;
    let mut after = [start, end, 0, 0];
    while after < until {
        let rows = page(db, start, after, until)?;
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
    decoder::review(&input, window)
}

fn media_window(
    dir: &Path,
    db: &Connection,
    window: Range<Duration>,
    mut decoder: Option<&mut Decoder>,
) -> io::Result<()> {
    // A live recorder can append faster than a scrub decodes. Freeze its
    // upper key and maximum lookback together, before reading any media.
    let lo = ms(window.start)?;
    let (until, longest): ([u64; 4], u64) = db
        .prepare_cached(
            "SELECT start,end,id,pos,(SELECT max(end-start) FROM fragments)
         FROM fragments WHERE start < ?1 ORDER BY start DESC,end DESC,id DESC,pos DESC LIMIT 1",
        )
        .map_err(io::Error::other)?
        .query_row([ms(window.end)?], |row| {
            Ok((
                [row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?],
                row.get(4)?,
            ))
        })
        .optional()
        .map_err(io::Error::other)?
        .unwrap_or(([0; 4], 0));
    let mut after = [lo.saturating_sub(longest), 0, 0, 0];
    let mut spans: Vec<Range<Duration>> = Vec::new();
    let mut damaged = false;
    let mut previous: Option<(Fragment, Range<u64>)> = None;
    while after < until {
        let rows = page(db, lo, after, until)?;
        if rows.is_empty() {
            break;
        }
        for (f, times) in rows {
            after = [times.start, times.end, f.id, f.offset];
            let span = Duration::from_millis(times.start)..Duration::from_millis(times.end);
            let prior = previous
                .as_ref()
                .filter(|(_, t)| *t == times)
                .map(|(f, _)| f);
            let read = match &mut decoder {
                Some(d) => f.copy_checked(dir, d.input()?, prior),
                None => f.copy_checked(dir, io::sink(), prior),
            };
            let replay = match read {
                Ok(replay) => replay,
                Err(e) => {
                    damaged = true;
                    eprintln!(
                        "excluded changed or missing fragment {} at {}: {e}",
                        f.id, f.offset
                    );
                    continue;
                }
            };
            if let Some(d) = &mut decoder
                && d.check(false)?.as_ref().map(|d| &d.span) != Some(&span)
            {
                damaged = true;
                eprintln!("excluded invalid fragment {} at {}", f.id, f.offset);
                continue;
            }
            match replay {
                Replay::Identical => continue,
                Replay::PriorUnavailable(e) => {
                    damaged = true;
                    eprintln!("earlier copy at {} ms unavailable: {e}", times.start);
                }
                Replay::Distinct if prior.is_some() => {
                    eprintln!("conflicting footage at {} ms", times.start);
                }
                Replay::Distinct => {}
            }
            writeln!(
                io::stdout().lock(),
                "fragment archive/{}.mp4 {} {} {} {} {}",
                f.id,
                f.init,
                f.offset,
                f.len,
                times.start,
                times.end
            )?;
            previous = Some((f, times));
            if let Some(last) = spans.last_mut()
                && last.end >= span.start
            {
                last.end = last.end.max(span.end);
            } else {
                spans.push(span);
            }
        }
    }
    crate::report_gaps(window, &spans)?;
    if decoder.is_some() && damaged {
        return Err(invalid("damaged archive evidence"));
    }
    Ok(())
}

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
