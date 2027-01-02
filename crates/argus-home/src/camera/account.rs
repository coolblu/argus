//! The sign-in steps shared by camera accounts.
use super::{Fault, Result};
use serde::{Deserialize, Serialize};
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
