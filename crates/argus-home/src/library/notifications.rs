use super::{Connection, Fault, Library, OptionalExtension, Result, now, params};
use std::net::IpAddr;
use webpush::VapidKey;
use zeroize::Zeroizing;

#[derive(Clone)]
pub(crate) struct Device {
    pub(crate) record: String,
    pub(crate) peer: IpAddr,
    pub(crate) owner: u64,
    pub(crate) renewed: u64,
}

const FRESH_MS: u64 = 30 * 86400 * 1000;

fn read_key(db: &Connection) -> Result<Option<VapidKey>> {
    let value: Option<String> = db
        .query_row("SELECT material FROM alert_identity WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    value
        .map(|key| {
            Zeroizing::new(key)
                .parse()
                .map_err(|_| Fault("alert_identity"))
        })
        .transpose()
}

impl Library {
    pub(crate) fn alert_key(&self) -> Result<String> {
        let db = self.connection()?;
        if let Some(key) = read_key(&db)? {
            return Ok(key.public_key().to_owned());
        }
        let key = VapidKey::generate();
        let exported = Zeroizing::new(key.to_base64());
        db.execute(
            "INSERT INTO alert_identity(id,material) VALUES(1,?)",
            [exported.as_str()],
        )?;
        Ok(key.public_key().to_owned())
    }

    pub(crate) fn save_alert(&self, device: &Device) -> Result<()> {
        let sub = crate::push::subscription(&device.record)?;
        let mut guard = self.connection()?;
        let tx = guard.transaction()?;
        if read_key(&tx)?.is_none() {
            return Err(Fault("alert_identity"));
        }
        tx.execute(
            "DELETE FROM alert_devices WHERE renewed<?",
            [now().saturating_sub(FRESH_MS)],
        )?;
        let owner = device.owner.to_string();
        let peer = device.peer.to_string();
        let changed=tx.execute("UPDATE alert_devices SET record=?,peer=?,renewed=?,member=? WHERE endpoint=? AND (member=? OR record=?)",
            params![device.record,peer,device.renewed,owner,sub.endpoint,owner,device.record])?;
        if changed == 0 {
            let count: i64 =
                tx.query_row("SELECT count(*) FROM alert_devices", [], |r| r.get(0))?;
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM alert_devices WHERE endpoint=?)",
                [&sub.endpoint],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Fault("alert_device"));
            }
            if count >= 32 {
                return Err(Fault("alert_limit"));
            }
            tx.execute(
                "INSERT INTO alert_devices(endpoint,record,peer,member,renewed) VALUES(?,?,?,?,?)",
                params![sub.endpoint, device.record, peer, owner, device.renewed],
            )?;
        }
        Ok(tx.commit()?)
    }

    pub(crate) fn renew_alert(&self, d: &Device) -> Result<bool> {
        let db = self.connection()?;
        let member = d.owner.to_string();
        let peer = d.peer.to_string();
        let Some((ip, stamp)) = db
            .query_row(
                "SELECT peer,renewed FROM alert_devices WHERE member=? AND record=?",
                params![member, d.record],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)),
            )
            .optional()?
        else {
            return Ok(false);
        };
        let age = d.renewed.saturating_sub(stamp);
        if age > FRESH_MS {
            return Ok(false);
        }
        if peer != ip || age >= 86400 * 1000 {
            db.execute(
                "UPDATE alert_devices SET peer=?,renewed=? WHERE member=? AND record=?",
                params![peer, d.renewed, member, d.record],
            )?;
        }
        Ok(true)
    }

    pub(crate) fn remove_alert(&self, device: &Device) -> Result<()> {
        self.connection()?.execute(
            "DELETE FROM alert_devices WHERE member=? AND record=? AND (?=0 OR renewed=?)",
            params![
                device.owner.to_string(),
                device.record,
                device.renewed,
                device.renewed
            ],
        )?;
        Ok(())
    }

    pub(crate) fn alert_current(&self, d: &Device) -> Result<bool> {
        Ok(self.connection()?.query_row("SELECT EXISTS(SELECT 1 FROM alert_devices WHERE record=? AND member=? AND peer=? AND renewed=?)",params![d.record,d.owner.to_string(),d.peer.to_string(),d.renewed],|row|row.get(0))?)
    }

    pub(crate) fn alert_list(&self) -> Result<Option<(VapidKey, Vec<Device>)>> {
        let db = self.connection()?;
        if !db.query_row("SELECT EXISTS(SELECT 1 FROM alert_devices)", [], |row| {
            row.get::<_, bool>(0)
        })? {
            return Ok(None);
        }
        let key = read_key(&db)?.ok_or(Fault("alert_identity"))?;
        db.execute(
            "DELETE FROM alert_devices WHERE renewed<?",
            [now().saturating_sub(FRESH_MS)],
        )?;
        let mut query =
            db.prepare("SELECT record,peer,member,renewed FROM alert_devices LIMIT 32")?;
        let mut rows = query.query([])?;
        let mut devices = Vec::new();
        while let Some(row) = rows.next()? {
            devices.push(Device {
                record: row.get(0)?,
                peer: row
                    .get::<_, String>(1)?
                    .parse()
                    .map_err(|_| Fault("alert_device"))?,
                owner: row
                    .get::<_, String>(2)?
                    .parse()
                    .map_err(|_| Fault("alert_device"))?,
                renewed: row.get(3)?,
            });
        }
        Ok(Some((key, devices)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(index: u8) -> Device {
        let browser = webpush::UserAgent::generate();
        let sub = browser.subscription(format!("https://web.push.apple.com/sample{index}"));
        let record=serde_json::json!({"endpoint":sub.endpoint,"keys":{"p256dh":sub.keys.p256dh,"auth":sub.keys.auth}}).to_string();
        Device {
            record,
            peer: IpAddr::from([192, 0, 2, index]),
            owner: u64::from(index),
            renewed: now(),
        }
    }

    #[test]
    fn shared_browser_requires_an_explicit_opt_in_and_cancels_old_deliveries() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("argus-shared-{}-{}", std::process::id(), now()));
        fs::create_dir(&root)?;
        {
            let store = Library::open(&root, true)?;
            store.alert_key()?;
            let a = fixture(1);
            assert!(!store.renew_alert(&a)?);
            store.save_alert(&a)?;
            let queued = store
                .alert_list()?
                .ok_or(Fault("missing"))?
                .1
                .pop()
                .ok_or(Fault("missing"))?;
            let mut b = fixture(2);
            b.record.clone_from(&a.record);
            assert!(!store.renew_alert(&b)?);
            assert!(store.alert_current(&queued)?);
            let mut different = fixture(1);
            different.owner = b.owner;
            assert_eq!(store.save_alert(&different), Err(Fault("alert_device")));
            store.save_alert(&b)?;
            assert!(!store.alert_current(&queued)?);
            assert!(!store.renew_alert(&a)?);
            store.remove_alert(&queued)?;
            assert!(store.alert_current(&b)?);
            assert_eq!(store.alert_list()?.ok_or(Fault("missing"))?.1.len(), 1);
            let mut newer = b.clone();
            newer.renewed += 86400 * 1000;
            assert!(store.renew_alert(&newer)?);
            assert!(!store.alert_current(&b)?);
            assert!(store.alert_current(&newer)?);
            store.remove_alert(&newer)?;
            assert!(!store.renew_alert(&newer)?);
            assert!(store.alert_list()?.is_none());
            store.save_alert(&b)?;
            store
                .connection()?
                .execute("UPDATE alert_devices SET renewed=0", [])?;
            assert!(!store.renew_alert(&b)?);
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn registrations_are_private_per_device_and_expire_without_affecting_other_people() -> Result<()>
    {
        let root =
            std::env::temp_dir().join(format!("argus-alerts-{}-{}", std::process::id(), now()));
        fs::create_dir(&root)?;
        let mut a = fixture(1);
        let b = fixture(2);
        let identity = {
            let store = Library::open(&root, true)?;
            assert!(store.alert_list()?.is_none());
            assert_eq!(store.save_alert(&a), Err(Fault("alert_identity")));
            let identity = store.alert_key()?;
            store.save_alert(&a)?;
            store.save_alert(&b)?;
            let mut other = a.clone();
            other.owner = b.owner;
            other.renewed = 0;
            store.remove_alert(&other)?;
            assert!(store.alert_current(&a)?);
            assert!(!store.alert_current(&other)?);
            let old = a.clone();
            a.renewed += 1;
            store.save_alert(&a)?;
            store.remove_alert(&old)?;
            assert!(store.alert_current(&a)?);
            assert!(!store.alert_current(&old)?);
            assert_eq!(store.alert_list()?.ok_or(Fault("missing"))?.1.len(), 2);
            identity
        };
        {
            let store = Library::open(&root, true)?;
            let unchanged = store.alert_key()? == identity;
            assert!(unchanged);
            assert!(store.alert_current(&a)?);
            assert!(store.alert_current(&b)?);
            a.renewed = 0;
            store.remove_alert(&a)?;
            assert!(!store.alert_current(&a)?);
            let saved = store.alert_list()?.ok_or(Fault("missing"))?.1;
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0].owner, b.owner);
            store
                .connection()?
                .execute("UPDATE alert_devices SET renewed=0", [])?;
            assert!(store.alert_list()?.is_none_or(|items| items.1.is_empty()));
            assert!(!store.alert_current(&b)?);
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
