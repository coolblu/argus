//! Archive clock domains. Versions 0–2 used milliseconds. Give both tick
//! tables different column names so old SQL cannot silently invent coverage.
#[cfg(feature = "archive")]
use super::Fragment;
use super::SourceClock;
use rusqlite::Connection;
#[cfg(feature = "archive")]
use rusqlite::{OpenFlags, Transaction, TransactionBehavior};
#[cfg(feature = "archive")]
use std::fs;
use std::io::{self, ErrorKind};
#[cfg(feature = "archive")]
use std::path::Path;

// Arrival order is independent of both media time and file name. Do not
// recycle receipts even when the most recent fragment is removed offline.
#[cfg(feature = "archive")]
const CREATE: &str = "CREATE TABLE archive_info(
    id INTEGER PRIMARY KEY CHECK(id=1), epoch BLOB NOT NULL CHECK(length(epoch)=16),
    edits INTEGER NOT NULL CHECK(edits>=0)
) STRICT;
INSERT INTO archive_info VALUES(1, randomblob(16), 0);
CREATE TABLE fragments(
    commit_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(commit_id>0),
    id INTEGER NOT NULL, init INTEGER NOT NULL, pos INTEGER NOT NULL,
    len INTEGER NOT NULL, crc INTEGER NOT NULL,
    start90 INTEGER NOT NULL CHECK(start90 >= 0),
    end90 INTEGER NOT NULL CHECK(end90 > start90), UNIQUE(id,pos)
) STRICT;";

fn unsupported() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "unsupported archive schema")
}

fn version(db: &Connection) -> io::Result<i64> {
    db.prepare_cached("PRAGMA user_version")
        .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
        .map_err(io::Error::other)
}

pub(super) fn clock(db: &Connection) -> io::Result<SourceClock> {
    match version(db)? {
        3 => Ok(SourceClock::Media),
        4 => Ok(SourceClock::UnixMs),
        0..=2 => Err(io::Error::new(
            ErrorKind::InvalidInput,
            "millisecond archive requires offline migration with migrate DIR",
        )),
        _ => Err(unsupported()),
    }
}

pub(super) fn identity(db: &Connection) -> io::Result<([u8; 16], u64)> {
    db.prepare_cached("SELECT epoch,edits FROM archive_info WHERE id=1")
        .and_then(|mut stmt| stmt.query_row([], |r| Ok((r.get(0)?, r.get(1)?))))
        .map_err(|_| unsupported())
}

// Check the declared columns and key order, independent of SQLite's DDL
// spelling. The original fragment key was (id,pos) WITHOUT ROWID.
fn table(db: &Connection, name: &str, columns: &str, key: &str, ticks: bool) -> io::Result<()> {
    let valid = db
        .query_row(
            "SELECT coalesce(
            group_concat(c.name ORDER BY c.cid)=?2
            AND NOT EXISTS(SELECT 1 FROM pragma_foreign_key_list(?1))
            AND group_concat(c.name ORDER BY c.pk) FILTER (WHERE c.pk>0)=?3
            AND min(c.hidden=0 AND instr(c.name,',')=0 AND
                c.type=CASE c.name WHEN 'epoch' THEN 'BLOB' ELSE 'INTEGER' END), 0)
         FROM pragma_table_list(?1) AS t, pragma_table_xinfo(?1) AS c
         WHERE t.schema='main' AND t.type='table' AND t.strict=?4 AND t.wr=?5",
            rusqlite::params![name, columns, key, ticks, !ticks && name == "fragments"],
            |r| r.get::<_, bool>(0),
        )
        .map_err(io::Error::other)?;
    if !valid {
        return Err(unsupported());
    }
    Ok(())
}

fn objects(db: &Connection, legacy: Option<i64>) -> io::Result<()> {
    let (base, history, total): (u64, u64, u64) = db.query_row(
        "SELECT count(*) FILTER (WHERE (type='table' AND name='fragments')
             OR (type='index' AND tbl_name='fragments' AND name IN ('times','spans'))),
          count(*) FILTER (WHERE (type='table' AND name='history_ranges')
             OR (type='view' AND name='merged_fragments')
             OR (type='trigger' AND tbl_name='fragments'
                 AND name IN ('history_insert','history_delete','history_update','history_no_replace'))),
          count(*) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).map_err(io::Error::other)?;
    // ALTER/DROP can rewrite or remove unrelated views, triggers and indexes.
    // On a current archive require the indexes and projection machinery,
    // but allow additional objects because no tables are being replaced.
    match legacy {
        Some(0) if total == base => Ok(()),
        Some(1 | 2) if total == base + history => Ok(()),
        None if base == 3 && history == 6 => Ok(()),
        _ => Err(unsupported()),
    }
}

pub(super) fn validate(db: &Connection) -> io::Result<([u8; 16], u64)> {
    objects(db, None)?;
    table(db, "archive_info", "id,epoch,edits", "id", true)?;
    table(
        db,
        "fragments",
        "commit_id,id,init,pos,len,crc,start90,end90",
        "commit_id",
        true,
    )?;
    table(db, "history_ranges", "start90,end90", "start90", true)?;
    let unique = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_index_list('fragments') AS i
         WHERE i.origin='u' AND (SELECT group_concat(name ORDER BY seqno)
            FROM pragma_index_info(i.name))='id,pos')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .map_err(io::Error::other)?;
    if !unique {
        return Err(unsupported());
    }
    identity(db)
}

#[cfg(feature = "archive")]
fn finish(tx: Transaction<'_>, clock: SourceClock) -> io::Result<()> {
    let version = match clock {
        SourceClock::Media => 3,
        SourceClock::UnixMs => 4,
    };
    tx.execute_batch(include_str!("history.sql"))
        .and_then(|()| tx.pragma_update(None, "user_version", version))
        .and_then(|()| tx.commit())
        .map_err(io::Error::other)
}

#[cfg(feature = "archive")]
pub(super) fn open(dir: &Path, writer: Option<SourceClock>) -> io::Result<Connection> {
    let path = dir.join("archive/index.sqlite");
    let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let existing = path
        .try_exists()?
        .then(|| Connection::open_with_flags(&path, flags - OpenFlags::SQLITE_OPEN_CREATE))
        .transpose()
        .map_err(io::Error::other)?;
    let wrong_clock =
        || io::Error::new(ErrorKind::InvalidInput, "source clock differs from archive");
    let fresh = match &existing {
        None => true,
        Some(db)
            if version(db)? == 0
                && db
                    .query_row(
                        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)",
                        [],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(io::Error::other)? =>
        {
            true
        }
        Some(db) => {
            let stored = clock(db)?;
            if writer.is_some_and(|c| c != stored) {
                return Err(wrong_clock());
            }
            validate(db)?;
            false
        }
    };
    // Orphaned media carries no clock domain. Don't even create a new
    // index until both the camera directory and the staging area are clear.
    if fresh {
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
                if path == ".capture-watch" && writer == Some(SourceClock::UnixMs) {
                    return Err(wrong_clock());
                }
            }
        }
    }
    let mut db = match existing {
        Some(db) => db,
        None => Connection::open_with_flags(path, flags).map_err(io::Error::other)?,
    };
    // SQLite leaves the page size of populated databases unchanged.
    db.execute_batch("PRAGMA page_size=1024; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")
        .map_err(io::Error::other)?;
    if fresh {
        let tx = db.transaction().map_err(io::Error::other)?;
        tx.execute_batch(CREATE).map_err(io::Error::other)?;
        finish(tx, writer.unwrap_or(SourceClock::Media))?;
    }
    Ok(db)
}

#[cfg(feature = "archive")]
const INSERT: &str = "INSERT INTO fragments(id,init,pos,len,crc,start90,end90)
    VALUES(?,?,?,?,?,?,?)";
#[cfg(feature = "archive")]
const CHECK: &str = "SELECT commit_id FROM fragments WHERE commit_id=last_insert_rowid()
    AND (id,init,pos,len,crc,start90,end90)=(?1,?2,?3,?4,?5,?6,?7)
    AND (SELECT end90 FROM history_ranges WHERE start90<=?6
         ORDER BY start90 DESC LIMIT 1)>=?7";

#[cfg(feature = "archive")]
pub(super) fn prepare(db: &Connection) -> io::Result<()> {
    for sql in [INSERT, CHECK] {
        drop(db.prepare_cached(sql).map_err(io::Error::other)?);
    }
    Ok(())
}

#[cfg(feature = "archive")]
pub(super) fn admit(db: &Connection, f: &Fragment, start: u64, end: u64) -> io::Result<u64> {
    // SQLite's change count excludes trigger side effects. Read the actual
    // row and covering range inside this one fragment's transaction.
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    let id = insert(&tx, f, start, end)?;
    tx.commit().map_err(io::Error::other)?;
    Ok(id)
}

#[cfg(feature = "archive")]
pub(super) fn insert(tx: &Transaction<'_>, f: &Fragment, start: u64, end: u64) -> io::Result<u64> {
    let values = rusqlite::params![f.id, f.init, f.offset, f.len, f.crc, start, end];
    let inserted = tx
        .prepare_cached(INSERT)
        .and_then(|mut stmt| stmt.execute(values))
        .map_err(io::Error::other)?;
    if inserted != 1 {
        return Err(io::Error::other(
            "archive index did not insert the fragment",
        ));
    }
    tx.prepare_cached(CHECK)
        .and_then(|mut stmt| stmt.query_row(values, |r| r.get(0)))
        .map_err(io::Error::other)
}

#[cfg(feature = "archive")]
pub(crate) fn migrate(dir: &Path) -> io::Result<()> {
    let path = dir.join("archive/index.sqlite");
    if !path.try_exists()? {
        return Err(io::Error::new(ErrorKind::NotFound, "missing archive index"));
    }
    let _lock = crate::watch::lock(dir)?;
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)?;
    db.execute_batch("PRAGMA synchronous=FULL")
        .map_err(io::Error::other)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    let old = version(&tx)?;
    let clock = match old {
        0 | 1 => SourceClock::Media,
        2 => SourceClock::UnixMs,
        _ => return Err(unsupported()),
    };
    objects(&tx, Some(old))?;
    table(
        &tx,
        "fragments",
        "id,init,pos,len,crc,start,end",
        "id,pos",
        false,
    )?;
    if old != 0 {
        table(&tx, "history_ranges", "start,end", "start", false)?;
    }
    // Multiplying out-of-domain integers in SQLite silently promotes to REAL.
    let original: usize = tx
        .query_row("SELECT count(*) FROM fragments", [], |row| row.get(0))
        .map_err(io::Error::other)?;
    let invalid: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM fragments WHERE typeof(start)<>'integer'
         OR typeof(end)<>'integer' OR start<0 OR end<=start OR end>?1
         OR id<0 OR init<=0 OR pos<init OR len<=0 OR init+len>?2 OR crc<0 OR crc>?3)",
            rusqlite::params![i64::MAX / 90, super::MAX_BYTES, u32::MAX],
            |r| r.get(0),
        )
        .map_err(io::Error::other)?;
    if invalid {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "invalid legacy archive metadata",
        ));
    }
    if old != 0 {
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS history_insert;
            DROP TRIGGER IF EXISTS history_update;
            DROP TRIGGER IF EXISTS history_delete;
            DROP TRIGGER IF EXISTS history_no_replace;
            DROP VIEW IF EXISTS merged_fragments;
            DROP TABLE history_ranges;",
        )
        .map_err(io::Error::other)?;
    }
    tx.execute_batch("ALTER TABLE fragments RENAME TO legacy_fragments;")
        .and_then(|()| tx.execute_batch(CREATE))
        .map_err(io::Error::other)?;
    let copied = tx
        .execute(
            "INSERT INTO fragments(id,init,pos,len,crc,start90,end90) SELECT id,init,pos,len,crc,start*90,end*90
        FROM legacy_fragments",
            [],
        )
        .map_err(io::Error::other)?;
    let matched: usize = tx
        .query_row(
            "SELECT count(*) FROM legacy_fragments JOIN fragments
        USING(id,pos,init,len,crc) WHERE start90=start*90 AND end90=end*90",
            [],
            |r| r.get(0),
        )
        .map_err(io::Error::other)?;
    if copied != original || copied != matched {
        return Err(io::Error::other("archive migration lost a fragment"));
    }
    tx.execute_batch("DROP TABLE legacy_fragments")
        .map_err(io::Error::other)?;
    finish(tx, clock)
}

#[cfg(feature = "archive")]
#[cfg(test)]
#[test]
fn live_and_repair_orders_match_playable_ticks() -> Result<(), Box<dyn std::error::Error>> {
    use argus_timeline::recording_gaps;

    // Include late bridges, overlaps, nested clips and repeated deliveries.
    // Every prefix is also a possible stop before the next commit.
    let spans = [1..3, 5..7, 3..5, 2..6, 2..3, 0..2];
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(CREATE)?;
    finish(db.transaction()?, SourceClock::UnixMs)?;
    for mut sequence in 0..spans.len().pow(4) {
        let tx = db.transaction()?;
        let mut clips = Vec::new();
        for id in 1..=4 {
            let span = spans[sequence % spans.len()].clone();
            sequence /= spans.len();
            let fragment = Fragment::new(id, b"init", 4, b"body")?;
            insert(&tx, &fragment, span.start, span.end)?;
            clips.push(span);

            let history = tx
                .prepare_cached("SELECT start90,end90 FROM history_ranges ORDER BY start90")?
                .query_map([], |row| Ok(row.get::<_, u64>(0)?..row.get::<_, u64>(1)?))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let gaps = recording_gaps(0..8, &clips);
            for ranges in [&history, &gaps] {
                assert!(ranges.iter().all(|r| !r.is_empty() && r.end <= 8));
                assert!(ranges.windows(2).all(|w| w[0].end < w[1].start));
            }
            for tick in 0..8 {
                let played = clips.iter().any(|clip| clip.contains(&tick));
                assert_eq!(
                    history.iter().any(|r| r.contains(&tick)),
                    played,
                    "{clips:?}"
                );
                assert_eq!(gaps.iter().any(|r| r.contains(&tick)), !played, "{clips:?}");
            }
        }
        tx.rollback()?;
    }
    Ok(())
}
