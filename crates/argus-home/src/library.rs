pub(super) mod devices;
pub(super) mod notifications;
pub(super) mod storage;
use crate::{
    fault::{Fault, Result},
    media::{self, Movie},
    motion, observe,
    verify::Checked,
};
use axum::body::Bytes;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};
use storage::{Drives, Folder};

const GIB: u64 = 1024 * 1024 * 1024;
const MAX_GIB: u64 = ((1_u64 << 53) - 1) / GIB;
const SCHEMA: &str = include_str!("library.sql");

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

pub(super) enum Target {
    Capture(i64, i64),
    Camera(i64),
    New { name: String, brand: String },
}

pub(super) struct Library {
    drives: Drives,
    db: Mutex<Connection>,
    _lock: File,
}

#[derive(Serialize)]
pub(super) struct Camera {
    pub(super) id: i64,
    pub(super) name: String,
    pub(super) brand: String,
    pub(super) method: String,
    pub(super) mode: String,
    pub(super) count: u64,
    pub(super) latest: Option<Clip>,
}

#[derive(Serialize)]
pub(super) struct Totals {
    count: u64,
    pending: u64,
    bytes: u64,
    limit: u64,
    reserve: u64,
    free: u64,
    available: u64,
    state: &'static str,
}

#[derive(serde::Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub(super) struct Timing {
    pub(super) start_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) end_ms: Option<u64>,
    pub(super) before_ms: u64,
    pub(super) interrupted: bool,
    pub(super) fill_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) holds: Vec<[u64; 2]>,
    #[serde(default)]
    pub(super) silent: bool,
}

impl Timing {
    fn combine(parts: &[Clip]) -> Result<Option<Self>> {
        let first = parts.first().ok_or(Fault("missing"))?;
        let mut timing = first.timing.clone();
        let mut offset = first.duration;
        for part in parts.iter().skip(1) {
            if part
                .timing
                .as_ref()
                .is_some_and(|t| t.interrupted || t.before_ms > 0)
            {
                return Err(Fault("timing"));
            }
            if let (Some(previous), Some(current)) = (&mut timing, &part.timing) {
                if previous.silent != current.silent {
                    return Err(Fault("changed_profile"));
                }
                previous.end_ms = Some(current.end_ms.unwrap_or_else(|| {
                    current.start_ms.saturating_add(part.duration.div_ceil(90))
                }));
                previous.fill_ms = previous.fill_ms.saturating_add(current.fill_ms);
                for &[start, end] in &current.holds {
                    if start >= end || end > part.duration {
                        return Err(Fault("timing"));
                    }
                    previous.holds.push([offset + start, offset + end]);
                }
            } else {
                timing = None;
            }
            offset += part.duration;
        }
        Ok(timing)
    }
}

#[derive(Serialize, Clone)]
pub(super) struct Clip {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) timing: Option<Timing>,
    pub(super) id: i64,
    pub(super) camera: i64,
    pub(super) saved: u64,
    pub(super) origin: String,
    pub(super) duration: u64,
    pub(super) frames: u64,
    pub(super) width: u16,
    pub(super) height: u16,
    pub(super) codec: String,
    pub(super) depth: u8,
    pub(super) bytes: u64,
    pub(super) sequence: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) motion: Option<motion::Events>,
    #[serde(skip)]
    path: String,
    #[serde(skip)]
    location: String,
    #[serde(skip)]
    hash: Vec<u8>,
    #[serde(skip)]
    preview: u64,
    #[serde(skip)]
    poster_hash: Vec<u8>,
}

fn clip(row: &Row<'_>) -> rusqlite::Result<Clip> {
    let duration = row.get("duration")?;
    let motion = row
        .get::<_, Option<String>>("motion")?
        .and_then(|value| serde_json::from_str::<motion::Events>(&value).ok())
        .filter(|events| {
            events
                .iter()
                .all(|&[start, end]| start < end && end <= duration)
                && events.windows(2).all(|w| w[0][1] <= w[1][0])
        });
    let timing = row
        .get::<_, Option<String>>("timing")?
        .and_then(|value| serde_json::from_str::<Timing>(&value).ok());
    Ok(Clip {
        timing,
        motion,
        id: row.get("id")?,
        camera: row.get("camera")?,
        saved: row.get("saved")?,
        origin: row.get("origin")?,
        duration,
        frames: row.get("frames")?,
        width: row.get("width")?,
        height: row.get("height")?,
        codec: row.get("codec")?,
        depth: row.get("depth")?,
        bytes: row.get("bytes")?,
        sequence: row.get("session")?,
        path: row.get("name")?,
        location: row.get("location")?,
        hash: row.get("hash")?,
        preview: row.get("preview")?,
        poster_hash: row.get("poster_hash")?,
    })
}

struct Usage {
    count: u64,
    pending: u64,
    bytes: u64,
}

fn usage(db: &Connection) -> Result<Usage> {
    let (bytes, count): (u64, u64) = db.query_row(
        "SELECT coalesce(sum(bytes+preview),0),count(*) FROM clips",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let pending: u64 = db.query_row("SELECT coalesce(sum(bytes),0) FROM pending", [], |r| {
        r.get(0)
    })?;
    Ok(Usage {
        count,
        pending,
        bytes: bytes.saturating_add(pending),
    })
}

fn totals(db: &Connection, folder: Result<&Folder>) -> Result<Totals> {
    let Usage {
        count,
        pending,
        bytes,
    } = usage(db)?;
    let (limit, reserve): (u64, u64) = db.query_row(
        "SELECT quota,reserve FROM preferences JOIN recording_choice USING(id) WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (state, free) = match folder {
        Ok(f) if f.ensure_writable().is_ok() => ("ready", f.free),
        Ok(f) => ("read_only", f.free),
        Err(Fault("drive_offline")) => ("offline", 0),
        Err(Fault("drive_paused")) => ("paused", 0),
        Err(other) => return Err(other),
    };
    Ok(Totals {
        count,
        pending,
        bytes,
        limit,
        reserve,
        free,
        state,
        available: if state == "ready" {
            free.saturating_sub(reserve)
                .min(limit.saturating_sub(bytes))
        } else {
            0
        },
    })
}

fn unique(error: rusqlite::Error) -> Fault {
    if matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    ) {
        Fault("duplicate")
    } else {
        Fault::from(error)
    }
}

impl Library {
    pub(super) fn open(root: &Path, laboratory: bool) -> Result<Self> {
        let lock = File::open(root)?;
        lock.try_lock().map_err(|_| Fault("busy"))?;
        let mut drives = Drives::load(root, laboratory)?;
        let mut db = Connection::open_with_flags(
            root.join("library.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW
                | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
                | rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        if db.table_exists(None, "clips")?
            && !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('clips') WHERE name='location')",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            let tx = db.transaction()?;
            tx.execute_batch(
                "ALTER TABLE clips ADD COLUMN location TEXT NOT NULL DEFAULT '';
                ALTER TABLE pending ADD COLUMN location TEXT NOT NULL DEFAULT '';
                DROP TRIGGER IF EXISTS retire_clip;",
            )?;
            tx.commit()?;
        }
        db.execute_batch(SCHEMA)?;
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('clips') WHERE name='motion')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            db.execute_batch("ALTER TABLE clips ADD COLUMN motion TEXT")?;
        }
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('clips') WHERE name='timing')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            db.execute_batch("ALTER TABLE clips ADD COLUMN timing TEXT")?;
        }
        drives.activate(&db)?;
        let library = Self {
            drives,
            db: Mutex::new(db),
            _lock: lock,
        };
        {
            let db = library.connection()?;
            let mut pending = db.prepare("SELECT DISTINCT location FROM pending")?;
            let locations = pending
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for id in locations {
                if library.drives.assisted(&id) {
                    continue;
                }
                if library
                    .drives
                    .folder(&id)
                    .and_then(|folder| Self::reclaim(&db, &id, &folder))
                    .is_err()
                {
                    eprintln!("Media cleanup pending. Check library storage.");
                }
            }
        }
        Ok(library)
    }

    fn current_folder(&self, db: &Connection) -> Result<Folder> {
        self.drives.folder(&self.drives.selected(db)?)
    }

    pub(super) fn capacity(&self) -> Option<Totals> {
        let db = self.db.try_lock().ok()?;
        let folder = self.current_folder(&db);
        totals(&db, folder.as_ref().map_err(|e| *e)).ok()
    }

    fn connection(&self) -> Result<MutexGuard<'_, Connection>> {
        observe::start("catalog_wait").result(self.db.lock().map_err(|_| Fault("storage")))
    }

    pub(super) fn add(
        &self,
        name: &str,
        brand: &str,
        method: &str,
        source: &str,
        mode: &str,
        device: Option<&devices::Link>,
    ) -> Result<i64> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let id = Self::insert_camera(&tx, name, brand, method, source, mode)?;
        if let Some(link) = device {
            link.attach(&tx, id, name)?;
        }
        tx.commit()?;
        Ok(id)
    }

    fn available(db: &Connection, source: &str, except: i64) -> Result<()> {
        if !source.is_empty()
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM cameras WHERE source=? AND id!=?)",
                params![source, except],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Fault("connected"));
        }
        Ok(())
    }

    fn insert_camera(
        db: &Connection,
        name: &str,
        brand: &str,
        method: &str,
        source: &str,
        mode: &str,
    ) -> Result<i64> {
        Self::available(db, source, 0)?;
        let count: u32 = db.query_row("SELECT count(*) FROM cameras", [], |row| row.get(0))?;
        if count >= 64 {
            return Err(Fault("camera_limit"));
        }
        db.execute(
            "INSERT INTO cameras(name,brand,method,source,mode,created) VALUES(?,?,?,?,?,?)",
            params![name, brand, method, source, mode, now()],
        )
        .map_err(unique)?;
        Ok(db.last_insert_rowid())
    }

    pub(super) fn change(
        &self,
        id: i64,
        name: &str,
        connection: Option<(&str, &str, &str)>,
    ) -> Result<()> {
        let mut guard = self.connection()?;
        let db = guard.transaction()?;
        let n = if let Some((method, source, mode)) = connection {
            Self::available(&db, source, id)?;
            db.execute(
                "UPDATE cameras SET name=?,method=?,source=?,mode=?,continuous=0 WHERE id=?",
                params![name, method, source, mode, id],
            )
        } else {
            db.execute("UPDATE cameras SET name=? WHERE id=?", params![name, id])
        }
        .map_err(unique)?;
        if n == 0 {
            return Err(Fault("missing"));
        }
        Self::rename_device(&db, id, name)?;
        db.commit()?;
        Ok(())
    }

    pub(super) fn source(&self, id: i64) -> Result<(String, String, String, String)> {
        self.connection()?
            .query_row(
                "SELECT brand,method,source,mode FROM cameras WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(Fault("missing"))
    }

    pub(super) fn remove(&self, id: i64) -> Result<()> {
        let n = self.connection()?.execute(
            "DELETE FROM cameras WHERE id=? AND NOT EXISTS(SELECT 1 FROM clips WHERE camera=?)",
            [id, id],
        )?;
        if n == 0 {
            return Err(Fault("has_clips"));
        }
        Ok(())
    }

    pub(super) fn session(&self, id: i64, continuous: bool) -> Result<i64> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        if tx.execute(
            "UPDATE cameras SET continuous=? WHERE id=?",
            params![continuous, id],
        )? == 0
        {
            return Err(Fault("missing"));
        }
        tx.execute("UPDATE preferences SET seq=seq+1 WHERE id=1", [])?;
        let session = tx.query_row("SELECT seq FROM preferences WHERE id=1", [], |r| r.get(0))?;
        tx.commit()?;
        Ok(session)
    }

    pub(super) fn pause(&self, id: i64) -> Result<()> {
        self.connection()?
            .execute("UPDATE cameras SET continuous=0 WHERE id=?", [id])?;
        Ok(())
    }

    pub(super) fn resume(&self) -> Result<Vec<i64>> {
        let db = self.connection()?;
        let mut stmt = db.prepare("SELECT id FROM cameras WHERE continuous=1")?;
        Ok(stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(super) fn list(&self) -> Result<(Vec<Camera>, Totals, storage::Destination)> {
        let db = self.connection()?;
        let mut stmt=db.prepare("SELECT id,name,brand,method,mode,(SELECT count(*) FROM clips WHERE camera=cameras.id) FROM cameras ORDER BY id")?;
        let mut latest =
            db.prepare("SELECT * FROM clips WHERE camera=? ORDER BY id DESC LIMIT 1")?;
        let cameras = stmt
            .query_map([], |r| {
                let id = r.get(0)?;
                Ok(Camera {
                    id,
                    name: r.get(1)?,
                    brand: r.get(2)?,
                    method: r.get(3)?,
                    mode: r.get(4)?,
                    count: r.get(5)?,
                    latest: latest.query_row([id], clip).optional()?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let folder = self.current_folder(&db);
        let storage = totals(&db, folder.as_ref().map_err(|e| *e))?;
        let recommended = folder.ok().and_then(|f| f.recommendation(storage.bytes));
        Ok((cameras, storage, self.drives.destination(&db, recommended)?))
    }

    pub(super) fn clips(
        &self,
        camera: i64,
        from: u64,
        until: u64,
        before: i64,
        limit: usize,
    ) -> Result<Vec<Clip>> {
        if camera < 0 || before <= 0 || from >= until || until > i64::MAX.unsigned_abs() {
            return Err(Fault("range"));
        }
        let db = self.connection()?;
        let query = if camera == 0 {
            "SELECT * FROM clips WHERE ?1=0 AND saved>=?2 AND saved<?3 AND id<?4 ORDER BY id DESC LIMIT ?5"
        } else {
            "SELECT * FROM clips WHERE camera=?1 AND saved>=?2 AND saved<?3 AND id<?4 ORDER BY id DESC LIMIT ?5"
        };
        let mut stmt = db.prepare(query)?;
        Ok(stmt
            .query_map(params![camera, from, until, before, limit + 1], clip)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(super) fn quota(
        &self,
        gib: u64,
        reserve: Option<u64>,
        revision: Option<u64>,
    ) -> Result<()> {
        if !(1..=MAX_GIB).contains(&gib) || reserve.is_some_and(|v| !(1..=MAX_GIB).contains(&v)) {
            return Err(Fault("quota"));
        }
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        if tx.execute(
            "UPDATE recording_choice SET revision=revision+1 WHERE id=1 AND (?1 IS NULL OR revision=?1)",
            [revision],
        )? != 1 {
            return Err(Fault("drive_changed"));
        }
        storage::set_limits(&tx, gib, reserve)?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn room(&self, size: u64) -> Result<()> {
        let db = self.connection()?;
        let folder = self.drives.folder(&self.drives.selected(&db)?)?;
        folder.ensure_writable()?;
        if totals(&db, Ok(&folder))?.available < size {
            return Err(Fault("capacity"));
        }
        Ok(())
    }
    fn reclaim(db: &Connection, location: &str, folder: &Folder) -> Result<()> {
        let mut stmt=db.prepare("SELECT name,EXISTS(SELECT 1 FROM clips WHERE clips.name=pending.name) FROM pending WHERE location=?")?;
        let mut entries = stmt.query([location])?;
        let mut changed = false;
        while let Some(row) = entries.next()? {
            if row.get::<_, bool>(1)? {
                return Err(Fault("storage"));
            }
            let name: String = row.get(0)?;
            for poster in [false, true] {
                folder.remove(&name, poster)?;
            }
            changed = true;
        }
        if changed {
            folder.dir.sync_all()?;
            db.execute("DELETE FROM pending WHERE location=?", [location])?;
        }
        Ok(())
    }

    pub(super) fn consolidate(&self, parts: &[Clip]) -> Result<Option<Clip>> {
        let result = observe::start("consolidate").result(self.merge(parts));
        match result {
            Ok(clip) => Ok(Some(clip)),
            Err(Fault(code @ ("timing" | "changed_profile" | "size"))) => {
                observe::incident("preserve_parts", code, parts.first().map(|p| p.camera));
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn merge(&self, parts: &[Clip]) -> Result<Clip> {
        let first = parts.first().ok_or(Fault("missing"))?;
        let mut frames = Vec::new();
        let mut profile = None;
        let mut sound: Option<media::sound::Sound> = None;
        let mut ticks = 0_i64;
        let mut lengths = Vec::new();
        let mut events = None;
        for item in parts {
            if item.camera != first.camera
                || item.sequence != first.sequence
                || item.sequence.is_none()
                || item.depth != first.depth
            {
                return Err(Fault("changed"));
            }
            let (depth, mut parsed) = self.confirmed(item.id)?;
            if depth != item.depth {
                return Err(Fault("changed"));
            }
            if let Some(format) = &profile {
                if parsed.format != *format {
                    return Err(Fault("changed_profile"));
                }
            } else {
                profile = Some(parsed.format.clone());
            }
            if parsed.scale != 90_000
                || parsed.duration() != item.duration
                || parsed.frames.len() as u64 != item.frames
            {
                return Err(Fault("changed"));
            }
            if !frames.is_empty() && sound.is_some() != parsed.sound.is_some() {
                return Err(Fault("changed_profile"));
            }
            if let Some(audio) = parsed.sound.take() {
                sound.get_or_insert_default().append(audio)?;
            }
            let origin = parsed.frames[0].time;
            for frame in &mut parsed.frames {
                frame.time = frame.time - origin + ticks;
            }
            if let Some(found) = &item.motion {
                let offset = u64::try_from(ticks)?;
                let merged = events.get_or_insert_with(Vec::new);
                for &[start, end] in found {
                    motion::mark(merged, offset + start, offset + end);
                }
            }
            ticks += i64::try_from(item.duration)?;
            frames.extend(parsed.frames);
            lengths.extend(parsed.lengths);
        }
        let mut movie = Movie::new(profile.ok_or(Fault("missing"))?, frames, 90_000, lengths)?;
        movie.sound = sound;
        let data = axum::body::Bytes::from(movie.mp4()?);
        let copy = media::recorded(&data)?;
        if copy.duration() != movie.duration()
            || copy.frames.len() != movie.frames.len()
            || copy.scale != movie.scale
            || copy.lengths != movie.lengths
            || copy.format != movie.format
            || copy.sound != movie.sound
            || copy
                .frames
                .iter()
                .zip(&movie.frames)
                .any(|(a, b)| a.time != b.time || a.key != b.key || a.data != b.data)
        {
            return Err(Fault("verification"));
        }
        let poster = self.poster(first.id)?;
        let timing = Timing::combine(parts)?;
        let checked = Checked {
            timing,
            motion: events,
            video: data,
            poster,
            width: first.width,
            height: first.height,
            codec: movie.format.codec,
            depth: first.depth,
            duration: movie.duration(),
            frames: movie.frames.len(),
        };
        self.store(
            Target::Capture(first.camera, first.sequence.ok_or(Fault("changed"))?),
            &checked,
            parts,
        )
    }

    pub(super) fn store(&self, target: Target, checked: &Checked, parts: &[Clip]) -> Result<Clip> {
        let mut db = self.connection()?;
        let location = self.drives.selected(&db)?;
        let folder = self.drives.folder(&location)?;
        folder.ensure_writable()?;
        if parts.iter().any(|part| part.location != location) {
            return Err(Fault("drive_changed"));
        }
        Self::reclaim(&db, &location, &folder)?;
        let name: String =
            db.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?;
        if folder.present(&name, false)? || folder.present(&name, true)? {
            return Err(Fault("storage"));
        }
        db.execute(
            "INSERT INTO pending(name,location,bytes) VALUES(?,?,?)",
            params![name, location, checked.video.len() + checked.poster.len()],
        )?;
        let result = Self::publish(&mut db, &name, &location, &folder, target, checked, parts);
        if (result.is_err() || !parts.is_empty()) && Self::reclaim(&db, &location, &folder).is_err()
        {
            eprintln!("Media cleanup pending. Check library storage.");
        }
        result
    }

    fn publish(
        db: &mut Connection,
        name: &str,
        location: &str,
        folder: &Folder,
        target: Target,
        checked: &Checked,
        parts: &[Clip],
    ) -> Result<Clip> {
        let fingerprint = Sha256::digest(&checked.video);
        let poster_hash = Sha256::digest(&checked.poster);
        let tx = db.transaction()?;
        if tx.execute(
            "DELETE FROM pending WHERE name=? AND location=?",
            [name, location],
        )? != 1
        {
            return Err(Fault("storage"));
        }
        let (id, session) = match target {
            Target::Capture(id, seq) => (id, Some(seq)),
            Target::Camera(id) => (id, None),
            Target::New { name, brand } => (
                Self::insert_camera(&tx, &name, &brand, "files", "", "")?,
                None,
            ),
        };
        for part in parts {
            if tx.execute(
                "DELETE FROM clips WHERE id=? AND camera=? AND session=? AND name=? AND hash=? AND origin='capture'",
                params![part.id,id,session,part.path,part.hash]
            )?!=1{return Err(Fault("changed"))}
        }
        let required = u64::try_from(checked.video.len() + checked.poster.len())?;
        let space = totals(&tx, Ok(folder))?;
        let replaced = parts.iter().fold(0_u64, |n, clip| {
            n.saturating_add(clip.bytes).saturating_add(clip.preview)
        });
        if required > space.free.saturating_sub(space.reserve)
            || required
                > space
                    .limit
                    .saturating_sub(space.bytes.saturating_sub(replaced))
        {
            return Err(Fault("capacity"));
        }
        let origin = if session.is_some() {
            "capture"
        } else {
            "upload"
        };
        let markers = checked
            .motion
            .as_ref()
            .and_then(|values| serde_json::to_string(values).ok());
        let timing = checked
            .timing
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| Fault("timing"))?;
        let item=tx.query_row(
            "INSERT INTO clips(camera,saved,origin,session,duration,frames,width,height,codec,depth,bytes,preview,hash,poster_hash,name,location,motion,timing) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) RETURNING *",
            params![id,now(),origin,session,checked.duration,checked.frames,checked.width,checked.height,checked.codec,checked.depth,checked.video.len(),checked.poster.len(),fingerprint.as_slice(),poster_hash.as_slice(),name,location,markers,timing],
            clip).map_err(unique)?;
        let files = observe::start("file_sync");
        let result = (|| -> Result<()> {
            folder.save(name, false, &checked.video)?;
            folder.save(name, true, &checked.poster)?;
            folder.dir.sync_all()?;
            Ok(())
        })();
        files.end(result.as_ref().err().map(|e| e.0), required);
        result?;
        observe::start("commit").result(tx.commit().map_err(Fault::from))?;
        Ok(item)
    }

    fn lookup(&self, id: i64) -> Result<Clip> {
        self.connection()?
            .query_row("SELECT * FROM clips WHERE id=?", [id], clip)
            .optional()?
            .ok_or(Fault("missing"))
    }

    pub(super) fn open_file(&self, id: i64, poster: bool) -> Result<(Clip, File)> {
        let item = self.lookup(id)?;
        let file = self
            .drives
            .folder(&item.location)?
            .read(&item.path, poster)?;
        let limit = if poster { item.preview } else { item.bytes };
        let cap = if poster { 4 << 20 } else { media::LIMIT as u64 };
        if limit == 0 || limit > cap || file.metadata()?.len() != limit {
            return Err(Fault("changed"));
        }
        Ok((item, file))
    }

    fn verified_file(&self, id: i64, poster: bool) -> Result<(Clip, Bytes)> {
        let (info, file) = self.open_file(id, poster)?;
        let (size, hash) = if poster {
            (info.preview, &info.poster_hash)
        } else {
            (info.bytes, &info.hash)
        };
        let mut data = Vec::with_capacity(usize::try_from(size)?);
        file.take(size + 1).read_to_end(&mut data)?;
        if data.len() as u64 != size || Sha256::digest(&data).as_slice() != hash.as_slice() {
            return Err(Fault("changed"));
        }
        Ok((info, data.into()))
    }

    pub(super) fn poster(&self, id: i64) -> Result<Bytes> {
        Ok(self.verified_file(id, true)?.1)
    }

    pub(super) fn confirmed(&self, id: i64) -> Result<(u8, Movie)> {
        let (info, data) = self.verified_file(id, false)?;
        let movie = media::recorded(&data)?;
        if movie.duration() != info.duration
            || movie.frames.len() as u64 != info.frames
            || movie.format.width != info.width
            || movie.format.height != info.height
            || movie.format.codec != info.codec
            || !matches!(info.depth, 8 | 10)
        {
            return Err(Fault("changed"));
        }
        Ok((info.depth, movie))
    }

    pub(super) fn discard(&self, id: i64, camera: i64) -> Result<()> {
        let item = self.lookup(id)?;
        if item.camera != camera {
            return Err(Fault("changed"));
        }
        let folder = self.drives.folder(&item.location)?;
        folder.ensure_writable()?;
        if !folder.present(&item.path, false)? || !folder.present(&item.path, true)? {
            return Err(Fault("changed"));
        }
        let db = self.connection()?;
        if db.execute(
            "DELETE FROM clips WHERE id=? AND camera=? AND name=?",
            params![id, camera, item.path],
        )? != 1
        {
            return Err(Fault("missing"));
        }
        Self::reclaim(&db, &item.location, &folder).map_err(|_| Fault("cleanup"))
    }
}
