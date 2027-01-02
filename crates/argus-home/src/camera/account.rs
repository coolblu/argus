//! The sign-in steps shared by camera accounts.
use super::{Fault, Result};
use crate::access::Viewer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use zeroize::Zeroize;

pub(super) fn random_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| Fault("interrupted"))?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Login {
    pub(super) email: String,
    pub(super) password: String,
    #[serde(default)]
    pub(super) code: String,
    /// Letters read from a picture, for brands that ask.
    #[serde(default)]
    pub(super) answer: String,
    /// Where the account was opened, for brands that keep regions apart.
    #[serde(default)]
    pub(super) country: String,
    pub(super) remember: bool,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.email.zeroize();
        self.password.zeroize();
        self.code.zeroize();
    }
}

impl Login {
    pub(super) fn valid(&self) -> bool {
        self.email.len() <= 320
            && self.email.contains('@')
            && !self.email.chars().any(char::is_whitespace)
            && !self.password.is_empty()
            && self.password.len() <= 1024
            && (self.code.is_empty()
                || ((4..=10).contains(&self.code.len())
                    && self.code.bytes().all(|b| b.is_ascii_digit())))
            && self.answer.len() <= 16
            && self.answer.bytes().all(|b| b.is_ascii_alphanumeric())
            && (self.country.is_empty()
                || self.country.len() == 2 && self.country.bytes().all(|b| b.is_ascii_uppercase()))
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum Command {
    Connect { revision: String, login: Login },
    Cameras { revision: String },
    Disconnect { revision: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Phase {
    Off,
    Ready,
    Expired,
    Unavailable,
}

#[derive(Clone, Serialize)]
pub(super) struct Status {
    pub(super) revision: String,
    pub(super) remembered: bool,
    pub(super) phase: Phase,
}

/// How one brand words the refusals every account shares.
pub(super) struct Faults {
    pub(super) owner: Fault,
    pub(super) storage: Fault,
    pub(super) changed: Fault,
    pub(super) expired: Fault,
}

/// Who may use an account, and whether it is signed in.
pub(super) struct Gate {
    pub(super) status: watch::Sender<Status>,
    pub(super) enabled: bool,
    faults: Faults,
}

impl Gate {
    /// `saved` tells whether access was kept, or that it could not be read.
    pub(super) fn new(saved: Result<bool>, enabled: bool, faults: Faults) -> Self {
        let (revision, phase) = match (random_id(), saved) {
            (Ok(id), Ok(true)) => (id, Phase::Ready),
            (Ok(id), Ok(false)) => (id, Phase::Off),
            (id, _) => (id.unwrap_or_default(), Phase::Unavailable),
        };
        let status = Status {
            revision,
            remembered: saved == Ok(true),
            phase,
        };
        Self {
            status: watch::channel(status).0,
            enabled,
            faults,
        }
    }

    pub(super) fn overview(&self, viewer: Viewer) -> Value {
        if self.enabled && viewer == Viewer::Owner {
            json!(*self.status.borrow())
        } else {
            Value::Null
        }
    }

    pub(super) fn owner(&self, viewer: Viewer, revision: &str) -> Result<Status> {
        if viewer != Viewer::Owner || !self.enabled {
            return Err(self.faults.owner);
        }
        let current = self.status.borrow();
        if current.phase == Phase::Unavailable {
            return Err(self.faults.storage);
        }
        if current.revision != revision {
            return Err(self.faults.changed);
        }
        Ok(current.clone())
    }

    pub(super) fn connected(&self) -> Result<()> {
        if !self.enabled || self.status.borrow().phase != Phase::Ready {
            return Err(self.faults.expired);
        }
        Ok(())
    }

    /// Remember that the provider no longer accepts this sign-in.
    pub(super) fn checked<T>(&self, result: Result<T>) -> Result<T> {
        if matches!(&result, Err(e) if *e == self.faults.expired) {
            self.status.send_modify(|s| s.phase = Phase::Expired);
        }
        result
    }
}
