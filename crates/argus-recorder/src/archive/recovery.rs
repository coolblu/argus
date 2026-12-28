//! A separate reader for finalized history. The real-time path never waits
//! for a listing, a download, or a history decoder.
use super::{
    Connection, Decoder, Fragment, MAX_BYTES, Monitor, Part, Pending, SourceClock, decoder, index,
    invalid, page, pair, snapshot,
};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, Write};
use std::ops::Range;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct History<'a> {
    dir: &'a Path,
    db: Connection,
    guard: &'a Monitor,
    since: u64,
}

pub(super) fn follow(dir: &Path, source: &Path, guard: &Monitor, since: u64, done: &Receiver<()>) {
    let history = match History::open(dir, guard, since) {
        Ok(history) => history,
        Err(e) => {
            eprintln!("event=recovery_disabled kind={:?}", e.kind());
            return;
        }
    };
    let socket = source.with_file_name("history.sock");
    let mut delay = 1;
    loop {
        match history.scan(&socket, done) {
            Ok(()) => delay = 30,
            Err(e) => {
                eprintln!(
                    "event=recovery_unavailable kind={:?} retry_seconds={delay}",
                    e.kind()
                );
            }
        }
        if !matches!(
            done.recv_timeout(Duration::from_secs(delay)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            return;
        }
        delay = (delay * 2).min(30);
    }
}

// A slow provider may need time to obtain a recording. Keep service
// shutdown responsive even if it dribbles out one byte per second.
struct Transfer<'a> {
    peer: UnixStream,
    done: &'a Receiver<()>,
    started: Instant,
}

impl Read for Transfer<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if !matches!(self.done.try_recv(), Err(TryRecvError::Empty))
                || self.started.elapsed() > Duration::from_secs(60)
            {
                return Err(ErrorKind::TimedOut.into());
            }
            match self.peer.read(buf) {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                result => return result,
            }
        }
    }
}

impl<'a> History<'a> {
    fn open(dir: &'a Path, guard: &'a Monitor, since: u64) -> io::Result<Self> {
        let db = index::open(dir, Some(SourceClock::UnixMs))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS recovery_start (
            id INTEGER PRIMARY KEY CHECK(id=1), since_ms INTEGER NOT NULL
        ) STRICT;",
        )
        .map_err(io::Error::other)?;
        db.execute(
            "INSERT OR IGNORE INTO recovery_start VALUES (1, ?)",
            [since],
        )
        .map_err(io::Error::other)?;
        let stored: u64 = db
            .query_row(
                "SELECT since_ms FROM recovery_start WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(io::Error::other)?;
        if stored != since {
            return Err(invalid("recovery boundary changed"));
        }
        Ok(Self {
            dir,
            db,
            guard,
            since: since * 90,
        })
    }

    fn scan(&self, socket: &Path, done: &Receiver<()>) -> io::Result<()> {
        let camera = self
            .dir
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("missing camera"))?;
        let mut peer = crate::watch::connect(socket)?;
        peer.set_read_timeout(Some(Duration::from_millis(500)))?;
        peer.set_write_timeout(Some(Duration::from_secs(1)))?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let through = u64::try_from(now.as_millis()).map_err(io::Error::other)? * 90;
        writeln!(peer, "list {camera} {} {through}", self.since)?;
        let mut input = BufReader::new(Transfer {
            peer,
            done,
            started: Instant::now(),
        });
        let mut decoder = None;
        loop {
            input.get_mut().started = Instant::now();
            let mut line = String::new();
            if input.by_ref().take(256).read_line(&mut line)? == 0 || !line.ends_with('\n') {
                return Err(invalid("incomplete history listing"));
            }
            if line == "end\n" {
                return Ok(());
            }
            let mut fields = line.split_ascii_whitespace();
            if fields.next() != Some("clip") {
                return Err(invalid("unknown history message"));
            }
            let matches = fields.next() == Some(camera);
            let mut number = || {
                fields
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or_else(|| invalid("invalid recording field"))
            };
            let span = number()?..number()?;
            let size = number()?;
            let reply = if !matches
                || fields.next().is_some()
                || span.is_empty()
                || span.start < self.since
                || span.end > through
                || !(1..=MAX_BYTES).contains(&size)
            {
                "skip"
            } else if self.covered(&span)? {
                "covered"
            } else {
                // Keep a whole live fragment's worth of space in reserve.
                self.guard.repair_room(MAX_BYTES * 2)?;
                writeln!(input.get_mut().peer, "get")?;
                let mut file = decoder::scratch()?;
                if io::copy(&mut input.by_ref().take(size), &mut file)? != size {
                    return Err(invalid("interrupted recovery transfer"));
                }
                file.rewind()?;
                if self.covered(&span)? {
                    "covered"
                } else {
                    match self.publish(file, &span, &mut decoder) {
                        Ok(()) => "stored",
                        Err(e) => {
                            eprintln!("event=recovery_deferred kind={:?}", e.kind());
                            "retry"
                        }
                    }
                }
            };
            writeln!(input.get_mut().peer, "{reply}")?;
        }
    }

    fn covered(&self, span: &Range<u64>) -> io::Result<bool> {
        let known: bool = self
            .db
            .query_row(
                "SELECT coalesce((SELECT end90 FROM history_ranges
            WHERE start90<=?1 ORDER BY start90 DESC LIMIT 1)>=?2,0)",
                [span.start, span.end],
                |r| r.get(0),
            )
            .map_err(io::Error::other)?;
        if !known {
            return Ok(false);
        }
        // A previous acknowledgment may have been lost. Check the stored
        // bytes before suppressing a retry, without holding a read transaction.
        let (until, longest, through) = snapshot(&self.db, span.end)?;
        let mut after = [span.start.saturating_sub(longest), 0, 0, 0];
        let mut cursor = span.start;
        while after < until {
            let rows = page(&self.db, span.start, after, until, through)?;
            if rows.is_empty() {
                break;
            }
            for (f, times) in rows {
                after = [times.start, times.end, f.id, f.offset];
                if times.start > cursor {
                    return Ok(false);
                }
                if times.end > cursor && f.copy_checked(self.dir, io::sink(), None).is_ok() {
                    cursor = times.end;
                    if cursor >= span.end {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn publish(
        &self,
        input: File,
        span: &Range<u64>,
        decoder: &mut Option<Decoder>,
    ) -> io::Result<()> {
        let stage = self.dir.join(".capture-watch");
        let temp = stage.join("recovery.part");
        // Only the current camera lock holder owns this unverified staging name.
        match fs::remove_file(&temp) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let result = self.commit(input, span, &temp, file, decoder);
        if result.is_err() {
            match fs::remove_file(&temp) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        result
    }

    fn commit(
        &self,
        input: File,
        span: &Range<u64>,
        temp: &Path,
        mut file: File,
        idle: &mut Option<Decoder>,
    ) -> io::Result<()> {
        self.guard.repair_room(MAX_BYTES * 2)?;
        let status = crate::worker_command()?
            .args(["mux-worker90k", "recover", &span.start.to_string()])
            .stdin(input)
            .stdout(file.try_clone()?)
            .stderr(Stdio::null())
            .status()?;
        if !status.success() || file.metadata()?.len() > MAX_BYTES {
            return Err(invalid("incomplete or oversized recovery movie"));
        }
        file.sync_data()?;
        file.rewind()?;
        // Live files use Unix microseconds. Use a disjoint range for concurrent repairs.
        let id = (1 << 62)
            | u64::try_from(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_micros(),
            )
            .map_err(io::Error::other)?;
        let mut scratch = Vec::new();
        let Some(Part::Init(init)) = pair(&mut file, &mut scratch)? else {
            return Err(invalid("missing recovery header"));
        };
        // Reuse the process within this listing, never the codec context.
        // An interrupted staging write must retire its scratch file.
        let mut decoder = match idle.take() {
            Some(decoder) => decoder,
            None => Decoder::new(None)?,
        };
        let mut offset = init.len() as u64;
        let mut start = span.start;
        let mut verified = Vec::new();
        while let Some(part) = pair(&mut file, &mut scratch)? {
            let Part::Media(body) = part else {
                return Err(invalid("unexpected recovery header"));
            };
            let f = Fragment::new(id, &init, offset, body)?;
            offset += f.len;
            let times = decoder.verify_clip_part(&init, body)?;
            if times.start != start || times.end > span.end {
                return Err(invalid("unexpected recovery timing"));
            }
            start = times.end;
            verified.push((f, times));
        }
        if start != span.end {
            return Err(invalid("incomplete recording"));
        }
        // From this point crash recovery can replay the entire validated
        // file. The writer transaction contains no download, decode or file I/O.
        let stage = self.dir.join(".capture-watch");
        let pending = stage.join(format!("{id}.pending"));
        renameat_with(CWD, temp, CWD, &pending, RenameFlags::NOREPLACE)?;
        File::open(stage)?.sync_all()?;
        let pending = Pending::new(id, pending, &file)?;
        pending.retain(self.dir)?;
        let tx = self.db.unchecked_transaction().map_err(io::Error::other)?;
        for (f, times) in verified {
            index::insert(&tx, &f, times.start, times.end)?;
        }
        tx.commit().map_err(io::Error::other)?;
        pending.seal(self.dir, None)?;
        *idle = Some(decoder);
        Ok(())
    }
}
