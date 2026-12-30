use super::{Connection, Fault, Library, Result, params, unique};
use crate::camera;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const INPUT: Fault = Fault("device");

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Profile {
    name: String,
    kind: String,
    brand: String,
    model: String,
    code: String,
    confirmed: bool,
    hardware: String,
    firmware: String,
    analytics: String,
    signal_pct: Option<u8>,
    rssi_dbm: Option<i16>,
    last_seen: String,
    power: String,
    power_level: Option<u8>,
    plan: String,
    storage: String,
    events: String,
    continuous: String,
    updates: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Registration {
    device: Profile,
    camera: Option<i64>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Link {
    Existing { id: i64, revision: i64 },
    New(Box<Profile>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    revision: i64,
    device: Profile,
    camera: Option<i64>,
}

fn date(raw: &str) -> bool {
    if raw.is_empty() {
        return true;
    }
    let parts = raw.split('-').collect::<Vec<_>>();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 2
        || parts[2].len() != 2
        || parts.iter().any(|s| !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let year = parts[0].parse::<u32>().unwrap_or(0);
    let month = parts[1].parse::<u32>().unwrap_or(0);
    let day = parts[2].parse::<u32>().unwrap_or(0);
    let days = match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        1..=12 => 31,
        _ => 0,
    };
    (1970..=2200).contains(&year) && (1..=days).contains(&day)
}

impl Profile {
    fn video(&self) -> bool {
        matches!(self.kind.as_str(), "camera" | "doorbell")
    }
    fn encoded(&self) -> Result<String> {
        let text = [
            &self.name,
            &self.model,
            &self.code,
            &self.hardware,
            &self.firmware,
            &self.analytics,
        ];
        if self.name.is_empty()
            || text.iter().any(|s| {
                !s.is_empty()
                    && (camera::name(s).ok() != Some(s.as_str())
                        || s.contains("://")
                        || s.contains('@'))
            })
            || !matches!(
                self.brand.as_str(),
                "eufy" | "vivint" | "ring" | "nest" | "other"
            )
            || !self.video()
                && !matches!(
                    self.kind.as_str(),
                    "hub" | "contact" | "motion" | "glass" | "other"
                )
            || !matches!(self.power.as_str(), "" | "solar" | "battery" | "wired")
            || !matches!(
                self.plan.as_str(),
                "" | "none" | "monitoring" | "subscription"
            )
            || !matches!(
                self.storage.as_str(),
                "" | "camera" | "hub" | "cloud" | "external"
            )
            || [&self.events, &self.continuous, &self.updates]
                .iter()
                .any(|v| !matches!(v.as_str(), "" | "yes" | "no"))
            || !date(&self.last_seen)
            || self.signal_pct.is_some_and(|n| n > 100)
            || self.rssi_dbm.is_some_and(|n| !(-150..=0).contains(&n))
            || self.signal_pct.is_some() && self.rssi_dbm.is_some()
        {
            return Err(INPUT);
        }
        serde_json::to_string(self).map_err(|_| INPUT)
    }
}

impl Library {
    pub(crate) fn devices(&self) -> Result<Vec<Value>> {
        let db = self.connection()?;
        let mut query = db.prepare("SELECT id,revision,camera,profile FROM devices ORDER BY id")?;
        let mut rows = query.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let profile: Profile =
                serde_json::from_str(&row.get::<_, String>(3)?).map_err(|_| Fault("storage"))?;
            result.push(
                json!({"id":row.get::<_,i64>(0)?,"revision":row.get::<_,i64>(1)?,
                "camera":row.get::<_,Option<i64>>(2)?,"device":profile}),
            );
        }
        Ok(result)
    }

    pub(crate) fn register(&self, input: &Registration) -> Result<i64> {
        let db = self.connection()?;
        input.device.insert(&db, input.camera)
    }

    pub(crate) fn edit_device(&self, id: i64, edit: &Edit) -> Result<()> {
        let data = edit.device.encoded()?;
        let db = self.connection()?;
        edit.device.check_camera(&db, edit.camera)?;
        let changes = db
            .execute(
                "UPDATE devices SET label=?,profile=?,camera=?,revision=revision+1
                 WHERE id=? AND revision=?",
                params![edit.device.name, data, edit.camera, id, edit.revision],
            )
            .map_err(unique)?;
        if changes != 1 {
            return Err(Fault("device_changed"));
        }
        Ok(())
    }

    pub(crate) fn remove_device(&self, id: i64, revision: i64) -> Result<()> {
        if self.connection()?.execute(
            "DELETE FROM devices WHERE id=? AND revision=?",
            params![id, revision],
        )? != 1
        {
            return Err(Fault("device_changed"));
        }
        Ok(())
    }

    pub(super) fn rename_device(db: &Connection, camera: i64, name: &str) -> Result<()> {
        let data: Option<String> = db
            .query_row(
                "SELECT profile FROM devices WHERE camera=? AND label!=? COLLATE BINARY",
                params![camera, name],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(data) = data {
            let mut profile: Profile = serde_json::from_str(&data).map_err(|_| Fault("storage"))?;
            name.clone_into(&mut profile.name);
            db.execute(
                "UPDATE devices SET label=?,profile=?,revision=revision+1 WHERE camera=?",
                params![name, profile.encoded()?, camera],
            )
            .map_err(unique)?;
        }
        Ok(())
    }
}

impl Profile {
    fn check_camera(&self, db: &Connection, camera: Option<i64>) -> Result<()> {
        if let Some(id) = camera {
            let matches = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM cameras WHERE id=? AND brand=? AND name=? COLLATE BINARY)",
                params![id, self.brand, self.name],
                |row| row.get::<_, bool>(0),
            )?;
            if !self.video() || !matches {
                return Err(INPUT);
            }
        }
        Ok(())
    }
    fn insert(&self, db: &Connection, camera: Option<i64>) -> Result<i64> {
        if db.query_row("SELECT count(*) FROM devices", [], |r| r.get::<_, usize>(0))? >= 128 {
            return Err(Fault("device_limit"));
        }
        self.check_camera(db, camera)?;
        db.execute(
            "INSERT INTO devices(label,profile,camera) VALUES(?,?,?)",
            params![self.name, self.encoded()?, camera],
        )
        .map_err(unique)?;
        Ok(db.last_insert_rowid())
    }
}

impl Link {
    pub(super) fn attach(&self, db: &Connection, camera: i64, name: &str) -> Result<()> {
        match self {
            Self::New(profile) => {
                profile.insert(db, Some(camera))?;
            }
            Self::Existing { id, revision } => {
                let data: String = db
                    .query_row(
                        "SELECT profile FROM devices WHERE id=? AND revision=? AND camera IS NULL",
                        params![id, revision],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or(Fault("device_changed"))?;
                let mut profile: Profile =
                    serde_json::from_str(&data).map_err(|_| Fault("storage"))?;
                name.clone_into(&mut profile.name);
                profile.check_camera(db, Some(camera))?;
                db.execute(
                    "UPDATE devices SET label=?,profile=?,camera=?,revision=revision+1 WHERE id=?",
                    params![name, profile.encoded()?, camera, id],
                )
                .map_err(unique)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reported_dates_are_valid_calendar_days() {
        for input in ["", "2024-02-29", "2026-02-28", "2000-02-29"] {
            assert!(date(input));
        }
        for input in [
            "2025-02-29",
            "2026-04-31",
            "2026-00-11",
            "2100-02-29",
            "2026-13-00",
            "today",
        ] {
            assert!(!date(input));
        }
    }
}
