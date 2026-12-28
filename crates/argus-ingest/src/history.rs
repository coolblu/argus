use crate::{homebase3, invalid, json};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::io;
use std::path::Path;

/// One camera on one panel or station. Never match a camera by display name.
#[derive(Clone, Copy)]
pub enum Camera<'a> {
    /// Numeric camera ID scoped to the supplied panel.
    Vivint {
        /// Stable panel identifier.
        panel: &'a str,
        /// Camera device number.
        device: u64,
    },
    /// A device attached to a confirmed T8030, with the assigned station channel.
    HomeBase3 {
        /// Stable station identifier.
        station: &'a str,
        /// Bound camera identifier.
        device: &'a str,
        /// Video channel on this station.
        channel: u8,
    },
}

/// Result of a successful history merge. Inspect rejected rows even on a retry.
#[derive(Default, Debug, PartialEq, Eq)]
#[must_use]
pub struct Merge {
    /// Number of new or extended recording references.
    pub queued: usize,
    /// Malformed rows and unusable references for this camera.
    pub rejected: usize,
}

/// Private, per-camera download state. No account secrets, media URLs or thumbnails.
pub struct Inbox<'a> {
    db: Connection,
    camera: Camera<'a>,
}

/// One outstanding history reference. Dropping it leaves the work pending.
pub struct Pending<'a> {
    db: &'a Connection,
    reference: String,
    frames: u32,
}

impl Pending<'_> {
    /// Vivint history ID or station recording path. Keep local to the session.
    #[must_use]
    pub fn reference(&self) -> &str {
        &self.reference
    }

    /// Expected picture count where reported by the station.
    #[must_use]
    pub fn frames(&self) -> Option<u32> {
        (self.frames > 0).then_some(self.frames)
    }

    /// Delay a clip that has not finished, allowing later clips to proceed.
    ///
    /// # Errors
    /// Returns an error on a storage fault or a superseded listing.
    pub fn defer(self, retry_at_ms: u64) -> io::Result<()> {
        self.update(Some(retry_at_ms))
    }

    /// Call only after an independent playback check and durable publication.
    /// A successful network read or picture count alone is insufficient.
    ///
    /// # Errors
    /// Returns an error on a storage fault or a superseded listing.
    pub fn confirm_verified(self) -> io::Result<()> {
        self.update(None)
    }

    fn update(self, retry: Option<u64>) -> io::Result<()> {
        let rows = self
            .db
            .execute(
                "UPDATE clips SET due=? WHERE reference=? AND frames=? AND due IS NOT NULL",
                params![retry, self.reference, self.frames],
            )
            .map_err(io::Error::other)?;
        if rows != 1 {
            return Err(invalid("stale recording receipt"));
        }
        Ok(())
    }
}

impl<'a> Inbox<'a> {
    /// Open a dedicated database in a private directory. Use one consumer per camera.
    ///
    /// # Errors
    /// Fails on an inaccessible database or a mismatched camera binding.
    pub fn open(path: &Path, camera: Camera<'a>) -> io::Result<Self> {
        let (owner, device, channel) = match camera {
            Camera::Vivint { panel, device } => (panel, device.to_string(), -1),
            Camera::HomeBase3 {
                station,
                device,
                channel,
            } if channel <= 99 => (station, device.to_owned(), i32::from(channel)),
            Camera::HomeBase3 { .. } => return Err(invalid("invalid station channel")),
        };
        if owner.is_empty() || device.is_empty() {
            return Err(invalid("missing camera binding"));
        }
        let db = Connection::open(path).map_err(io::Error::other)?;
        db.execute_batch(
            "PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS binding (id INTEGER PRIMARY KEY, owner TEXT, device TEXT, channel INTEGER);
             CREATE TABLE IF NOT EXISTS clips (
                reference TEXT PRIMARY KEY NOT NULL, frames INTEGER NOT NULL, due INTEGER
             );
             CREATE INDEX IF NOT EXISTS ready ON clips(due) WHERE due IS NOT NULL;"
        ).map_err(io::Error::other)?;
        db.execute(
            "INSERT INTO binding VALUES (1,?,?,?) ON CONFLICT(id) DO NOTHING",
            params![owner, device, channel],
        )
        .map_err(io::Error::other)?;
        let matches: bool = db
            .query_row(
                "SELECT owner=? AND device=? AND channel=? FROM binding WHERE id=1",
                params![owner, device, channel],
                |row| row.get(0),
            )
            .map_err(io::Error::other)?;
        if !matches {
            return Err(invalid("recording inbox belongs to a different camera"));
        }
        Ok(Self { db, camera })
    }

    /// Merge a Vivint history response or a `HomeBase` 3 table reply. Re-read
    /// overlapping pages after outages. Never infer completeness from the newest ID.
    /// Invalid individual references are counted without blocking valid neighbors.
    ///
    /// # Errors
    /// Invalid pages and storage errors roll back the entire merge.
    pub fn reconcile(&mut self, bytes: &[u8]) -> io::Result<Merge> {
        let page = json(bytes)?;
        let tx = self.db.transaction().map_err(io::Error::other)?;
        let mut insert = tx
            .prepare(
                "INSERT INTO clips VALUES (?,?,0) ON CONFLICT(reference) DO UPDATE
             SET frames=excluded.frames, due=0 WHERE excluded.frames>clips.frames",
            )
            .map_err(io::Error::other)?;
        let mut changes = Merge::default();
        match self.camera {
            Camera::Vivint { device, .. } => {
                for event in array(&page["his"])? {
                    if !event.is_object() {
                        changes.rejected += 1;
                        continue;
                    }
                    let id = &event["did"];
                    let id = if id.is_null() || id == "" {
                        &event["pnlctx"]["did"]
                    } else {
                        id
                    };
                    if id.as_u64().or_else(|| id.as_str()?.parse().ok()) != Some(device) {
                        continue;
                    }
                    let Some(key) = event["_id"].as_str().filter(|s| {
                        !s.is_empty()
                            && s.len() <= 128
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    }) else {
                        changes.rejected += 1;
                        continue;
                    };
                    changes.queued += insert.execute(params![key, 0]).map_err(io::Error::other)?;
                }
            }
            Camera::HomeBase3 {
                device, channel, ..
            } => {
                for table in array(&page)? {
                    if table["table_name"] != "history_record_info" {
                        continue;
                    }
                    for row in array(&table["payload"])? {
                        if !row.is_object() {
                            changes.rejected += 1;
                            continue;
                        }
                        if row["device_sn"] != device {
                            continue;
                        }
                        let Some(frames) = row["frame_num"]
                            .as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                        else {
                            changes.rejected += 1;
                            continue;
                        };
                        if frames == 0 {
                            continue;
                        }
                        let Some(key) = row["storage_path"]
                            .as_str()
                            .filter(|s| homebase3::matches(channel, s))
                        else {
                            changes.rejected += 1;
                            continue;
                        };
                        changes.queued += insert
                            .execute(params![key, frames])
                            .map_err(io::Error::other)?;
                    }
                }
            }
        }
        drop(insert);
        tx.commit().map_err(io::Error::other)?;
        Ok(changes)
    }

    /// Earliest eligible download, including retries from a previous process.
    ///
    /// # Errors
    /// Returns a storage error if the next reference cannot be read.
    pub fn next_due(&self, now_ms: u64) -> io::Result<Option<Pending<'_>>> {
        self.db
            .query_row(
                "SELECT reference,frames FROM clips WHERE due<=? ORDER BY due,rowid LIMIT 1",
                [now_ms],
                |row| {
                    Ok(Pending {
                        db: &self.db,
                        reference: row.get(0)?,
                        frames: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(io::Error::other)
    }
}

fn array(value: &Value) -> io::Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("invalid recording history"))
}
