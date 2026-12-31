mod frames;
mod peer;
mod provider;
mod signal;
mod vault;

use super::{Fault, Result};
use crate::access::Viewer;
use provider::{Api, Authorization, Devices, Grant};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, watch};
use vault::{STORAGE, Saved, Vault};
use zeroize::{Zeroize, Zeroizing};

const UNAVAILABLE: Fault = Fault("ring_unavailable");
const BLOCKED: Fault = Fault("ring_blocked");
const EXPIRED: Fault = Fault("ring_expired");
const OWNER: Fault = Fault("ring_owner");
const CHANGED: Fault = Fault("ring_changed");

fn random_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| UNAVAILABLE)?;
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

#[derive(Serialize)]
struct Choice {
    name: String,
    source: String,
    #[serde(skip)]
    camera: u64,
}

fn inventory(devices: Devices) -> Result<Vec<Choice>> {
    let mut result = Vec::<Choice>::new();
    for device in devices
        .doorbots
        .into_iter()
        .chain(devices.authorized_doorbots)
        .chain(devices.stickup_cams)
        .chain(devices.additional.into_iter().flatten())
    {
        if device.id == 0 || result.iter().any(|c| c.camera == device.id) {
            continue;
        }
        if result.len() >= 128 {
            return Err(Fault("camera_limit"));
        }
        let name = device
            .description
            .as_deref()
            .and_then(|n| super::name(n).ok())
            .map_or_else(|| format!("Ring {}", result.len() + 1), str::to_owned);
        let digest = Sha256::digest(format!("ring:{}", device.id));
        result.push(Choice {
            name,
            source: format!("ring:{digest:x}"),
            camera: device.id,
        });
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Login {
    email: String,
    password: String,
    #[serde(default)]
    code: String,
    remember: bool,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.email.zeroize();
        self.password.zeroize();
        self.code.zeroize();
    }
}

impl Login {
    fn valid(&self) -> bool {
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

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Off,
    Ready,
    Expired,
    Unavailable,
}

#[derive(Clone, Serialize)]
struct Status {
    revision: String,
    remembered: bool,
    phase: Phase,
}

pub(crate) struct Connection {
    vault: Vault,
    state: Mutex<State>,
    status: watch::Sender<Status>,
    enabled: bool,
}

struct Account {
    saved: Saved,
    remember: bool,
    access: Zeroizing<String>,
    expires: Instant,
    cameras: Vec<Choice>,
    partial: bool,
    listed: Option<Instant>,
}

struct Challenge {
    email: [u8; 32],
    hardware: String,
    start: Instant,
}

#[derive(Default)]
struct State {
    account: Option<Account>,
    challenge: Option<Challenge>,
    attempts: VecDeque<Instant>,
}

impl Account {
    fn restore(saved: Saved) -> Self {
        Self {
            saved,
            remember: true,
            access: Zeroizing::default(),
            expires: Instant::now(),
            cameras: Vec::new(),
            partial: false,
            listed: None,
        }
    }
    fn api(&self) -> Api<'_> {
        Api {
            hardware: &self.saved.hardware,
            access: &self.access,
        }
    }
    fn install(&mut self, grant: &mut Grant) {
        self.expires =
            Instant::now() + Duration::from_secs(grant.expires_in.min(3600).saturating_sub(45));
        self.access = Zeroizing::new(std::mem::take(&mut grant.access_token));
        self.listed = None;
        self.cameras.clear();
    }
    async fn ready(&mut self, vault: &Vault, force: bool) -> Result<()> {
        if Instant::now() >= self.expires {
            let mut grant = provider::authorize(
                &self.saved.hardware,
                Authorization::Renew(&self.saved.refresh),
            )
            .await?;
            if let Some(refresh) = grant.refresh_token.take() {
                let revised = Saved {
                    hardware: self.saved.hardware.clone(),
                    refresh,
                };
                if self.remember {
                    vault.replace(Some(&self.saved), Some(&revised))?;
                }
                self.saved = revised;
            }
            self.install(&mut grant);
        }
        if self.listed.is_none() {
            self.api().register().await?;
        }
        if force
            || self
                .listed
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(300))
        {
            self.cameras.clear();
            self.listed = None;
            self.partial = true;
            let devices = self.api().list().await?;
            let partial = devices.additional.is_none();
            self.cameras = inventory(devices)?;
            self.partial = partial;
            self.listed = Some(Instant::now());
        }
        Ok(())
    }

    fn camera(&self, source: &str) -> Result<u64> {
        self.cameras
            .iter()
            .find(|c| c.source == source)
            .map(|c| c.camera)
            .ok_or(if self.partial {
                UNAVAILABLE
            } else {
                Fault("ring_missing")
            })
    }
}

impl State {
    fn begin(&mut self, login: &Login, now: Instant) -> Result<String> {
        if !login.valid() {
            return Err(Fault("input"));
        }
        if self.account.is_some() {
            return Err(CHANGED);
        }
        self.attempts
            .retain(|then| now.duration_since(*then) < Duration::from_secs(300));
        if self.attempts.len() >= 5 {
            return Err(Fault("ring_wait"));
        }
        let email = Sha256::digest(login.email.as_bytes()).into();
        if login.code.is_empty() {
            self.challenge = Some(Challenge {
                email,
                hardware: random_id()?,
                start: now,
            });
        }
        let c = self
            .challenge
            .as_ref()
            .filter(|c| c.email == email && now.duration_since(c.start) < Duration::from_secs(300))
            .ok_or(CHANGED)?;
        self.attempts.push_back(now);
        Ok(c.hardware.clone())
    }
}

impl Connection {
    pub(crate) fn new(root: &Path, lab: bool) -> Self {
        let vault = Vault::new(root);
        let loaded = if lab { Ok(None) } else { vault.load() };
        let revision = random_id();
        let status = Status {
            remembered: matches!(loaded, Ok(Some(_))),
            phase: if loaded.is_err() || revision.is_err() {
                Phase::Unavailable
            } else if matches!(loaded, Ok(Some(_))) {
                Phase::Ready
            } else {
                Phase::Off
            },
            revision: revision.unwrap_or_default(),
        };
        let account = loaded.ok().flatten().map(Account::restore);
        Self {
            vault,
            state: Mutex::new(State {
                account,
                ..State::default()
            }),
            status: watch::channel(status).0,
            enabled: !lab,
        }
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
        let status = self.owner(viewer, revision)?;
        if status.phase != Phase::Ready {
            return Err(EXPIRED);
        }
        state.account.as_ref().ok_or(EXPIRED)?.camera(source)?;
        Ok(source)
    }

    pub(crate) fn connected(&self) -> Result<()> {
        let status = self.status.borrow();
        if !self.enabled || status.phase != Phase::Ready {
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

    async fn connect(&self, state: &mut State, login: Login, mut status: Status) -> Result<Value> {
        let hardware = state.begin(&login, Instant::now())?;
        let remember = login.remember;
        let result = provider::authorize(
            &hardware,
            Authorization::Login {
                email: &login.email,
                password: &login.password,
                code: &login.code,
            },
        )
        .await;
        drop(login);
        let mut grant = match result {
            Err(Fault("ring_verify")) => {
                status.revision = random_id()?;
                let response = json!({"verify":true,"revision":status.revision});
                self.status.send_replace(status);
                return Ok(response);
            }
            other => other?,
        };
        state.challenge = None;
        let refresh = grant.refresh_token.take().ok_or(UNAVAILABLE)?;
        let mut account = Account::restore(Saved { hardware, refresh });
        account.remember = remember;
        account.install(&mut grant);
        account.ready(&self.vault, true).await?;
        status.revision = random_id()?;
        status.phase = Phase::Ready;
        status.remembered = remember;

        if remember {
            self.vault.replace(None, Some(&account.saved))?;
        }
        state.account = Some(account);
        state.attempts.clear();
        self.status.send_replace(status);
        Ok(self.choices(state))
    }

    fn choices(&self, state: &State) -> Value {
        let status = self.status.borrow();
        json!({
            "status": *status,
            "cameras": state.account.as_ref().map(|a| &a.cameras),
            "partial": state.account.as_ref().is_some_and(|a| a.partial)
        })
    }

    pub(crate) async fn manage(&self, viewer: Viewer, command: Command) -> Result<Value> {
        let mut state = self.state.try_lock().map_err(|_| Fault("busy"))?;
        match command {
            Command::Connect { revision, login } => {
                let status = self.owner(viewer, &revision)?;
                self.connect(&mut state, login, status).await
            }
            Command::Cameras { revision } => {
                self.owner(viewer, &revision)?;
                self.connected()?;
                let account = state.account.as_mut().ok_or(EXPIRED)?;
                self.checked(account.ready(&self.vault, true).await)?;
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

    async fn ticket(
        &self,
        source: &str,
    ) -> Result<(u64, Zeroizing<String>, watch::Receiver<Status>)> {
        let mut state = self.state.try_lock().map_err(|_| Fault("busy"))?;
        self.connected()?;
        let account = state.account.as_mut().ok_or(EXPIRED)?;
        self.checked(account.ready(&self.vault, false).await)?;
        let id = account.camera(source)?;
        let request = observe::start("ring_ticket");
        let ticket = self.checked(request.result(account.api().ticket().await))?;
        Ok((id, ticket, self.status.subscribe()))
    }
}

use super::{Pending, STREAM, live, mpsc};
use crate::observe;
use frames::{Step, Video};
use signal::Call;
use tokio::time::{timeout, timeout_at};

impl Connection {
    async fn open(
        &self,
        source: &str,
        sound: bool,
        duplex: bool,
    ) -> Result<(Call, watch::Receiver<Status>)> {
        let (camera, ticket, mut linked) = self.ticket(source).await?;
        tokio::select! {
            biased;
            _=linked.changed()=>Err(EXPIRED),
            call=Call::open(camera,ticket,sound,duplex)=>Ok((call?,linked)),
        }
    }

    pub(super) async fn receive(
        &self,
        source: &str,
        limit: Duration,
        mut stop: watch::Receiver<bool>,
        tx: mpsc::Sender<Pending>,
        preview: bool,
        feed: Option<live::Feed>,
    ) -> Result<()> {
        let meter = observe::start("connect");
        let (mut call, mut linked) = tokio::select! {
            biased;
            _=stop.wait_for(|value|*value)=>return Ok(()),
            result=timeout(Duration::from_secs(24),self.open(source,!preview,feed.is_some()))=>meter.result(result.unwrap_or(Err(Fault("timeout"))))?,
        };
        let mut video = Video::default();
        let result = tokio::select! {
            biased;
            _=linked.changed()=>Err(EXPIRED),
            _=stop.changed()=>video.finish(&tx),
            ()=tokio::time::sleep(limit)=>video.finish(&tx),
            result=stream(&mut call,&mut video,&tx,preview,feed)=>result,
        };
        drop(tx);
        let closed = call.close().await;
        result.and(closed)
    }
}

async fn stream(
    call: &mut Call,
    video: &mut Video,
    tx: &mpsc::Sender<Pending>,
    preview: bool,
    feed: Option<live::Feed>,
) -> Result<()> {
    let mut live = feed.clone().map(live::Stream::new);
    let mut first = Some(observe::start("first_keyframe"));
    let mut ping = tokio::time::interval(Duration::from_secs(5));
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = vec![0u8; 65536];
    let mut deadline = tokio::time::Instant::now() + Duration::from_secs(18);
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(Fault("timeout"));
        }
        let next = if let Some(frame) = video.ready(Instant::now()) {
            peer::Next::Video(frame)
        } else {
            let next = call.peer.poll()?;
            if !preview && let peer::Next::Video(frame) = next {
                video.hold(frame)?;
                continue;
            }
            next
        };
        match next {
            peer::Next::Wait(wake) => {
                let wake = if let Some(feed) = &feed {
                    call.voice(feed, wake).await?
                } else {
                    wake
                };
                timeout_at(deadline, call.advance(wake, &mut buf, &mut ping))
                    .await
                    .map_err(|_| Fault("timeout"))??;
            }
            peer::Next::Send(t) => {
                timeout_at(deadline, call.udp.send_to(&t.contents, t.destination))
                    .await
                    .map_err(|_| Fault("timeout"))?
                    .map_err(|_| peer::failure("send"))?;
            }
            peer::Next::Audio(packet) => {
                if !preview && let Err(error) = video.group.audio.packet(packet.stamp, &packet.data)
                {
                    observe::incident("ring_audio", error.0, None);
                } else if let Some(output) = &mut live
                    && let Err(error) = output.audio.packet(packet.stamp, &packet.data)
                {
                    observe::incident("live_audio", error.0, None);
                }
            }
            peer::Next::Video(frame) => {
                let step = video.process(&frame, preview, tx);
                if !preview && matches!(step, Err(Fault("loss")) | Ok(Step::Recovered)) {
                    observe::incident("ring_peer", "loss", None);
                    if let Some(output) = &mut live {
                        output.reset();
                    }
                    if step.is_err() {
                        call.peer.request_picture();
                        continue;
                    }
                }
                match step? {
                    Step::Waiting => {}
                    Step::Frame | Step::Recovered => {
                        if let Some(output) = &mut live {
                            output.audio.video(frame.stamp);
                            let group = &video.group;
                            if let Err(error) = output.picture(
                                group.frames.last().ok_or(STREAM)?,
                                group.format.as_ref().ok_or(STREAM)?,
                            ) {
                                observe::incident("live_pack", error.0, None);
                                output.reset();
                            }
                        }
                        if let Some(watch) = first.take() {
                            watch.end(None, 0);
                        }
                        deadline = tokio::time::Instant::now() + Duration::from_secs(12);
                    }
                    Step::Preview => return Ok(()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_devices() -> Result<Vec<Choice>> {
        let devices=serde_json::from_value(json!({
            "doorbots":[{"id":71040,"description":" Front "},{"id":0,"description":"Invalid"}],
            "authorized_doorbots":[{"id":71040,"description":"Duplicate"},{"id":98702,"description":"Side"}],
            "stickup_cams":[{"id":55500,"description":"\u{202e}bad"}],
            "chimes":[{"id":10000,"description":"Chime"}],
            "other":[{"id":20000,"description":"Alarm"}]
        })).map_err(|_|Fault("input"))?;
        inventory(devices)
    }

    #[tokio::test]
    async fn damaged_access_stays_untouched_until_an_administrator_moves_it_aside() -> Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = std::env::temp_dir().join(random_id()?);
        let data = dir.join("data");
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        fs::create_dir(&data)?;
        let path = data.join("ring-access.v1.json");
        let quarantine = dir.join("quarantine");
        fs::write(&path, b"{")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let link = Connection::new(&data, false);
        assert_eq!(link.overview(Viewer::Owner)["phase"], "unavailable");
        let revision = link.status.borrow().revision.clone();
        assert_eq!(
            link.manage(Viewer::Owner, Command::Disconnect { revision })
                .await,
            Err(STORAGE)
        );
        drop(link);
        assert_eq!(fs::read(&path)?, b"{");
        fs::rename(&path, &quarantine)?;
        let link = Connection::new(&data, false);
        assert_eq!(link.overview(Viewer::Owner)["phase"], "off");
        let revision = link.status.borrow().revision.clone();
        assert!(link.owner(Viewer::Owner, &revision).is_ok());
        assert_eq!(fs::read(&quarantine)?, b"{");
        fs::remove_file(quarantine)?;
        fs::remove_dir(data)?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn offers_only_supported_cameras_and_no_vendor_identifiers() -> Result<()> {
        let items = sample_devices()?;
        let public = json!(items);
        assert_eq!(
            items.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["Front", "Side", "Ring 3"]
        );
        assert_eq!(items[1].camera, 98702);
        assert_ne!(items[0].source, items[1].source);
        assert_eq!(public[0].as_object().map(serde_json::Map::len), Some(2));
        assert!(public[0].get("camera").is_none() && public[0].get("id").is_none());
        assert_eq!(items[1].source.len(), 69);
        Ok(())
    }

    #[tokio::test]
    async fn only_owner_can_select_and_disconnect_invalidates_previews() -> Result<()> {
        let root = std::env::temp_dir().join(random_id()?);
        std::fs::create_dir(&root)?;
        let link = Connection::new(&root, false);
        let revision = link.status.borrow().revision.clone();
        let command = || Command::Disconnect {
            revision: revision.clone(),
        };
        assert!(link.overview(Viewer::Member).is_null());
        assert_eq!(link.manage(Viewer::Member, command()).await, Err(OWNER));
        assert!(
            Connection::new(&root, true)
                .manage(Viewer::Owner, command())
                .await
                .is_err()
        );
        let mut account = Account::restore(Saved {
            hardware: random_id()?,
            refresh: random_id()?,
        });
        account.remember = false;
        account.cameras = sample_devices()?;
        let source = account.cameras[0].source.clone();
        let submitted = format!("{revision}/{source}");
        link.state.lock().await.account = Some(account);
        link.status.send_modify(|s| s.phase = Phase::Ready);
        let pending = link.status.subscribe();
        assert_eq!(link.selection(Viewer::Member, &submitted), Err(OWNER));
        assert_eq!(
            link.selection(Viewer::Owner, &format!("{revision}/ring:unknown")),
            Err(Fault("ring_missing"))
        );
        assert_eq!(link.selection(Viewer::Owner, &submitted)?, source);
        link.manage(Viewer::Owner, command()).await?;
        assert!(matches!(pending.has_changed(), Ok(true)));
        assert_eq!(link.selection(Viewer::Owner, &submitted), Err(CHANGED));
        assert_eq!(link.manage(Viewer::Owner, command()).await, Err(CHANGED));
        assert!(std::fs::read_dir(&root)?.next().is_none());
        std::fs::remove_dir(root)?;
        Ok(())
    }

    #[test]
    fn verification_is_bound_to_the_same_account_and_times_out() -> Result<()> {
        let mut state = State::default();
        let mut request = Login {
            email: "a@example.invalid".to_owned(),
            password: random_id()?,
            code: String::new(),
            remember: false,
        };
        let start = Instant::now();
        let hardware = state.begin(&request, start)?;
        request.code = String::from("0").repeat(6);
        assert_eq!(state.begin(&request, start)?, hardware);
        request.email = "b@example.invalid".to_owned();
        assert_eq!(state.begin(&request, start), Err(CHANGED));
        request.email = "a@example.invalid".to_owned();
        assert_eq!(
            state.begin(&request, start + Duration::from_secs(300)),
            Err(CHANGED)
        );
        Ok(())
    }
}
