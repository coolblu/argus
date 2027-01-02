//! A read-only Vivint account: which cameras exist and where their local video
//! is. Nothing here arms, disarms, provisions or changes a panel or camera.
mod provider;

#[cfg(test)]
mod fixture;

use super::{
    Fault, Result,
    account::{Command, Login, Phase, Status, random_id},
    endpoint,
    vault::{Secret, Vault},
};
use crate::access::Viewer;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use provider::{Grant, Outcome, Visit, Web};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, watch};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

const UNAVAILABLE: Fault = Fault("vivint_unavailable");
const BLOCKED: Fault = Fault("vivint_blocked");
const EXPIRED: Fault = Fault("vivint_expired");
const OWNER: Fault = Fault("vivint_owner");
const CHANGED: Fault = Fault("vivint_changed");
const STORAGE: Fault = Fault("vivint_storage");
const MISSING: Fault = Fault("vivint_missing");
const REMOTE: Fault = Fault("vivint_remote");
const WINDOW: Duration = Duration::from_secs(300);
/// This model reports direct access that its link to the panel then prevents.
const PANEL_ONLY: &str = "alpha_cs6022_camera_device";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Saved {
    refresh: String,
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.refresh.zeroize();
    }
}

impl Secret for Saved {
    const FILE: &'static str = "vivint-access.v1.json";
    const STORAGE: Fault = STORAGE;
    fn valid(&self) -> bool {
        !self.refresh.is_empty() && self.refresh.len() <= 16384
    }
}

type Address = Zeroizing<String>;

/// A camera's local video, in the order to try it.
struct Camera {
    name: String,
    source: String,
    panel: u64,
    direct: Option<Address>,
    relayed: Option<String>,
}

fn with_credentials(raw: &str, username: &str, password: &str) -> Option<Address> {
    let mut url = Url::parse(raw).ok()?;
    let encoded = |v: &str| Zeroizing::new(utf8_percent_encode(v, NON_ALPHANUMERIC).to_string());
    url.set_username(&encoded(username)).ok()?;
    url.set_password(Some(&encoded(password))).ok()?;
    Some(Zeroizing::new(url.into()))
}

impl Camera {
    fn read(panel: u64, record: &Value, number: usize) -> Option<Self> {
        let kind = record["act"].as_str().or(record["t"].as_str())?;
        if !kind.ends_with("camera_device") {
            return None;
        }
        let id = record["_id"].as_u64()?;
        let port = &record["cap"];
        let direct = (record["cda"] == true && kind != PANEL_ONLY)
            .then(|| {
                let port = port.as_u64().or_else(|| port.as_str()?.parse().ok())?;
                let base = format!(
                    "rtsp://{}:{port}/{}",
                    record["caip"].as_str()?,
                    record["cdp"].as_str()?.trim_start_matches('/')
                );
                with_credentials(&base, record["un"].as_str()?, record["pswd"].as_str()?)
            })
            .flatten();
        let listed = &record["ciu"];
        Some(Self {
            name: record["n"]
                .as_str()
                .and_then(|n| super::name(n).ok())
                .map_or_else(|| format!("Vivint {number}"), str::to_owned),
            source: format!(
                "vivint:{:x}",
                Sha256::digest(format!("vivint:{panel}:{id}"))
            ),
            panel,
            direct,
            relayed: listed
                .as_str()
                .or(listed[0].as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
        })
    }
}

struct Account {
    saved: Saved,
    remember: bool,
    access: Zeroizing<String>,
    expires: Instant,
    cameras: Vec<Camera>,
    listed: Option<Instant>,
    panels: HashMap<u64, [Zeroizing<String>; 2]>,
}

impl Account {
    fn restore(saved: Saved) -> Self {
        Self {
            saved,
            remember: true,
            access: Zeroizing::default(),
            expires: Instant::now(),
            cameras: Vec::new(),
            listed: None,
            panels: HashMap::new(),
        }
    }

    fn install(&mut self, grant: &mut Grant) {
        let life = grant.expires_in.unwrap_or(600).clamp(60, 3600) - 45;
        self.expires = Instant::now() + Duration::from_secs(life);
        self.access = Zeroizing::new(std::mem::take(&mut grant.access_token));
    }

    fn camera(&self, source: &str) -> Option<&Camera> {
        self.cameras.iter().find(|c| c.source == source)
    }
}

struct Challenge {
    email: [u8; 32],
    visit: Visit,
    start: Instant,
}

#[derive(Default)]
struct State {
    account: Option<Account>,
    challenge: Option<Challenge>,
    attempts: VecDeque<Instant>,
}

impl State {
    fn admit(&mut self, login: &Login, now: Instant) -> Result<()> {
        if !login.valid() {
            return Err(Fault("input"));
        }
        if self.account.is_some() {
            return Err(CHANGED);
        }
        self.attempts
            .retain(|then| now.duration_since(*then) < WINDOW);
        if self.attempts.len() >= 5 {
            return Err(Fault("vivint_wait"));
        }
        self.attempts.push_back(now);
        Ok(())
    }
}

pub(crate) struct Connection {
    vault: Vault<Saved>,
    state: Mutex<State>,
    status: watch::Sender<Status>,
    enabled: bool,
    web: Web,
}

/// Where to read a camera, and whether its account is still linked.
pub(super) struct Routes {
    pub(super) addresses: Vec<Address>,
    pub(super) link: Link,
}

pub(super) struct Link(watch::Receiver<Status>);

impl Link {
    /// Resolves when the owner disconnects Vivint. Local video outlives an
    /// expired sign-in, so that alone never stops a recording.
    pub(super) async fn removed(&mut self) {
        let _ended = self.0.wait_for(|s| s.phase == Phase::Off).await;
    }
}

impl Connection {
    pub(crate) fn new(root: &Path, lab: bool) -> Arc<Self> {
        let vault = Vault::new(root);
        let loaded = if lab { Ok(None) } else { vault.load() };
        let revision = random_id();
        let remembered = matches!(loaded, Ok(Some(_)));
        let phase = match (&loaded, &revision) {
            (Ok(Some(_)), Ok(_)) => Phase::Ready,
            (Ok(None), Ok(_)) => Phase::Off,
            _ => Phase::Unavailable,
        };
        let status = Status {
            revision: revision.unwrap_or_default(),
            remembered,
            phase,
        };
        Arc::new(Self {
            vault,
            state: Mutex::new(State {
                account: loaded.ok().flatten().map(Account::restore),
                ..State::default()
            }),
            status: watch::channel(status).0,
            enabled: !lab,
            web: Web::default(),
        })
    }

    pub(crate) fn overview(&self, viewer: Viewer) -> Value {
        if self.enabled && viewer == Viewer::Owner {
            json!(*self.status.borrow())
        } else {
            Value::Null
        }
    }

    fn owner(&self, viewer: Viewer, revision: &str) -> Result<Status> {
        if viewer != Viewer::Owner || !self.enabled {
            return Err(OWNER);
        }
        let current = self.status.borrow();
        if current.phase == Phase::Unavailable {
            return Err(STORAGE);
        }
        if current.revision != revision {
            return Err(CHANGED);
        }
        Ok(current.clone())
    }

    pub(crate) fn selection<'s>(&self, viewer: Viewer, submitted: &'s str) -> Result<&'s str> {
        let (revision, source) = submitted.split_once('/').ok_or(CHANGED)?;
        let state = self.state.try_lock().map_err(|_| Fault("busy"))?;
        self.owner(viewer, revision)?;
        self.connected()?;
        let account = state.account.as_ref().ok_or(EXPIRED)?;
        account.camera(source).ok_or(MISSING)?;
        Ok(source)
    }

    /// An account is saved here, even if its sign-in has expired.
    pub(super) fn linked(&self) -> Result<()> {
        match self.status.borrow().phase {
            Phase::Ready | Phase::Expired if self.enabled => Ok(()),
            _ => Err(EXPIRED),
        }
    }

    fn connected(&self) -> Result<()> {
        if !self.enabled || self.status.borrow().phase != Phase::Ready {
            return Err(EXPIRED);
        }
        Ok(())
    }

    fn checked<T>(&self, result: Result<T>) -> Result<T> {
        if matches!(result, Err(EXPIRED)) {
            self.status.send_modify(|s| s.phase = Phase::Expired);
        }
        result
    }

    /// Each renewal key works once, so its replacement is stored before use.
    async fn renew(&self, account: &mut Account) -> Result<()> {
        let mut grant = self.web.renew(&account.saved.refresh).await?;
        account.install(&mut grant);
        if let Some(refresh) = grant.refresh_token.take() {
            let old = std::mem::replace(&mut account.saved, Saved { refresh });
            if account.remember && old != account.saved {
                self.vault.replace(Some(&old), Some(&account.saved))?;
            }
        }
        Ok(())
    }

    async fn read(&self, account: &mut Account, path: &str) -> Result<Value> {
        if Instant::now() < account.expires {
            match self.web.get(&account.access, path).await {
                Err(EXPIRED) => {}
                other => return other,
            }
        }
        self.renew(account).await?;
        self.web.get(&account.access, path).await
    }

    async fn list(&self, account: &mut Account) -> Result<()> {
        let profile = self.read(account, "authuser").await?;
        let homes = profile["u"]["system"].as_array().ok_or(UNAVAILABLE)?;
        let mut cameras = Vec::<Camera>::new();
        for home in homes.iter().take(8) {
            let panel = home["panid"].as_u64().ok_or(UNAVAILABLE)?;
            let path = format!("systems/{panel}?includerules=false");
            let detail = self.read(account, &path).await?;
            let partitions = detail["system"]["par"].as_array().ok_or(UNAVAILABLE)?;
            for record in partitions
                .iter()
                .filter_map(|p| p["d"].as_array())
                .flatten()
            {
                if let Some(camera) = Camera::read(panel, record, cameras.len() + 1)
                    && cameras.iter().all(|c| c.source != camera.source)
                {
                    cameras.push(camera);
                }
                if cameras.len() > 128 {
                    return Err(Fault("camera_limit"));
                }
            }
        }
        account.cameras = cameras;
        account.listed = Some(Instant::now());
        Ok(())
    }

    async fn connect(&self, state: &mut State, login: Login, mut status: Status) -> Result<Value> {
        let now = Instant::now();
        state.admit(&login, now)?;
        let email: [u8; 32] = Sha256::digest(login.email.as_bytes()).into();
        let mut grant = if login.code.is_empty() {
            state.challenge = None;
            match self.web.sign_in(&login.email, &login.password).await? {
                Outcome::Granted(grant) => grant,
                Outcome::Verify(visit) => {
                    state.challenge = Some(Challenge {
                        email,
                        visit,
                        start: now,
                    });
                    status.revision = random_id()?;
                    let response = json!({"verify":true,"revision":status.revision});
                    self.status.send_replace(status);
                    return Ok(response);
                }
            }
        } else {
            let challenge = state
                .challenge
                .as_mut()
                .filter(|c| c.email == email && now.duration_since(c.start) < WINDOW)
                .ok_or(CHANGED)?;
            self.web
                .verify(
                    &mut challenge.visit,
                    &login.email,
                    &login.password,
                    &login.code,
                )
                .await?
        };
        state.challenge = None;
        let refresh = grant.refresh_token.take().ok_or(UNAVAILABLE)?;
        let mut account = Account::restore(Saved { refresh });
        account.remember = false;
        account.install(&mut grant);
        self.list(&mut account).await?;
        status.revision = random_id()?;
        status.phase = Phase::Ready;
        status.remembered = login.remember;
        if login.remember {
            self.vault.replace(None, Some(&account.saved))?;
            account.remember = true;
        }
        state.account = Some(account);
        state.attempts.clear();
        self.status.send_replace(status);
        Ok(self.choices(state))
    }

    fn choices(&self, state: &State) -> Value {
        let cameras = state.account.iter().flat_map(|a| &a.cameras);
        json!({
            "status": *self.status.borrow(),
            "cameras": cameras
                .map(|c| json!({"name":c.name,"source":c.source}))
                .collect::<Vec<_>>(),
        })
    }

    /// Runs to completion even if the browser leaves, so that a renewed key
    /// that Vivint already accepted is never lost.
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
                let status = self.owner(viewer, &revision)?;
                self.connect(&mut state, login, status).await
            }
            Command::Cameras { revision } => {
                self.owner(viewer, &revision)?;
                self.connected()?;
                let account = state.account.as_mut().ok_or(EXPIRED)?;
                self.checked(self.list(account).await)?;
                Ok(self.choices(&state))
            }
            Command::Disconnect { revision } => {
                let mut status = self.owner(viewer, &revision)?;
                status.revision = random_id()?;
                if let Some(account) = &state.account
                    && account.remember
                {
                    self.vault.replace(Some(&account.saved), None)?;
                }
                state.account = None;
                state.challenge = None;
                status.phase = Phase::Off;
                status.remembered = false;
                self.status.send_replace(status.clone());
                Ok(json!({"status":status}))
            }
        }
    }

    pub(super) async fn routes(self: &Arc<Self>, source: &str) -> Result<Routes> {
        let (link, source) = (Arc::clone(self), source.to_owned());
        tokio::spawn(async move { link.locate(&source).await }).await?
    }

    async fn locate(&self, source: &str) -> Result<Routes> {
        let mut state = self.state.lock().await;
        self.linked()?;
        let account = state.account.as_mut().ok_or(EXPIRED)?;
        let known = account.camera(source).is_some();
        if !known || account.listed.is_none_or(|at| at.elapsed() >= WINDOW) {
            let listing = match self.connected() {
                Ok(()) => self.checked(self.list(account).await),
                expired => expired,
            };
            // The camera is local. Its last address can still work while
            // Vivint is unreachable or waiting for another sign-in.
            if !known || account.camera(source).is_none() {
                listing?;
            }
        }
        let camera = account.camera(source).ok_or(MISSING)?;
        let (panel, relayed) = (camera.panel, camera.relayed.clone());
        let mut addresses = camera.direct.iter().cloned().collect::<Vec<_>>();
        if let Some(raw) = relayed {
            match self.checked(self.credentials(account, panel).await) {
                Ok([username, password]) => {
                    addresses.extend(with_credentials(&raw, &username, &password));
                }
                Err(e) if addresses.is_empty() => return Err(e),
                Err(_) => {}
            }
        }
        addresses.retain(|raw| endpoint(raw, false).is_ok());
        if addresses.is_empty() {
            return Err(REMOTE);
        }
        Ok(Routes {
            addresses,
            link: Link(self.status.subscribe()),
        })
    }

    async fn credentials(
        &self,
        account: &mut Account,
        panel: u64,
    ) -> Result<[Zeroizing<String>; 2]> {
        let fresh = match self.connected() {
            Ok(()) => self.read(account, &format!("panel-login/{panel}")).await,
            Err(expired) => Err(expired),
        };
        match (fresh, account.panels.get(&panel)) {
            (Ok(reply), _) => {
                let text = |key: &str| {
                    let value = reply[key].as_str().filter(|v| !v.is_empty());
                    value
                        .map(|v| Zeroizing::new(v.to_owned()))
                        .ok_or(UNAVAILABLE)
                };
                let pair = [text("n")?, text("pswd")?];
                account.panels.insert(panel, pair.clone());
                Ok(pair)
            }
            (Err(_), Some(known)) => Ok(known.clone()),
            (Err(e), _) => Err(e),
        }
    }
}
