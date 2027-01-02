//! A read-only eufy account: which cameras are on it and how they connect.
//! Nothing here opens video or changes a camera, `HomeBase` or setting.
mod cipher;
mod provider;

#[cfg(test)]
mod fixture;

use super::{
    Fault, Result,
    account::{Command, Faults, Gate, Login, Phase, Status, random_id},
    vault::{Secret, Vault},
};
use crate::access::Viewer;
use provider::{Outcome, Proof, Web};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use zeroize::Zeroize;

const UNAVAILABLE: Fault = Fault("eufy_unavailable");
const EXPIRED: Fault = Fault("eufy_expired");
const CHANGED: Fault = Fault("eufy_changed");
const STORAGE: Fault = Fault("eufy_storage");
const FAULTS: Faults = Faults {
    owner: Fault("eufy_owner"),
    storage: STORAGE,
    changed: CHANGED,
    expired: EXPIRED,
};
const WINDOW: Duration = Duration::from_secs(300);
/// One sign-in can take a picture, a code and a mistake in each.
const ATTEMPTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Region {
    Us,
    Eu,
}

/// A conversation with eufy. Its token works only with this device and key.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    device: String,
    country: String,
    region: Region,
    ident: String,
    key: String,
    token: String,
    user: String,
}

impl Session {
    fn new(device: &str, country: &str) -> Self {
        Self {
            device: device.to_owned(),
            country: country.to_owned(),
            region: Region::Us,
            ident: String::new(),
            key: String::new(),
            token: String::new(),
            user: String::new(),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.key.zeroize();
        self.token.zeroize();
    }
}

impl Secret for Session {
    const FILE: &'static str = "eufy-access.v1.json";
    const STORAGE: Fault = STORAGE;
    fn valid(&self) -> bool {
        let hex = |v: &str| v.bytes().all(|b| b.is_ascii_hexdigit());
        self.device.len() == 16
            && hex(&self.device)
            && self.country.len() == 2
            && self.country.bytes().all(|b| b.is_ascii_uppercase())
            && self.ident.len() == 32
            && hex(&self.ident)
            && self.key.len() == 32
            && hex(&self.key)
            && [&self.token, &self.user]
                .iter()
                .all(|v| !v.is_empty() && v.len() <= 8192)
    }
}

#[derive(Debug, PartialEq, Serialize)]
struct Camera {
    name: String,
    model: Option<String>,
    kind: &'static str,
    battery: bool,
    /// The `HomeBase` it connects through, if it does not stand alone.
    hub: Option<String>,
}

/// eufy's numbers for what a device is. Most of them are cameras.
fn kind(number: u64) -> Option<&'static str> {
    match number {
        // HomeBases and recorders
        0 | 18 | 25 | 27 | 28 | 300 | 321
        // Sensors and keypads
        | 2 | 10 | 11 | 20..=22 | 120..=127
        // Locks and safes
        | 50..=58 | 140..=143 | 180 | 184 | 189 | 201 | 202 | 205..=207 | 209 | 210
        // Baby monitors and trackers
        | 80 | 83 | 157 | 159 | 161 | 162 => None,
        5 | 7 | 16 | 91 | 93..=96 | 203 => Some("doorbell"),
        _ => Some("camera"),
    }
}

fn cameras(records: &[Value]) -> Vec<Camera> {
    let text = |record: &Value, keys: &[&str]| {
        keys.iter()
            .find_map(|key| super::name(record[key].as_str()?).ok().map(str::to_owned))
    };
    let serial = |record: &Value| text(record, &["device_sn"]);
    let titles = ["device_name", "device_alias_name", "alias_name"];
    let reading = |record: &Value, number: u64| {
        let all = record["params"].as_array().into_iter().flatten();
        all.filter(|p| p["param_type"] == number)
            .map(|p| p["param_value"].clone())
            .next()
    };
    let mut seen = Vec::new();
    let mut result = Vec::<Camera>::new();
    for record in records {
        let peer = record["p2p_did"].as_str().is_some_and(|v| !v.is_empty());
        let security = match record["category"].as_str() {
            Some("") | None => peer,
            Some(category) => category == "eufy_security",
        };
        let Some(kind) = record["device_type"].as_u64().and_then(kind) else {
            continue;
        };
        let Some(id) = serial(record).filter(|id| security && !seen.contains(id)) else {
            continue;
        };
        // A camera in outdoor mode keeps its HomeBase but connects alone.
        let alone = reading(record, 6271).is_some_and(|v| v == "1" || v == 1);
        let hub = ["parent_sn", "station_sn"]
            .iter()
            .find_map(|key| text(record, &[key]))
            .filter(|hub| *hub != id && !alone)
            .map(|hub| {
                let home = records.iter().find(|r| serial(r).as_ref() == Some(&hub));
                home.and_then(|r| text(r, &titles))
                    .unwrap_or_else(|| "HomeBase".to_owned())
            });
        let number = result.len() + 1;
        result.push(Camera {
            name: text(record, &titles).unwrap_or_else(|| format!("eufy {number}")),
            model: text(record, &["device_model"]),
            kind,
            battery: reading(record, 1101).is_some(),
            hub,
        });
        seen.push(id);
        if result.len() == 128 {
            break;
        }
    }
    result
}

struct Account {
    session: Session,
    remember: bool,
    cameras: Vec<Camera>,
    partial: bool,
}

impl Account {
    fn new(session: Session, remember: bool) -> Self {
        Self {
            session,
            remember,
            cameras: Vec::new(),
            partial: true,
        }
    }
}

struct Challenge {
    email: [u8; 32],
    session: Session,
    /// The picture to answer, or nothing while eufy waits for a code.
    picture: Option<String>,
    start: Instant,
}

#[derive(Default)]
struct State {
    account: Option<Account>,
    challenge: Option<Challenge>,
    /// Kept between attempts, since each new device makes eufy more careful.
    device: Option<String>,
    attempts: VecDeque<Instant>,
}

impl State {
    fn admit(&mut self, login: &Login, now: Instant) -> Result<()> {
        if !login.valid() || login.country.is_empty() {
            return Err(Fault("input"));
        }
        if self.account.is_some() {
            return Err(CHANGED);
        }
        self.attempts
            .retain(|then| now.duration_since(*then) < WINDOW);
        if self.attempts.len() >= ATTEMPTS {
            return Err(Fault("eufy_wait"));
        }
        self.attempts.push_back(now);
        Ok(())
    }

    /// Continue the sign-in this answer belongs to.
    fn resume(&mut self, login: &Login, email: [u8; 32], now: Instant) -> Result<Challenge> {
        let code = !login.code.is_empty();
        self.challenge
            .take_if(|c| c.email == email && c.picture.is_none() == code)
            .filter(|c| now.duration_since(c.start) < WINDOW)
            .ok_or(CHANGED)
    }
}

pub(crate) struct Connection {
    vault: Vault<Session>,
    state: Mutex<State>,
    gate: Gate,
    web: Web,
}

impl Connection {
    pub(crate) fn new(root: &Path, lab: bool) -> Arc<Self> {
        let vault = Vault::new(root);
        let loaded = if lab { Ok(None) } else { vault.load() };
        let saved = loaded.as_ref().map(Option::is_some).map_err(|e| *e);
        let account = loaded.ok().flatten().map(|s| Account::new(s, true));
        Arc::new(Self {
            vault,
            state: Mutex::new(State {
                device: account.as_ref().map(|a| a.session.device.clone()),
                account,
                ..State::default()
            }),
            gate: Gate::new(saved, !lab, FAULTS),
            web: Web::default(),
        })
    }

    pub(crate) fn overview(&self, viewer: Viewer) -> Value {
        self.gate.overview(viewer)
    }

    async fn list(&self, account: &mut Account) -> Result<()> {
        let before = account.session.clone();
        let found = self.web.devices(&mut account.session).await;
        if account.remember && account.session != before {
            self.vault.replace(Some(&before), Some(&account.session))?;
        }
        let (records, partial) = found?;
        account.cameras = cameras(&records);
        account.partial = partial;
        Ok(())
    }

    async fn connect(&self, state: &mut State, login: Login, mut status: Status) -> Result<Value> {
        let now = Instant::now();
        state.admit(&login, now)?;
        let email: [u8; 32] = Sha256::digest(login.email.as_bytes()).into();
        let fresh = login.code.is_empty() && login.answer.is_empty();
        let mut challenge = if fresh {
            state.challenge = None;
            let device = match &state.device {
                Some(known) => known.clone(),
                None => random_id()?.replace('-', "")[..16].to_owned(),
            };
            state.device = Some(device.clone());
            Challenge {
                email,
                session: self.web.start(&device, &login.country).await?,
                picture: None,
                start: now,
            }
        } else {
            state.resume(&login, email, now)?
        };
        let proof = match &challenge.picture {
            Some(id) => Proof::Picture {
                id,
                answer: &login.answer,
            },
            None if fresh => Proof::None,
            None => Proof::Code(&login.code),
        };
        let session = &mut challenge.session;
        let outcome = self
            .web
            .sign_in(session, &login.email, &login.password, proof)
            .await;
        let outcome = match outcome {
            // A mistyped code can be corrected. A picture works only once.
            Err(e) if !login.code.is_empty() => {
                state.challenge = Some(challenge);
                return Err(e);
            }
            other => other?,
        };
        status.revision = random_id()?;
        let ask = match outcome {
            Outcome::Granted => None,
            Outcome::Code => {
                challenge.picture = None;
                Some(json!({"verify":true,"revision":status.revision}))
            }
            Outcome::Picture { id, image } => {
                let again = challenge.picture.replace(id).is_some();
                Some(json!({"picture":image,"again":again,"revision":status.revision}))
            }
        };
        if let Some(ask) = ask {
            state.challenge = Some(challenge);
            self.gate.status.send_replace(status);
            return Ok(ask);
        }
        if login.remember {
            self.vault.replace(None, Some(&challenge.session))?;
        }
        status.phase = Phase::Ready;
        status.remembered = login.remember;
        self.gate.status.send_replace(status);
        state.attempts.clear();
        let account = Account::new(challenge.session, login.remember);
        let account = state.account.insert(account);
        // The sign-in worked, so a list that fails can simply be asked again.
        match self.gate.checked(self.list(account).await) {
            Err(e) if e == EXPIRED || e == STORAGE => Err(e),
            _ => Ok(self.choices(state)),
        }
    }

    fn choices(&self, state: &State) -> Value {
        let account = state.account.as_ref();
        json!({
            "status": *self.gate.status.borrow(),
            "cameras": account.map(|a| &a.cameras),
            "partial": account.is_some_and(|a| a.partial),
        })
    }

    /// Runs to completion even if the browser leaves, so that access eufy
    /// already granted is never lost.
    pub(crate) async fn manage(
        self: &Arc<Self>,
        viewer: Viewer,
        command: Command,
    ) -> Result<Value> {
        let link = Arc::clone(self);
        tokio::spawn(async move { link.perform(viewer, command).await }).await?
    }

    async fn perform(&self, viewer: Viewer, command: Command) -> Result<Value> {
        let mut state = self.state.lock().await;
        match command {
            Command::Connect { revision, login } => {
                let status = self.gate.owner(viewer, &revision)?;
                self.connect(&mut state, login, status).await
            }
            Command::Cameras { revision } => {
                self.gate.owner(viewer, &revision)?;
                self.gate.connected()?;
                let account = state.account.as_mut().ok_or(EXPIRED)?;
                self.gate.checked(self.list(account).await)?;
                Ok(self.choices(&state))
            }
            Command::Disconnect { revision } => {
                let mut status = self.gate.owner(viewer, &revision)?;
                status.revision = random_id()?;
                if let Some(account) = &state.account
                    && account.remember
                {
                    self.vault.replace(Some(&account.session), None)?;
                }
                state.account = None;
                state.challenge = None;
                status.phase = Phase::Off;
                status.remembered = false;
                self.gate.status.send_replace(status.clone());
                Ok(json!({"status":status}))
            }
        }
    }
}
