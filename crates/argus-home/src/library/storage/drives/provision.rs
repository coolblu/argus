use super::{CHANGED, Fault, Helper, Library, Result, UNAVAILABLE, Viewer, choice, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Read,
    time::{Duration, Instant},
};

const EXPIRED: Fault = Fault("drive_review");
const UNCERTAIN: Fault = Fault("drive_format_unknown");

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    disk: String,
    stamp: String,
    filesystem: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Confirmation {
    target: Target,
    review: String,
    confirmed: bool,
}

pub(super) struct PendingReview {
    target: Target,
    review: String,
    at: Instant,
}

impl Helper {
    fn prepare(&self, target: &Target, confirmed: bool) -> Result<()> {
        let mut data = json!({"action":"check", "disk":target.disk, "stamp":target.stamp, "filesystem":target.filesystem});
        if confirmed {
            data["action"] = json!("format");
            data["confirmed"] = Value::Bool(true);
        }
        let failure = if confirmed { UNCERTAIN } else { UNAVAILABLE };
        let mut stream = self.request(&data).map_err(|_| failure)?;
        let mut reply = [0];
        stream.read_exact(&mut reply).map_err(|_| failure)?;
        match reply[0] {
            b'+' => Ok(()),
            b'!' => Err(Fault("drive_not_empty")),
            b'-' => Err(Fault("drive_swapped")),
            _ => Err(failure),
        }
    }

    fn consume(&self, request: &Confirmation) -> Result<()> {
        if !request.confirmed {
            return Err(Fault("input"));
        }
        let mut pending = self.review.lock().map_err(|_| EXPIRED)?;
        let saved = pending.as_ref().ok_or(EXPIRED)?;
        if saved.review != request.review
            || saved.target != request.target
            || saved.at.elapsed() > Duration::from_secs(180)
        {
            return Err(EXPIRED);
        }
        *pending = None;
        Ok(())
    }
}

impl Library {
    fn format_helper(&self, viewer: Viewer) -> Result<&Helper> {
        if viewer != Viewer::Owner {
            return Err(Fault("drive_owner"));
        }
        self.drives.helper.as_ref().ok_or(Fault("input"))
    }

    fn check_disk(&self, helper: &Helper, target: &Target) -> Result<()> {
        if !digest(&target.disk)
            || !digest(&target.stamp)
            || !matches!(target.filesystem.as_str(), "ext4" | "xfs")
        {
            return Err(Fault("input"));
        }
        if choice(&*self.connection()?)?.1 != target.revision {
            return Err(CHANGED);
        }
        let found = helper.scan()?.into_iter().any(|drive| {
            drive.state == "new"
                && drive.partition == 0
                && drive.filesystem.is_empty()
                && drive.disk.as_ref() == Some(&target.disk)
                && drive.stamp.as_ref() == Some(&target.stamp)
                && drive.prepare_as.as_ref() == Some(&target.filesystem)
        });
        if !found {
            return Err(Fault("drive_swapped"));
        }
        if choice(&*self.connection()?)?.1 != target.revision {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(crate) fn review_disk(&self, viewer: Viewer, target: Target) -> Result<Value> {
        let helper = self.format_helper(viewer)?;
        *helper.review.lock().map_err(|_| EXPIRED)? = None;
        self.check_disk(helper, &target)?;
        helper.prepare(&target, false)?;
        let db = self.connection()?;
        if choice(&db)?.1 != target.revision {
            return Err(CHANGED);
        }
        let review: String = db.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
        let response = json!({"review":review});
        *helper.review.lock().map_err(|_| EXPIRED)? = Some(PendingReview {
            target,
            review,
            at: Instant::now(),
        });
        Ok(response)
    }

    pub(crate) fn format_disk(&self, viewer: Viewer, request: &Confirmation) -> Result<()> {
        let helper = self.format_helper(viewer)?;
        helper.consume(request)?;
        self.check_disk(helper, &request.target)?;
        helper.prepare(&request.target, true)
    }
}
