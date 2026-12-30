pub(crate) mod provision;

use super::{Fault, Library, OFFLINE, Result, choice};
use crate::access::Viewer;
use rusqlite::{Connection, params};
use rustix::net::{self, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{IoSliceMut, Read, Write},
    mem::MaybeUninit,
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

const UNAVAILABLE: Fault = Fault("drive_helper");
const CHANGED: Fault = Fault("drive_changed");
const INTERRUPTED: Fault = Fault("interrupted");

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Audience {
    Owner,
    Household,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DriveAccess {
    Owner,
    Household,
    Shared,
}

impl Audience {
    fn access(self, viewer: Viewer) -> DriveAccess {
        match (self, viewer) {
            (_, Viewer::Owner) => DriveAccess::Owner,
            (Self::Household, Viewer::Member) => DriveAccess::Household,
            (Self::Owner, Viewer::Member) => DriveAccess::Shared,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    #[serde(skip_serializing_if = "Option::is_none")]
    disk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stamp: Option<String>,
    kind: String,
    model: String,
    size: u64,
    filesystem: String,
    partition: u32,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    prepare_as: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ending: Option<String>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    matches: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConnectionRequest {
    revision: u64,
    disk: String,
    stamp: String,
    label: String,
    #[serde(default)]
    recommended: bool,
}

pub(crate) struct Prepared {
    id: String,
    folder: super::Folder,
}

struct Volume {
    id: String,
    disk: String,
    label: String,
    dir: Option<File>,
    opening: bool,
}

#[derive(Default)]
struct Pending {
    stopped: bool,
    socket: Option<UnixStream>,
}

#[derive(Default)]
pub(crate) struct Restore {
    pub(crate) selected: Option<String>,
    pub(crate) others: Vec<String>,
    pending: Mutex<Pending>,
}

impl Restore {
    pub(crate) fn running(&self) -> bool {
        self.pending.lock().is_ok_and(|pending| !pending.stopped)
    }

    pub(crate) fn stop(&self) -> Result<()> {
        let mut pending = self.pending.lock().map_err(|_| INTERRUPTED)?;
        pending.stopped = true;
        if let Some(conn) = pending.socket.take() {
            conn.shutdown(Shutdown::Both).map_err(|_| INTERRUPTED)?;
        }
        Ok(())
    }

    fn wait(&self, conn: &UnixStream) -> Result<File> {
        {
            let mut pending = self.pending.lock().map_err(|_| INTERRUPTED)?;
            if pending.stopped {
                return Err(INTERRUPTED);
            }
            pending.socket = Some(conn.try_clone()?);
        }
        let result = receive(conn);
        let mut pending = self.pending.lock().map_err(|_| INTERRUPTED)?;
        pending.socket = None;
        if pending.stopped {
            return Err(INTERRUPTED);
        }
        result
    }
}

pub(super) struct Helper {
    socket: PathBuf,
    owner: u32,
    audience: Audience,
    volumes: Mutex<Vec<Volume>>,
    review: Mutex<Option<provision::PendingReview>>,
}

fn digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn receive(conn: &UnixStream) -> Result<File> {
    let mut data = [0];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let result = net::recvmsg(
        conn,
        &mut [IoSliceMut::new(&mut data)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )
    .map_err(|_| UNAVAILABLE)?;
    if result.bytes != 1 || data != *b"+" || result.flags.contains(ReturnFlags::CTRUNC) {
        return Err(if data == *b"!" {
            Fault("drive_existing")
        } else {
            OFFLINE
        });
    }
    let mut messages = control.drain();
    let Some(RecvAncillaryMessage::ScmRights(mut files)) = messages.next() else {
        return Err(UNAVAILABLE);
    };
    let dir = File::from(files.next().ok_or(UNAVAILABLE)?);
    if files.next().is_some() || messages.next().is_some() {
        return Err(UNAVAILABLE);
    }
    Ok(dir)
}

impl Helper {
    pub(super) fn new(root: &Path, laboratory: bool, audience: Audience) -> Self {
        let (socket, owner) = if laboratory {
            (
                root.join("drive-setup.sock"),
                rustix::process::getuid().as_raw(),
            )
        } else {
            (PathBuf::from("/run/argus-drives.sock"), 0)
        };
        Self {
            socket,
            owner,
            audience,
            volumes: Mutex::default(),
            review: Mutex::default(),
        }
    }

    fn request(&self, request: &Value) -> Result<UnixStream> {
        let socket = net::socket_with(
            net::AddressFamily::UNIX,
            net::SocketType::STREAM,
            net::SocketFlags::CLOEXEC | net::SocketFlags::NONBLOCK,
            None,
        )
        .map_err(|_| UNAVAILABLE)?;
        let addr = net::SocketAddrUnix::new(self.socket.as_path()).map_err(|_| UNAVAILABLE)?;
        net::connect(&socket, &addr).map_err(|_| UNAVAILABLE)?;
        let mut conn = UnixStream::from(socket);
        conn.set_nonblocking(false)?;
        let peer = net::sockopt::socket_peercred(&conn).map_err(|_| UNAVAILABLE)?;
        if peer.uid.as_raw() != self.owner {
            return Err(UNAVAILABLE);
        }
        conn.set_write_timeout(Some(Duration::from_secs(2)))?;
        let timeout = if request["action"] == "list" {
            Duration::from_secs(9)
        } else if request["action"] == "format" {
            Duration::from_secs(555)
        } else {
            Duration::from_secs(48)
        };
        conn.set_read_timeout(Some(timeout))?;
        conn.write_all(request.to_string().as_bytes())
            .map_err(|_| UNAVAILABLE)?;
        conn.shutdown(Shutdown::Write).map_err(|_| UNAVAILABLE)?;
        Ok(conn)
    }

    fn scan(&self) -> Result<Vec<Candidate>> {
        let mut buf = Vec::new();
        self.request(&json!({"action":"list"}))?
            .take(65_537)
            .read_to_end(&mut buf)
            .map_err(|_| UNAVAILABLE)?;
        if buf.len() > 65_536 {
            return Err(UNAVAILABLE);
        }
        let rows: Vec<Candidate> = serde_json::from_slice(&buf).map_err(|_| UNAVAILABLE)?;
        if rows.len() > 64
            || rows.iter().any(|r| {
                r.model.chars().count() > 48
                    || r.ending.as_ref().is_some_and(|end| {
                        r.state != "new"
                            || end.len() != 4
                            || !end.bytes().all(|ch| ch.is_ascii_alphanumeric())
                    })
                    || (r.state == "new"
                        && (r.partition != 0
                            || !r.filesystem.is_empty()
                            || !matches!(r.prepare_as.as_deref(), Some("ext4" | "xfs"))))
                    || (matches!(r.state.as_str(), "available" | "new")
                        && !(r.disk.as_deref().is_some_and(digest)
                            && r.stamp.as_deref().is_some_and(digest)))
            })
        {
            return Err(UNAVAILABLE);
        }
        let current = self.volumes()?;
        let mut visible: Vec<Candidate> = Vec::new();
        let mut groups = std::collections::HashMap::new();
        for drive in rows {
            if current.iter().any(|v| Some(&v.disk) == drive.disk.as_ref()) {
                continue;
            }
            if matches!(drive.state.as_str(), "available" | "new") {
                let unit = if drive.size >= 1_000_000_000_000 {
                    10_000_000_000
                } else {
                    10_000_000
                };
                let size = drive.size.saturating_add(unit / 2) / unit;
                let signature = (
                    drive.kind.clone(),
                    drive.model.clone(),
                    unit,
                    size,
                    drive.filesystem.clone(),
                    drive.partition,
                );
                let index = *groups.entry(signature).or_insert(visible.len());
                if let Some(group) = visible.get_mut(index) {
                    "ambiguous".clone_into(&mut group.state);
                    group.disk = None;
                    group.stamp = None;
                    group.prepare_as = None;
                    group.ending = None;
                    *group.matches.get_or_insert(1) += 1;
                    continue;
                }
            }
            visible.push(drive);
        }
        Ok(visible)
    }

    fn open(
        &self,
        id: &str,
        disk: &str,
        stamp: Option<&str>,
        startup: Option<&Restore>,
    ) -> Result<File> {
        let req = match stamp {
            Some(stamp) => json!({"action":"connect","id":id,"disk":disk,"stamp":stamp}),
            None => json!({"action":"reopen","id":id,"disk":disk}),
        };
        let conn = self.request(&req)?;
        match startup {
            Some(plan) => plan.wait(&conn),
            None => receive(&conn),
        }
    }

    fn volumes(&self) -> Result<MutexGuard<'_, Vec<Volume>>> {
        self.volumes.lock().map_err(|_| Fault("storage"))
    }

    pub(super) fn load(&mut self, db: &Connection) -> Result<()> {
        let mut stmt = db.prepare(
            "SELECT id,disk,label FROM recording_drives WHERE label IS NOT NULL ORDER BY rowid",
        )?;
        let mut rows = stmt.query([])?;
        let mut saved = Vec::new();
        while let Some(row) = rows.next()? {
            let volume = Volume {
                id: row.get(0)?,
                disk: row.get(1)?,
                label: row.get(2)?,
                dir: None,
                opening: false,
            };
            if saved.len() >= 32
                || !digest(&volume.disk)
                || !super::valid_label(&volume.label)
                || !volume.id.strip_prefix("drive_").is_some_and(|key| {
                    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
                })
            {
                return Err(Fault("storage"));
            }
            saved.push(volume);
        }
        *self.volumes.get_mut().map_err(|_| Fault("storage"))? = saved;
        Ok(())
    }

    pub(super) fn opening(&self, id: &str) -> Result<bool> {
        Ok(self.volumes()?.iter().any(|v| v.id == id && v.opening))
    }

    pub(super) fn locations(&self) -> Result<Vec<(String, String)>> {
        Ok(self
            .volumes()?
            .iter()
            .map(|v| (v.id.clone(), v.label.clone()))
            .collect())
    }

    pub(super) fn directory(&self, id: &str) -> Result<File> {
        self.volumes()?
            .iter()
            .find(|v| v.id == id)
            .and_then(|v| v.dir.as_ref())
            .ok_or(OFFLINE)?
            .try_clone()
            .map_err(|_| OFFLINE)
    }
}

impl Library {
    pub(crate) fn drive_setup(&self, viewer: Viewer) -> Option<DriveAccess> {
        self.drives
            .helper
            .as_ref()
            .map(|helper| helper.audience.access(viewer))
    }

    fn drive_helper(&self, viewer: Viewer) -> Result<Option<&Helper>> {
        if self.drive_setup(viewer) == Some(DriveAccess::Shared) {
            return Err(Fault("drive_owner"));
        }
        Ok(self.drives.helper.as_ref())
    }

    pub(crate) fn available_drives(&self, viewer: Viewer) -> Result<Value> {
        let Some(helper) = self.drive_helper(viewer)? else {
            return Ok(json!({"enabled":false,"drives":[]}));
        };
        let mut rows = helper.scan()?;
        if viewer != Viewer::Owner {
            for row in rows.iter_mut().filter(|r| r.state == "new") {
                "owner_required".clone_into(&mut row.state);
                row.disk = None;
                row.stamp = None;
                row.prepare_as = None;
                row.ending = None;
            }
        }
        Ok(json!({"enabled":true,"drives":rows}))
    }

    pub(crate) fn prepare_drive(
        &self,
        viewer: Viewer,
        req: &ConnectionRequest,
    ) -> Result<Prepared> {
        let helper = self.drive_helper(viewer)?.ok_or(Fault("input"))?;
        if !digest(&req.disk) || !digest(&req.stamp) || !super::valid_label(&req.label) {
            return Err(Fault("input"));
        }
        if choice(&*self.connection()?)?.1 != req.revision {
            return Err(CHANGED);
        }
        let found = helper.scan()?.into_iter().any(|d| {
            d.state == "available"
                && d.disk.as_ref() == Some(&req.disk)
                && d.stamp.as_ref() == Some(&req.stamp)
        });
        if !found {
            return Err(Fault("drive_swapped"));
        }
        let id = {
            let db = self.connection()?;
            if choice(&db)?.1 != req.revision {
                return Err(CHANGED);
            }
            let locations = self.drives.locations()?;
            if locations.len() >= 32 {
                return Err(Fault("drive_limit"));
            }
            if locations
                .iter()
                .any(|(_, label)| label.to_lowercase() == req.label.to_lowercase())
            {
                return Err(Fault("drive_name"));
            }
            db.execute("INSERT OR IGNORE INTO recording_drives(disk,id) VALUES(?1,'drive_'||lower(hex(randomblob(16))))", [&req.disk])?;
            let (id, ready): (String, bool) = db.query_row(
                "SELECT id,label IS NOT NULL FROM recording_drives WHERE disk=?1",
                [&req.disk],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if ready || self.drives.entry(&id).is_some() {
                return Err(CHANGED);
            }
            id
        };
        let dir = helper.open(&id, &req.disk, Some(&req.stamp), None)?;
        let folder = self.drives.checked(dir, &id, true)?;
        folder.ensure_writable()?;
        let mut trial = File::from(
            rustix::fs::openat(
                &folder.dir,
                ".",
                rustix::fs::OFlags::TMPFILE
                    | rustix::fs::OFlags::EXCL
                    | rustix::fs::OFlags::WRONLY
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            )
            .map_err(|_| Fault("drive_write"))?,
        );
        trial
            .write_all(b"Argus")
            .and_then(|()| trial.sync_all())
            .map_err(|_| Fault("drive_write"))?;
        Ok(Prepared { id, folder })
    }

    pub(crate) fn select_drive(&self, req: &ConnectionRequest, prepared: Prepared) -> Result<()> {
        let helper = self.drives.helper.as_ref().ok_or(Fault("input"))?;
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        if tx.execute(
            "UPDATE recording_choice SET location=?1,revision=revision+1 WHERE id=1 AND managed=1 AND revision=?2",
            params![prepared.id,req.revision],
        )? != 1 || tx.execute(
            "UPDATE recording_drives SET label=?1 WHERE disk=?2 AND id=?3 AND label IS NULL",
            params![req.label, req.disk, prepared.id],
        )? != 1 {
            return Err(CHANGED);
        }
        if req.recommended {
            prepared.folder.apply_recommendation(&tx)?;
        }
        let mut current = helper.volumes()?;
        tx.commit()?;
        current.push(Volume {
            id: prepared.id,
            disk: req.disk.clone(),
            label: req.label.clone(),
            dir: Some(prepared.folder.dir),
            opening: false,
        });
        Ok(())
    }

    pub(crate) fn restore_plan(&self) -> Result<Restore> {
        let mut plan = Restore::default();
        if let Some(helper) = &self.drives.helper {
            let selected = choice(&*self.connection()?)?.0;
            for volume in helper.volumes()?.iter() {
                if Some(&volume.id) == selected.as_ref() {
                    plan.selected = Some(volume.id.clone());
                } else {
                    plan.others.push(volume.id.clone());
                }
            }
        }
        Ok(plan)
    }

    pub(crate) fn reopen_drive(&self, id: &str, startup: Option<&Restore>) -> Result<bool> {
        if startup.is_some_and(|plan| !plan.running()) {
            return Err(INTERRUPTED);
        }
        let helper = self.drives.helper.as_ref().ok_or(OFFLINE)?;
        if self.drives.folder(id).is_ok() {
            return Ok(choice(&*self.connection()?)?.0.as_deref() == Some(id));
        }
        let disk = {
            let mut all = helper.volumes()?;
            let volume = all.iter_mut().find(|v| v.id == id).ok_or(Fault("input"))?;
            if volume.opening {
                return Err(Fault("busy"));
            }
            volume.opening = true;
            volume.disk.clone()
        };
        let result = (|| -> Result<_> {
            let dir = helper.open(id, &disk, None, startup)?;
            let folder = self.drives.checked(dir, id, true)?;
            let db = self.connection()?;
            if folder.ensure_writable().is_ok() {
                Self::reclaim(&db, id, &folder)?;
            }
            Ok((folder.dir, choice(&db)?.0.as_deref() == Some(id)))
        })();
        let mut all = helper.volumes()?;
        let volume = all.iter_mut().find(|v| v.id == id).ok_or(OFFLINE)?;
        volume.opening = false;
        let (dir, selected) = result?;
        volume.dir = Some(dir);
        Ok(selected)
    }

    pub(crate) fn reconnect(&self, req: &super::Selection) -> Result<()> {
        let Some(id) = &req.id else { return Ok(()) };
        if !self.drives.assisted(id) || self.drives.folder(id).is_ok() {
            return Ok(());
        }
        if choice(&*self.connection()?)?.1 != req.revision {
            return Err(CHANGED);
        }
        self.reopen_drive(id, None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(audience: Audience) -> Result<Library> {
        let root = Path::new("/dev/null");
        let db = Connection::open_in_memory()?;
        db.execute_batch(super::super::super::SCHEMA)?;
        let mut drives = super::super::Drives {
            local: root.to_path_buf(),
            device: 0,
            entries: Some(Vec::new()),
            helper: Some(Helper::new(root, true, audience)),
        };
        drives.activate(&db)?;
        Ok(Library {
            drives,
            db: Mutex::new(db),
            _lock: File::open(root)?,
        })
    }

    #[test]
    fn hardware_access_uses_the_verified_viewer() -> Result<()> {
        let restricted = library(Audience::Owner)?;
        assert_eq!(
            restricted.drive_setup(Viewer::Member),
            Some(DriveAccess::Shared)
        );
        assert_eq!(
            restricted.available_drives(Viewer::Member),
            Err(Fault("drive_owner"))
        );
        assert_eq!(restricted.available_drives(Viewer::Owner), Err(UNAVAILABLE));
        let request = ConnectionRequest {
            disk: "a".repeat(64),
            stamp: "b".repeat(64),
            revision: 1,
            recommended: true,
            label: "Library".into(),
        };
        assert!(matches!(
            restricted.prepare_drive(Viewer::Member, &request),
            Err(Fault("drive_owner"))
        ));
        let open = library(Audience::Household)?;
        assert_eq!(open.drive_setup(Viewer::Owner), Some(DriveAccess::Owner));
        assert_eq!(
            open.drive_setup(Viewer::Member),
            Some(DriveAccess::Household)
        );
        assert_eq!(open.available_drives(Viewer::Member), Err(UNAVAILABLE));
        assert!(matches!(
            open.prepare_drive(Viewer::Member, &request),
            Err(UNAVAILABLE)
        ));
        assert_eq!(open.choices()?["locations"], json!([]));
        let target =
            json!({"disk":"a".repeat(64),"stamp":"b".repeat(64),"filesystem":"ext4","revision":1});
        let inspect = serde_json::from_value(target.clone()).map_err(|_| Fault("input"))?;
        assert_eq!(
            open.review_disk(Viewer::Member, inspect),
            Err(Fault("drive_owner"))
        );
        let command =
            serde_json::from_value(json!({"target":target, "review":"x", "confirmed":true}))
                .map_err(|_| Fault("input"))?;
        assert_eq!(
            open.format_disk(Viewer::Member, &command),
            Err(Fault("drive_owner"))
        );
        Ok(())
    }
}
