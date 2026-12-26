//! Per-camera verified intervals. Closed but unverified files stay in staging.

use crate::media;
use rusqlite::{Connection, OpenFlags, params};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::ops::Range;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

fn identity(path: &Path) -> io::Result<String> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "expected regular file",
        ));
    }
    Ok(format!(
        "{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec()
    ))
}

pub(super) fn open(dir: &Path) -> io::Result<Connection> {
    let db = Connection::open(dir.join("coverage.sqlite")).map_err(io::Error::other)?;
    db.execute_batch(
        "PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS clips(
            start_ms INTEGER NOT NULL CHECK(start_ms >= 0),
            end_ms INTEGER NOT NULL CHECK(end_ms > start_ms),
            identity TEXT NOT NULL,
            PRIMARY KEY(start_ms, end_ms)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS lengths ON clips(end_ms - start_ms);",
    )
    .map_err(io::Error::other)?;
    Ok(db)
}

pub(super) fn publish(db: &Connection, dir: &Path, ready: &Path) -> io::Result<()> {
    let id = identity(ready)?;
    let clip = media::decode(ready)?;
    if identity(ready)? != id {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "changed during decode",
        ));
    }
    let name = media::filename(&clip);
    // Respect previous flat recordings, including links awaiting recovery.
    let (folder, relative) = if dir.join(&name).try_exists()? {
        (dir.to_owned(), name)
    } else {
        let hour = media::hour(&clip);
        let folder = dir.join(&hour);
        if !folder.try_exists()? {
            fs::create_dir(&folder)?;
            File::open(dir)?.sync_all()?;
        }
        if !folder.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("expected a real recording directory"));
        }
        (folder, format!("{hour}/{name}"))
    };
    let dest = dir.join(&relative);
    File::open(ready)?.sync_all()?;
    match fs::hard_link(ready, &dest) {
        Ok(()) => {}
        // Restart after the link but before the SQLite commit or staging cleanup.
        Err(e) if e.kind() == ErrorKind::AlreadyExists && identity(&dest)? == id => {}
        Err(e) => return Err(e),
    }
    File::open(folder)?.sync_all()?;
    let ms = |d: Duration| i64::try_from(d.as_millis()).map_err(io::Error::other);
    db.execute(
        "INSERT OR REPLACE INTO clips VALUES (?1, ?2, ?3)",
        params![ms(clip.start)?, ms(clip.end)?, id],
    )
    .map_err(io::Error::other)?;
    fs::remove_file(ready)?;
    crate::watch::notify(format_args!("{relative}"));
    Ok(())
}

pub(super) fn intervals(dir: &Path, window: &Range<Duration>) -> io::Result<Vec<Range<Duration>>> {
    let db = Connection::open_with_flags(
        dir.join("coverage.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(io::Error::other)?;
    // The longest indexed clip bounds the look-back even for overlapping clips.
    let mut stmt = db
        .prepare(
            "SELECT start_ms, end_ms, identity FROM clips
        WHERE start_ms > ?1 - (SELECT max(end_ms - start_ms) FROM clips)
          AND start_ms < ?2 AND end_ms > ?1 ORDER BY start_ms",
        )
        .map_err(io::Error::other)?;
    let ms = |d: Duration| u64::try_from(d.as_millis()).map_err(io::Error::other);
    let rows = stmt
        .query_map([ms(window.start)?, ms(window.end)?], |row| {
            Ok((
                Duration::from_millis(row.get(0)?)..Duration::from_millis(row.get(1)?),
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(io::Error::other)?;
    let mut clips = Vec::new();
    for row in rows {
        let (clip, expected) = row.map_err(io::Error::other)?;
        let name = media::filename(&clip);
        let hour = media::hour(&clip);
        let path = format!("{hour}/{name}");
        let relative = if dir.join(&hour).symlink_metadata().is_ok_and(|m| m.is_dir())
            && identity(&dir.join(&path)).is_ok_and(|id| id == expected)
        {
            path
        } else if identity(&dir.join(&name)).is_ok_and(|id| id == expected) {
            name
        } else {
            eprintln!("excluded missing or changed clip {name}");
            continue;
        };
        writeln!(io::stdout().lock(), "clip {relative}")?;
        clips.push(clip);
    }
    Ok(clips)
}
