pub(crate) mod drives;

use super::{Fault, GIB, Library, MAX_GIB, Result, usage};
use rusqlite::{Connection, Transaction, params};
use rustix::fs::{
    self, Access, AtFlags, CWD, FileType, Mode, OFlags, ResolveFlags, StatVfsMountFlags,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

const OFFLINE: Fault = Fault("drive_offline");
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    id: String,
    label: String,
    path: PathBuf,
    #[serde(default)]
    require_separate_device: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    locations: Vec<Location>,
    #[serde(default)]
    drive_setup: Option<drives::Audience>,
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.trim() == label
        && label.chars().count() <= 48
        && !label.chars().any(char::is_control)
}

fn configured(root: &Path) -> Result<Option<Policy>> {
    let file = match fs::open(root.join("storage.json"), READ, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(_) => return Err(Fault("storage")),
    };
    let m = file.metadata()?;
    if !m.is_file()
        || m.nlink() != 1
        || m.uid() != rustix::process::getuid().as_raw()
        || m.mode() & 0o077 != 0
        || m.len() > 65_536
    {
        return Err(Fault("storage"));
    }
    let mut body = Vec::new();
    file.take(65_537).read_to_end(&mut body)?;
    if body.len() > 65_536 {
        return Err(Fault("storage"));
    }
    let policy: Policy = serde_json::from_slice(&body).map_err(|_| Fault("input"))?;
    Ok(Some(policy))
}

pub(super) struct Drives {
    local: PathBuf,
    device: u64,
    entries: Option<Vec<Location>>,
    helper: Option<drives::Helper>,
}

pub(super) struct Folder {
    pub(super) dir: File,
    pub(super) free: u64,
    total: u64,
    writable: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Limits {
    gib: u64,
    reserve_gib: u64,
}

pub(super) fn set_limits(tx: &Transaction<'_>, gib: u64, reserve: Option<u64>) -> Result<()> {
    if let Some(space) = reserve
        && tx.execute(
            "UPDATE recording_choice SET reserve=? WHERE id=1",
            [space * GIB],
        )? != 1
    {
        return Err(Fault("storage"));
    }
    if tx.execute("UPDATE preferences SET quota=? WHERE id=1", [gib * GIB])? != 1 {
        return Err(Fault("storage"));
    }
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Destination {
    recommended: Option<Limits>,
    pub(crate) revision: u64,
    managed: bool,
    label: Option<String>,
    choices: usize,
    connecting: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    revision: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    id: Option<String>,
    #[serde(default)]
    recommended: bool,
}

fn choice(db: &Connection) -> Result<(Option<String>, u64)> {
    Ok(db.query_row(
        "SELECT location,revision FROM recording_choice WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn location_name(name: &str, poster: bool) -> Result<String> {
    if name.len() != 32 || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(Fault("storage"));
    }
    Ok(format!("{name}.{}", if poster { "jpg" } else { "mp4" }))
}

impl Drives {
    pub(super) fn load(root: &Path, laboratory: bool) -> Result<Self> {
        let local = root.join("media");
        let policy = configured(root)?;
        let helper = policy
            .as_ref()
            .and_then(|p| p.drive_setup)
            .map(|audience| drives::Helper::new(root, laboratory, audience));
        let entries = policy.map(|p| p.locations);
        if let Some(items) = &entries {
            if items.len() > 32 {
                return Err(Fault("input"));
            }
            for (i, item) in items.iter().enumerate() {
                let p = &item.path;
                if item.id.is_empty()
                    || item.id.len() > 64
                    || !item
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    || !valid_label(&item.label)
                    || !p.is_absolute()
                    || p.parent().is_none()
                    || p.components()
                        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
                    || root.starts_with(p)
                    || p.starts_with(&local)
                    || p.starts_with(root.join("connections"))
                    || p.starts_with(root.join("diagnostics"))
                    || items[..i].iter().any(|v| {
                        v.id == item.id
                            || v.label.to_lowercase() == item.label.to_lowercase()
                            || v.path.starts_with(p)
                            || p.starts_with(&v.path)
                    })
                {
                    return Err(Fault("input"));
                }
            }
        }
        Ok(Self {
            local,
            device: root.metadata()?.dev(),
            entries,
            helper,
        })
    }

    pub(super) fn activate(&mut self, db: &Connection) -> Result<()> {
        if let Some(helper) = &mut self.helper {
            helper.load(db)?;
            let all = self.locations()?;
            if all.len() > 32
                || all.iter().enumerate().any(|(i, (key, label))| {
                    all[..i].iter().any(|(other, name)| {
                        other == key || name.to_lowercase() == label.to_lowercase()
                    })
                })
            {
                return Err(Fault("input"));
            }
        }
        let managed = db.query_row("SELECT managed FROM recording_choice WHERE id=1", [], |r| {
            r.get::<_, bool>(0)
        })?;
        if managed && self.entries.is_none() {
            self.entries = Some(Vec::new());
        }
        if self.entries.is_some() {
            let id = choice(db)?.0;
            let known = self.locations()?;
            if !managed
                || id
                    .as_ref()
                    .is_some_and(|id| !known.iter().any(|(key, _)| key == id))
            {
                db.execute(
                    "UPDATE recording_choice SET managed=1,location=NULL,revision=revision+1 WHERE id=1",
                    [],
                )?;
            }
        } else {
            if !self.local.try_exists()? {
                std::fs::create_dir(&self.local)?;
            }
            if !self.local.symlink_metadata()?.is_dir() {
                return Err(Fault("storage"));
            }
        }
        Ok(())
    }

    pub(super) fn assisted(&self, id: &str) -> bool {
        self.helper.is_some() && !id.is_empty() && self.entry(id).is_none()
    }

    fn entry(&self, id: &str) -> Option<&Location> {
        self.entries.as_ref()?.iter().find(|loc| loc.id == id)
    }

    fn locations(&self) -> Result<Vec<(String, String)>> {
        let mut locations = self
            .entries
            .iter()
            .flatten()
            .map(|v| (v.id.clone(), v.label.clone()))
            .collect::<Vec<_>>();
        if let Some(helper) = &self.helper {
            locations.extend(helper.locations()?);
        }
        Ok(locations)
    }

    pub(super) fn destination(
        &self,
        db: &Connection,
        recommended: Option<Limits>,
    ) -> Result<Destination> {
        let (id, revision) = choice(db)?;
        let locations = self.locations()?;
        let connecting = match (&self.helper, id.as_deref()) {
            (Some(helper), Some(key)) => helper.opening(key)?,
            _ => false,
        };
        Ok(Destination {
            recommended,
            revision,
            connecting,
            managed: self.entries.is_some(),
            choices: if self.entries.is_some() {
                locations.len()
            } else {
                1
            },
            label: locations
                .into_iter()
                .find(|(key, _)| Some(key) == id.as_ref())
                .map(|(_, name)| name),
        })
    }

    pub(super) fn selected(&self, db: &Connection) -> Result<String> {
        let id = choice(db)?.0.ok_or(Fault("drive_paused"))?;
        if self.entries.is_some() && id.is_empty() {
            return Err(OFFLINE);
        }
        Ok(id)
    }

    pub(super) fn folder(&self, id: &str) -> Result<Folder> {
        if id.is_empty() {
            let file = fs::open(&self.local, READ | OFlags::DIRECTORY, Mode::empty())
                .map_err(|_| OFFLINE)?;
            return Folder::inspect(File::from(file));
        }
        let Some(entry) = self.entry(id) else {
            let dir = self.helper.as_ref().ok_or(OFFLINE)?.directory(id)?;
            return self.checked(dir, id, true);
        };
        let dir = File::from(
            fs::openat2(
                CWD,
                &entry.path,
                READ | OFlags::DIRECTORY,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS,
            )
            .map_err(|_| OFFLINE)?,
        );
        self.checked(dir, id, entry.require_separate_device)
    }

    fn checked(&self, dir: File, id: &str, separate: bool) -> Result<Folder> {
        let meta = dir.metadata().map_err(|_| OFFLINE)?;
        if !meta.is_dir()
            || meta.uid() != rustix::process::getuid().as_raw()
            || meta.mode() & 0o077 != 0
            || (separate && meta.dev() == self.device)
        {
            return Err(OFFLINE);
        }
        let marker = File::from(
            fs::openat(&dir, ".argus-volume", READ, Mode::empty()).map_err(|_| OFFLINE)?,
        );
        let m = marker.metadata().map_err(|_| OFFLINE)?;
        if !m.is_file() || m.dev() != meta.dev() || m.nlink() != 1 || m.len() > 65 {
            return Err(OFFLINE);
        }
        let mut value = String::new();
        marker
            .take(66)
            .read_to_string(&mut value)
            .map_err(|_| OFFLINE)?;
        if value.strip_suffix('\n').unwrap_or(&value) != id {
            return Err(OFFLINE);
        }
        Folder::inspect(dir)
    }
}

impl Folder {
    fn inspect(dir: File) -> Result<Self> {
        let stat = fs::fstatvfs(&dir).map_err(|_| OFFLINE)?;
        let writable = !stat.f_flag.contains(StatVfsMountFlags::RDONLY)
            && fs::accessat(
                &dir,
                ".",
                Access::WRITE_OK | Access::EXEC_OK,
                AtFlags::empty(),
            )
            .is_ok();
        Ok(Self {
            dir,
            total: stat.f_blocks.saturating_mul(stat.f_frsize),
            free: stat.f_bavail.saturating_mul(stat.f_frsize),
            writable,
        })
    }

    pub(super) fn recommendation(&self, used: u64) -> Option<Limits> {
        let reserve_gib = self.total.div_ceil(20 * GIB);
        if !self.writable || self.free > self.total || !(1..=MAX_GIB).contains(&reserve_gib) {
            return None;
        }
        let room = self.free.checked_sub(reserve_gib * GIB)?;
        let gib = (used.saturating_add(room) / GIB).min(MAX_GIB);
        ((gib * GIB).saturating_sub(used) >= GIB).then_some(Limits { gib, reserve_gib })
    }

    fn apply_recommendation(&self, tx: &Transaction<'_>) -> Result<()> {
        let limits = self
            .recommendation(usage(tx)?.bytes)
            .ok_or(Fault("drive_space"))?;
        set_limits(tx, limits.gib, Some(limits.reserve_gib))
    }

    pub(super) fn ensure_writable(&self) -> Result<()> {
        if self.writable {
            Ok(())
        } else {
            Err(Fault("drive_read_only"))
        }
    }

    pub(super) fn present(&self, name: &str, poster: bool) -> Result<bool> {
        let path = location_name(name, poster)?;
        match fs::statat(&self.dir, path, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s)
                if FileType::from_raw_mode(s.st_mode) == FileType::RegularFile
                    && s.st_nlink == 1 =>
            {
                Ok(true)
            }
            Err(rustix::io::Errno::NOENT) => Ok(false),
            _ => Err(Fault("changed")),
        }
    }

    pub(super) fn remove(&self, name: &str, poster: bool) -> Result<()> {
        if self.present(name, poster)? {
            fs::unlinkat(&self.dir, location_name(name, poster)?, AtFlags::empty())
                .map_err(|_| Fault("storage"))?;
        }
        Ok(())
    }

    pub(super) fn save(&self, name: &str, poster: bool, data: &[u8]) -> Result<()> {
        let mut file = File::from(
            fs::openat(
                &self.dir,
                location_name(name, poster)?,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|_| Fault("storage"))?,
        );
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }

    pub(super) fn read(&self, name: &str, poster: bool) -> Result<File> {
        let file = File::from(
            fs::openat(&self.dir, location_name(name, poster)?, READ, Mode::empty())
                .map_err(|_| Fault("changed"))?,
        );
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(Fault("changed"));
        }
        Ok(file)
    }
}

impl Library {
    pub(crate) fn recording_folder(&self) -> Option<File> {
        let db = self.db.try_lock().ok()?;
        let id = self.drives.selected(&db).ok()?;
        drop(db);
        Some(self.drives.folder(&id).ok()?.dir)
    }

    pub(crate) fn choices(&self) -> Result<Value> {
        let db = self.connection()?;
        let (selected, revision) = choice(&db)?;
        let used = usage(&db)?.bytes;
        let locations = self.drives.locations()?;
        drop(db);
        let describe = |id: &str, label: Option<&str>| {
            let folder = self.drives.folder(id).ok();
            let state = match &folder {
                None => "offline",
                Some(f) if f.writable => "ready",
                Some(_) => "read_only",
            };
            let reconnect = self.drives.assisted(id) && state == "offline";
            json!({
                "id":id,"label":label,"state":state,"reconnect":reconnect,
                "free":folder.as_ref().map(|f| f.free),"total":folder.as_ref().map(|f| f.total),
                "recommended":folder.as_ref().and_then(|f| f.recommendation(used))
            })
        };
        let options: Vec<_> = if self.drives.entries.is_some() {
            locations
                .iter()
                .map(|(id, label)| describe(id, Some(label)))
                .collect()
        } else {
            vec![describe("", None)]
        };
        Ok(json!({"revision":revision,"selected":selected,"locations":options}))
    }

    pub(crate) fn choose(&self, request: &Selection) -> Result<()> {
        let mut db = self.connection()?;
        let folder = if let Some(id) = request.id.as_deref() {
            if (id.is_empty() && self.drives.entries.is_some())
                || (!id.is_empty() && !self.drives.locations()?.iter().any(|(key, _)| key == id))
            {
                return Err(Fault("input"));
            }
            let folder = self.drives.folder(id)?;
            folder.ensure_writable()?;
            Some(folder)
        } else {
            None
        };
        let tx = db.transaction()?;
        if tx.execute(
            "UPDATE recording_choice SET location=?,revision=revision+1 WHERE id=1 AND revision=?",
            params![request.id, request.revision],
        )? != 1
        {
            return Err(Fault("drive_changed"));
        }
        if request.recommended {
            folder.ok_or(Fault("input"))?.apply_recommendation(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_use_measured_room_and_library_bytes() -> Result<()> {
        let mut folder = Folder {
            dir: File::open("/dev/null")?,
            total: 100 * GIB,
            free: 37 * GIB + GIB / 2,
            writable: true,
        };
        assert_eq!(
            folder.recommendation(0),
            Some(Limits {
                gib: 32,
                reserve_gib: 5
            })
        );
        assert_eq!(
            folder.recommendation(8 * GIB + GIB / 2),
            Some(Limits {
                gib: 41,
                reserve_gib: 5
            })
        );
        folder.total += 1;
        assert_eq!(
            folder.recommendation(0),
            Some(Limits {
                gib: 31,
                reserve_gib: 6
            })
        );
        folder.free = 7 * GIB - 1;
        assert_eq!(folder.recommendation(10 * GIB), None);
        folder.free = GIB;
        assert_eq!(folder.recommendation(0), None);
        folder.total = 2 * GIB;
        folder.free = 2 * GIB;
        assert_eq!(
            folder.recommendation(0),
            Some(Limits {
                gib: 1,
                reserve_gib: 1
            })
        );
        assert_eq!(folder.recommendation(GIB - 1), None);
        folder.writable = false;
        assert_eq!(folder.recommendation(0), None);
        Ok(())
    }

    #[test]
    fn recommendations_stay_within_supported_limits() -> Result<()> {
        let mut folder = Folder {
            dir: File::open("/dev/null")?,
            total: 10 * GIB,
            free: 10 * GIB,
            writable: true,
        };
        assert_eq!(
            folder.recommendation((MAX_GIB - 1) * GIB),
            Some(Limits {
                gib: MAX_GIB,
                reserve_gib: 1
            })
        );
        assert_eq!(folder.recommendation(MAX_GIB * GIB - 1), None);
        assert_eq!(folder.recommendation(MAX_GIB * GIB), None);
        assert_eq!(folder.recommendation(u64::MAX), None);
        folder.free += 1;
        assert_eq!(folder.recommendation(0), None);
        folder.total = u64::MAX;
        assert_eq!(folder.recommendation(0), None);
        Ok(())
    }
}
