use super::{Fault, Result, random_id};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::{Zeroize, Zeroizing};

pub(super) const STORAGE: Fault = Fault("ring_storage");

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    pub(super) hardware: String,
    pub(super) refresh: String,
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.refresh.zeroize();
    }
}

pub(super) struct Vault(PathBuf);

impl Vault {
    pub(super) fn new(root: &Path) -> Self {
        Self(root.join("ring-access.v1.json"))
    }

    pub(super) fn load(&self) -> Result<Option<Saved>> {
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                    .bits()
                    .cast_signed(),
            )
            .open(&self.0)
        {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Ok(file) => file,
            Err(_) => return Err(STORAGE),
        };
        let meta = file.metadata().map_err(|_| STORAGE)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.mode() & 0o777 != 0o600
            || meta.uid() != rustix::process::getuid().as_raw()
            || meta.len() > 32768
        {
            return Err(STORAGE);
        }
        let mut data = Zeroizing::new(Vec::with_capacity(32768));
        (&mut file)
            .take(32769)
            .read_to_end(&mut data)
            .map_err(|_| STORAGE)?;
        let saved: Saved = serde_json::from_slice(&data).map_err(|_| STORAGE)?;
        if saved.refresh.is_empty()
            || saved.refresh.len() > 16384
            || saved.hardware.len() != 36
            || !saved
                .hardware
                .bytes()
                .all(|v| v.is_ascii_hexdigit() || v == b'-')
        {
            return Err(STORAGE);
        }
        Ok(Some(saved))
    }

    fn sync(&self) -> Result<()> {
        File::open(self.0.parent().ok_or(STORAGE)?)
            .and_then(|f| f.sync_all())
            .map_err(|_| STORAGE)
    }

    pub(super) fn replace(&self, old: Option<&Saved>, next: Option<&Saved>) -> Result<()> {
        let current = self.load()?;
        match (&current, old) {
            (None, None) => {}
            (Some(found), Some(known))
                if found.hardware == known.hardware && found.refresh == known.refresh => {}
            _ => return Err(STORAGE),
        }
        if let Some(saved) = next {
            let temp = self.0.with_extension(random_id()?);
            let data = Zeroizing::new(serde_json::to_vec(saved).map_err(|_| STORAGE)?);
            if data.len() > 32768 {
                return Err(STORAGE);
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)
                .map_err(|_| STORAGE)?;
            if file
                .write_all(&data)
                .and_then(|()| file.sync_all())
                .and_then(|()| fs::rename(&temp, &self.0))
                .is_err()
            {
                fs::remove_file(&temp).map_err(|_| STORAGE)?;
                return Err(STORAGE);
            }
            self.sync()?;
        } else if current.is_some() {
            fs::remove_file(&self.0).map_err(|_| STORAGE)?;
            self.sync()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn private_storage_rotates_and_forgets_only_its_own_file() -> Result<()> {
        let dir = std::env::temp_dir().join(random_id()?);
        fs::create_dir(&dir)?;
        let store = Vault::new(&dir);
        let a = Saved {
            hardware: random_id()?,
            refresh: random_id()?,
        };
        let b = Saved {
            hardware: a.hardware.clone(),
            refresh: random_id()?,
        };
        assert!(store.load()?.is_none());
        store.replace(None, Some(&a))?;
        assert_eq!(fs::metadata(&store.0)?.mode() & 0o777, 0o600);
        store.replace(Some(&a), Some(&b))?;
        assert_eq!(store.replace(Some(&a), None), Err(STORAGE));
        assert!(store.load()?.is_some_and(|v| v.refresh == b.refresh));
        fs::set_permissions(&store.0, fs::Permissions::from_mode(0o644))?;
        assert!(store.load().is_err());
        fs::set_permissions(&store.0, fs::Permissions::from_mode(0o600))?;
        store.replace(Some(&b), None)?;
        assert!(store.load()?.is_none());
        let other = dir.join("other");
        fs::write(&other, b"preserve")?;
        symlink(&other, &store.0)?;
        assert_eq!(store.replace(None, Some(&a)), Err(STORAGE));
        assert_eq!(fs::read(&other)?, b"preserve");
        fs::remove_file(&store.0)?;
        fs::remove_file(other)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}
