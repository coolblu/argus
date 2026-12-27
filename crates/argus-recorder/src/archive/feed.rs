//! A pull session belongs to one camera and one analysis pipeline. Only
//! completed batches advance its receipts. Neither database holds a read
//! transaction while a model is running or a pipe is blocked.
use super::{Decoder, Fragment, Request, Verdict, analysis, index, invalid, reader};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use rustix::process::geteuid;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;

const ARCHIVE: &str = "SELECT id,init,pos,len,crc,commit_id,start90,end90
     FROM fragments WHERE commit_id>? ORDER BY commit_id";
const RECEIPTS: &str = "SELECT id,init,pos,len,crc,commit_id,start90,end90
     FROM completed WHERE commit_id>? ORDER BY commit_id";

#[derive(PartialEq, Eq)]
struct Commit {
    fragment: Fragment,
    seq: u64,
    ticks: Range<u64>,
}

impl Commit {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            fragment: Fragment::from_row(row)?,
            seq: row.get(5)?,
            ticks: row.get(6)?..row.get(7)?,
        })
    }

    fn after(db: &Connection, sql: &str, cursor: u64) -> io::Result<Option<Self>> {
        db.prepare_cached(sql)
            .and_then(|mut stmt| stmt.query_row([cursor], Self::from_row).optional())
            .map_err(io::Error::other)
    }

    fn confirmed(&self, receipt: Option<Self>) -> io::Result<bool> {
        match receipt {
            Some(r) if r.seq == self.seq && r != *self => {
                Err(invalid("archive identity changed after analysis"))
            }
            Some(r) => Ok(r.seq == self.seq),
            None => Ok(false),
        }
    }

    fn identity(&self) -> [u64; 6] {
        let f = &self.fragment;
        [
            f.id,
            f.offset,
            f.crc.into(),
            self.ticks.start,
            self.ticks.end,
            self.seq,
        ]
    }

    fn replay(&self, dir: &Path, decoder: &mut Decoder) -> io::Result<File> {
        decoder.stage(dir, &self.fragment, None)?;
        match decoder.check(Request::Select)? {
            Verdict::Verified(evidence, Some(file)) if evidence.span == self.ticks => Ok(file),
            _ => Err(invalid("no verified selection for archive commit")),
        }
    }
}

struct Ledger {
    _lock: File,
    db: Connection,
    cursor: u64,
    incomplete: bool,
    version: i64,
}

fn data_version(db: &Connection) -> io::Result<i64> {
    db.prepare_cached("PRAGMA data_version")
        .and_then(|mut stmt| stmt.query_row([], |r| r.get(0)))
        .map_err(io::Error::other)
}

impl Ledger {
    fn open(dir: &Path, epoch: &[u8; 16], edits: u64) -> io::Result<Self> {
        let meta = fs::symlink_metadata(dir)?;
        if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(invalid("expected a private analysis state directory"));
        }
        let lock = File::open(dir)?;
        lock.try_lock().map_err(io::Error::other)?;
        let mut db = Connection::open_with_flags(
            dir.join("receipts.sqlite"),
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(io::Error::other)?;
        db.execute_batch("PRAGMA synchronous=FULL;")
            .map_err(io::Error::other)?;
        if db
            .query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(io::Error::other)?
        {
            db.execute_batch("PRAGMA page_size=1024; PRAGMA journal_mode=WAL;")
                .map_err(io::Error::other)?;
            let tx = db.transaction().map_err(io::Error::other)?;
            tx.execute_batch(include_str!("receipts.sql"))
                .and_then(|()| {
                    tx.execute(
                        "INSERT INTO progress VALUES(1,?,?,0)",
                        params![epoch, edits],
                    )
                })
                .and_then(|_| tx.commit())
                .map_err(io::Error::other)?;
        }
        let version = data_version(&db)?;
        // Normal recording only appends. An offline archive edit invalidates
        // the shortcut, so check previous identities again without decoding.
        let (mut cursor, previous): (u64, u64) = db
            .query_row(
                "SELECT through,edits FROM progress WHERE id=1 AND epoch=?",
                [epoch],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(io::Error::other)?
            .ok_or_else(|| invalid("wrong archive epoch for analysis state"))?;
        if previous != edits {
            db.execute("UPDATE progress SET through=0,edits=?", [edits])
                .map_err(io::Error::other)?;
            cursor = 0;
        }
        Ok(Self {
            _lock: lock,
            db,
            cursor,
            incomplete: false,
            version,
        })
    }

    fn completed(&self, record: &Commit) -> io::Result<bool> {
        record.confirmed(Commit::after(&self.db, RECEIPTS, record.seq - 1)?)
    }

    // Finish the archive read before touching the analysis disk. A stalled
    // receipt lookup must not hold the recorder's WAL open.
    fn scan(&mut self, db: &Connection) -> io::Result<Option<Commit>> {
        let mut archive = db.prepare_cached(ARCHIVE).map_err(io::Error::other)?;
        let mut done = self.db.prepare_cached(RECEIPTS).map_err(io::Error::other)?;
        let mut page = VecDeque::new();
        // Usually the very next commit needs work. Batch longer catch-ups.
        let mut limit = 1;
        loop {
            if page.is_empty() {
                let commits = archive
                    .query_map([self.cursor], Commit::from_row)
                    .map_err(io::Error::other)?;
                for row in commits.take(limit) {
                    page.push_back(row.map_err(io::Error::other)?);
                }
                limit = 256;
            }
            let Some(first) = page.front() else {
                return Ok(None);
            };
            let mut receipts = done
                .query_map([first.seq - 1], Commit::from_row)
                .map_err(io::Error::other)?;
            while let Some(commit) = page.pop_front() {
                let receipt = receipts.next().transpose().map_err(io::Error::other)?;
                if receipt.as_ref().is_some_and(|r| r.seq < commit.seq) {
                    // Seek past receipts for retired footage on the next pass.
                    page.push_front(commit);
                    break;
                }
                if !commit.confirmed(receipt)? {
                    return Ok(Some(commit));
                }
                self.cursor = commit.seq;
            }
        }
    }

    // Verify the ledger did not change while the consumer was reading
    // pictures, running its model or reconciling a completed prefix.
    fn edit(&mut self) -> io::Result<Transaction<'_>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        if data_version(&tx)? != self.version {
            return Err(invalid("analysis state edited while in use"));
        }
        Ok(tx)
    }

    // Live work can finish ahead of a hole. Only advance across matching
    // receipts, never from the maximum timestamp or most recent notice.
    fn pending(&mut self, db: &Connection) -> io::Result<Option<Commit>> {
        if self.version != data_version(&self.db)? {
            return Err(invalid("analysis state edited while in use"));
        }
        let before = self.cursor;
        let pending = self.scan(db)?;
        if before != self.cursor && !self.incomplete {
            let cursor = self.cursor;
            let tx = self.edit()?;
            tx.execute("UPDATE progress SET through=?", [cursor])
                .map_err(io::Error::other)?;
            tx.commit().map_err(io::Error::other)?;
        }
        Ok(pending)
    }

    fn save(
        &mut self,
        record: &Commit,
        times: &[u64],
        source: &str,
        oldest: bool,
    ) -> io::Result<()> {
        let [id, pos, crc, start, end, seq] = record.identity();
        let advance = oldest && !self.incomplete;
        let tx = self.edit()?;
        let values = params![
            seq,
            id,
            record.fragment.init,
            pos,
            record.fragment.len,
            crc,
            start,
            end,
            times[0],
            times.get(1),
            source
        ];
        let inserted = tx
            .prepare_cached("INSERT INTO completed VALUES(?,?,?,?,?,?,?,?,?,?,?)")
            .and_then(|mut stmt| stmt.execute(values))
            .map_err(io::Error::other)?;
        if advance {
            tx.execute("UPDATE progress SET through=?", [seq])
                .map_err(io::Error::other)?;
        }
        let saved = tx
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM completed WHERE commit_id=? AND
                 (id,init,pos,len,crc,start90,end90,first90,second90,source)
                 IS (?,?,?,?,?,?,?,?,?,?))",
            )
            .and_then(|mut stmt| stmt.query_row(values, |r| r.get::<_, bool>(0)))
            .map_err(io::Error::other)?;
        if inserted != 1 || !saved {
            return Err(invalid("missing analysis receipt"));
        }
        tx.commit().map_err(io::Error::other)?;
        if oldest {
            self.cursor = seq;
        }
        Ok(())
    }
}

fn command(input: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut line = String::new();
    if input.take(128).read_line(&mut line)? == 0 {
        return Ok(None);
    }
    if !line.ends_with('\n') {
        return Err(invalid("oversized or unterminated analysis request"));
    }
    line.pop();
    Ok(Some(line))
}

fn deliver(
    mut file: File,
    record: &Commit,
    source: &str,
    epoch: &str,
    out: &mut impl Write,
) -> io::Result<Vec<u64>> {
    // Both producers pass the sealed-file and exact geometry checks in receive.
    let mut header = [[0; 4]; 3];
    file.read_exact_at(header.as_flattened_mut(), 0)?;
    let [count, w, h] = header.map(u32::from_le_bytes);
    let bytes = u64::from(w) * u64::from(h) * 3 / 2;
    let mut times = Vec::with_capacity(count as usize);
    for i in 0..count {
        let mut value = [0; 8];
        file.read_exact_at(&mut value, 12 + u64::from(i) * (8 + bytes))?;
        let pts = u64::from_le_bytes(value);
        if !record.ticks.contains(&pts) || times.last().is_some_and(|&t| t >= pts) {
            return Err(invalid("invalid selected PTS"));
        }
        times.push(pts);
    }
    let [id, pos, crc, start, end, seq] = record.identity();
    writeln!(
        out,
        "samples {source} {epoch} {seq} {id} {pos} {crc} {start} {end} {count} {w} {h}"
    )?;
    file.seek(SeekFrom::Start(12))?;
    if io::copy(&mut file, out)? != u64::from(count) * (8 + bytes) {
        return Err(invalid("short analysis batch"));
    }
    out.flush()?;
    Ok(times)
}

fn offered(
    subscriber: &mut analysis::Subscriber,
    epoch: &[u8; 16],
    db: &Connection,
    ledger: &Ledger,
) -> io::Result<Option<(Commit, File)>> {
    for _ in 0..analysis::CREDITS {
        let Some((identity, file)) = subscriber.take(epoch)? else {
            break;
        };
        let seq = identity[5];
        let record = Commit::after(db, ARCHIVE, seq.saturating_sub(1))?
            .filter(|c| c.identity() == identity)
            .ok_or_else(|| invalid("uncommitted analysis offer"))?;
        if !ledger.completed(&record)? {
            return Ok(Some((record, file)));
        }
    }
    Ok(None)
}

pub(crate) fn feed(dir: &Path, state: &Path, runtime: Option<&Path>) -> io::Result<()> {
    let (db, clock, epoch, edits) = reader(dir)?;
    let tag = format!("{:032x}", u128::from_be_bytes(epoch));
    // The recorder holds a directory lock on .capture-watch. A misconfigured
    // feed must never acquire that lock, including on another camera.
    let path = state.canonicalize()?;
    if path.starts_with(dir.canonicalize()?) || path.ends_with(".capture-watch") {
        return Err(invalid(
            "analysis state must be outside the recording directory",
        ));
    }
    let mut ledger = Ledger::open(state, &epoch, edits)?;
    let current = || {
        if index::clock(&db)? != clock || index::identity(&db)? != (epoch, edits) {
            return Err(invalid("archive edited during analysis"));
        }
        Ok(())
    };
    if ledger.cursor != 0 {
        let anchor = Commit::after(&db, ARCHIVE, ledger.cursor - 1)?
            .ok_or_else(|| invalid("missing archive checkpoint"))?;
        if anchor.seq != ledger.cursor || !ledger.completed(&anchor)? {
            return Err(invalid("mismatched archive checkpoint"));
        }
    }
    let mut subscription = match runtime {
        Some(path) => analysis::Subscriber::new(path)?,
        None => None,
    };
    let mut decoder = Decoder::new(None)?;
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut prefer_before = 0;
    while let Some(request) = command(&mut input)? {
        if request != "next" {
            return Err(invalid("expected next"));
        }
        current()?;
        let pending = ledger.pending(&db)?;
        let first = pending.as_ref().map(|c| c.seq);
        // A later live arrival proves the socket has already passed the
        // missed batch. Give that hole the next turn even under steady load.
        let live = if first.is_some_and(|id| id < prefer_before) {
            None
        } else if let Some(subscriber) = &mut subscription {
            let ready = offered(subscriber, &epoch, &db, &ledger)?;
            // The newest row can become visible just before the socket send.
            // Give only that offer up to 1 ms, outside both transactions.
            if ready.is_none()
                && let Some(id) = first
                && Commit::after(&db, ARCHIVE, id)?.is_none()
                && subscriber.publication_ready()
            {
                offered(subscriber, &epoch, &db, &ledger)?
            } else {
                ready
            }
        } else {
            None
        };
        prefer_before = 0;
        let (record, file, source) = if let Some((commit, file)) = live {
            prefer_before = commit.seq;
            (commit, file, "live")
        } else if let Some(commit) = pending {
            match commit.replay(dir, &mut decoder) {
                Ok(file) => (commit, file, "replay"),
                Err(e) => {
                    ledger.cursor = commit.seq;
                    ledger.incomplete = true;
                    eprintln!("event=analysis_unavailable commit={} error={e}", commit.seq);
                    writeln!(
                        out,
                        "unavailable {} {} {}",
                        commit.seq, commit.ticks.start, commit.ticks.end
                    )?;
                    continue;
                }
            }
        } else {
            writeln!(
                out,
                "{}",
                if ledger.incomplete {
                    "incomplete"
                } else {
                    "idle"
                }
            )?;
            continue;
        };
        let times = deliver(file, &record, source, &tag, &mut out)?;
        let mut expected = format!("ack {tag} {}", record.seq);
        for time in &times {
            expected.push(' ');
            expected.push_str(&time.to_string());
        }
        if command(&mut input)?.as_deref() != Some(&expected) {
            return Err(invalid(
                "expected acknowledgement for the complete selection",
            ));
        }
        current()?;
        ledger.save(&record, &times, source, first == Some(record.seq))?;
        writeln!(out, "saved")?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn stalled_receipt_read_releases_the_recording_wal() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::DirBuilderExt;

    let root = std::env::temp_dir().join(format!("argus-wal-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    fs::create_dir(root.join("archive"))?;
    fs::create_dir(root.join(".capture-watch"))?;
    let writer = index::open(&root, None)?;
    writer.busy_timeout(std::time::Duration::ZERO)?;
    let first = Fragment::new(1, b"init", 4, b"body")?;
    index::admit(&writer, &first, 0, 90)?;
    let (db, _, epoch, edits) = reader(&root)?;
    let mut ledger = Ledger::open(&root, &epoch, edits)?;

    // Make SQLite pause only when stepping the receipt query. Use a
    // separate locked table so both real databases remain in WAL mode.
    let path = root.join("gate");
    let gate = Connection::open(&path)?;
    gate.execute_batch("CREATE TABLE hold(ok); INSERT INTO hold VALUES(1)")?;
    ledger.db.execute(
        "ATTACH ? AS gate",
        [path.to_str().ok_or("invalid temp path")?],
    )?;
    ledger.db.execute_batch(
        "CREATE TEMP VIEW completed AS
         SELECT c.* FROM main.completed c CROSS JOIN gate.hold WHERE ok=1",
    )?;
    assert!(Commit::after(&ledger.db, RECEIPTS, 0)?.is_none());
    let second = Fragment::new(2, b"init", 4, b"next")?;
    let (seen, probe) = std::sync::mpsc::channel();
    gate.execute_batch("BEGIN EXCLUSIVE")?;
    ledger.db.busy_handler(Some(move |n| {
        let checkpoint = || -> io::Result<i64> {
            index::admit(&writer, &second, 90, 180)?;
            writer
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
                .map_err(io::Error::other)
        };
        n == 0 && seen.send(checkpoint()).is_ok() && gate.execute_batch("ROLLBACK").is_ok()
    }))?;
    assert_eq!(ledger.scan(&db)?.map(|c| c.seq), Some(1));
    let busy = probe.try_recv()??;
    drop((db, ledger));
    fs::remove_dir_all(root)?;
    assert_eq!(busy, 0, "waiting on receipts pinned the recording WAL");
    Ok(())
}
