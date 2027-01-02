mod frames;
mod handoff;
mod peer;
mod provider;
mod signal;
mod vault;

use super::{Fault, Result};
use crate::access::Viewer;
pub(super) use peer::VideoReport;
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
    fn needs_listing(&self, source: Option<&str>) -> bool {
        source.is_none_or(|name| self.partial && self.camera(name).is_err())
            || self
                .listed
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(300))
    }

    async fn ready(&mut self, vault: &Vault, source: Option<&str>) -> Result<()> {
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
        if self.needs_listing(source) {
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
        account.ready(&self.vault, None).await?;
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
                self.checked(account.ready(&self.vault, None).await)?;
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
        self.checked(account.ready(&self.vault, Some(source)).await)?;
        let id = account.camera(source)?;
        let request = observe::start("ring_ticket");
        let ticket = self.checked(request.result(account.api().ticket().await))?;
        Ok((id, ticket, self.status.subscribe()))
    }
}

use super::{Pending, Purpose, live, mpsc};
use crate::observe;
use frames::{Step, Video};
use signal::Call;
use tokio::time::{timeout, timeout_at};

async fn admission(
    purpose: Purpose,
    stop: &mut watch::Receiver<bool>,
    linked: &mut watch::Receiver<Status>,
    until: tokio::time::Instant,
) -> Result<Option<live::Feed>> {
    tokio::select! {
        biased;
        _=linked.changed()=>Err(EXPIRED),
        _=stop.wait_for(|value|*value)=>Err(super::INTERRUPTED),
        result=timeout_at(until,purpose.begin())=>result.map_err(|_|Fault("slow")),
    }
}

impl Connection {
    async fn open(
        &self,
        source: &str,
        sound: bool,
        duplex: bool,
    ) -> Result<(Call, watch::Receiver<Status>)> {
        self.connected()?;
        let (ticket, channel) = tokio::join!(self.ticket(source), Call::channel());
        let (camera, ticket, mut linked) = ticket?;
        let channel = channel?;
        tokio::select! {
            biased;
            _=linked.changed()=>Err(EXPIRED),
            call=Call::open(channel,camera,ticket,sound,duplex)=>Ok((call?,linked)),
        }
    }

    pub(super) async fn receive(
        &self,
        source: &str,
        limit: Option<Duration>,
        mut stop: watch::Receiver<bool>,
        tx: mpsc::Sender<Pending>,
        purpose: Purpose,
    ) -> Result<()> {
        let preview = matches!(purpose, Purpose::Preview);
        let duplex = matches!(purpose, Purpose::Capture { feed: Some(_), .. });
        let meter = observe::start("connect");
        let until = tokio::time::Instant::now() + Duration::from_secs(24);
        let (mut call, mut linked) = tokio::select! {
            biased;
            _=stop.wait_for(|value|*value)=>return Ok(()),
            result=timeout_at(until,self.open(source,!preview,duplex))=>meter.result(result.unwrap_or(Err(Fault("timeout"))))?,
        };
        let feed = match admission(purpose, &mut stop, &mut linked, until).await {
            Ok(feed) => feed,
            Err(e) => {
                let result = if e == super::INTERRUPTED {
                    Ok(())
                } else {
                    Err(e)
                };
                return result.and(call.close().await);
            }
        };
        let mut input = Input::new(call);
        let mut output = Output {
            tx,
            preview,
            video: Video::new(feed.clone()),
            feed,
            first: Some(observe::start("first_keyframe")),
            deadline: tokio::time::Instant::now() + Duration::from_secs(18),
            tail: handoff::Tail::default(),
        };
        let result = tokio::select! {
            biased;
            _=linked.changed()=>Err(EXPIRED),
            _=stop.changed()=>Ok(()),
            ()=tokio::time::sleep(limit.unwrap_or_default()), if limit.is_some()=>Ok(()),
            result=self.capture(source,&mut input,&mut output,limit.is_none())=>result,
        };
        let flush = if !preview && result.is_ok() {
            output.video.finish(&output.tx)
        } else if !preview && matches!(result, Err(Fault("timeout" | "ring_ended" | "stream"))) {
            output.video.disconnected(&output.tx)
        } else {
            output.video.finish_recovery(&output.tx, None)
        };
        let (drained, closed) =
            tokio::join!(output.video.group.drain(output.tx), input.call.close());
        drained?;
        let outcome = flush.and(result).and(closed);
        if !preview && limit.is_none() && outcome == Err(Fault("timing")) {
            observe::incident("ring_peer", "timing", None);
            return Err(Fault("loss"));
        }
        outcome
    }

    async fn capture(
        &self,
        source: &str,
        current: &mut Input,
        output: &mut Output,
        continuous: bool,
    ) -> Result<()> {
        if !continuous {
            return output.stream(current).await;
        }
        let mut retiring: Option<Call> = None;
        let mut attempt = 0;
        loop {
            let start = current.began;
            let prepare = async {
                if let Some(mut previous) = retiring.take()
                    && let Err(error) = previous.close().await
                {
                    observe::incident("ring_retire", error.0, None);
                }
                let Some(after) = renewal_delay(attempt) else {
                    return std::future::pending().await;
                };
                tokio::time::sleep_until(start + after).await;
                let meter = observe::start("ring_prepare");
                let prepare = async {
                    let (call, _linked) = self.open(source, true, true).await?;
                    let mut next = Input::new(call);
                    while !next.buffer.primed() {
                        next.buffer_one(None).await?;
                    }
                    Ok(next)
                };
                meter.result(
                    timeout(Duration::from_secs(24), prepare)
                        .await
                        .unwrap_or(Err(Fault("timeout"))),
                )
            };
            let candidate = tokio::select! {
                biased;
                result=output.stream(current)=>return result,
                result=prepare=>result,
            };
            let mut next = match candidate {
                Ok(input) => input,
                Err(Fault("stream" | "timeout" | "ring_unavailable" | "busy" | "ring_ended")) => {
                    attempt += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let meter = observe::start("ring_handoff");
            let aligned = tokio::select! {
                biased;
                result=timeout(Duration::from_millis(350),next.align(&output.tail))=>result.unwrap_or(Err(Fault("unmatched"))),
                result=current.buffer_while_waiting(output.feed.as_ref())=>return result,
            };
            if meter.result(aligned).is_ok() {
                next.call.note_handoff(&current.call);
                next.stream_start = current.stream_start;
                next.picture.patience = current.picture.patience;
                retiring = Some(std::mem::replace(current, next).call);
                attempt = 0;
            } else {
                retiring = Some(next.call);
                attempt += 1;
            }
        }
    }
}

fn renewal_delay(attempt: u8) -> Option<Duration> {
    match attempt {
        0 => Some(Duration::from_secs(540)),
        1 => Some(Duration::from_secs(570)),
        _ => None,
    }
}

#[derive(Clone, Copy, Serialize)]
pub(super) struct Termination {
    pub(super) category: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) close_code: Option<u8>,
    pub(super) at_ms: u64,
    pub(super) input_ms: u64,
    pub(super) stream_ms: u64,
    pub(super) same_session: Option<bool>,
    pub(super) talk_negotiated: bool,
    pub(super) since_ping_ms: Option<u64>,
    pub(super) since_pong_ms: Option<u64>,
}

#[derive(Default)]
struct PictureWatch {
    key: Option<i64>,
    patience: Option<Duration>,
    refresh: Option<Instant>,
    counts: (u64, u64),
}

impl PictureWatch {
    fn received(&mut self, now: Instant, key: Option<i64>, counts: (u64, u64)) -> Duration {
        if let Some(at) = key
            && let Some(last) = self.key.replace(at)
            && at > last
        {
            let ms = at.abs_diff(last).div_ceil(90);
            if (250..=6000).contains(&ms) {
                self.patience = Some(Duration::from_millis((2 * ms + 500).clamp(4500, 12_000)));
            }
        }
        self.arm(now, counts);
        self.patience.unwrap_or(Duration::from_secs(12))
    }

    fn awaiting_first(&mut self, now: Instant, counts: (u64, u64)) -> bool {
        if self.refresh.is_some() || counts.0 == 0 {
            return false;
        }
        self.arm(now, counts);
        true
    }

    fn interrupted(&mut self, now: Instant, counts: (u64, u64)) {
        self.key = None;
        self.arm(now, counts);
    }

    fn arm(&mut self, now: Instant, counts: (u64, u64)) {
        self.counts = counts;
        self.refresh = Some(now + Duration::from_secs(1));
    }

    fn due(&mut self, now: Instant, counts: (u64, u64)) -> Option<&'static str> {
        if now < self.refresh? {
            return None;
        }
        let code = if counts.0 > self.counts.0 {
            "waiting_for_key"
        } else if counts.1 > self.counts.1 {
            "audio_only"
        } else {
            "no_media"
        };
        self.interrupted(now, counts);
        Some(code)
    }
}

struct Input {
    call: Call,
    picture: PictureWatch,
    began: tokio::time::Instant,
    stream_start: tokio::time::Instant,
    ping: tokio::time::Interval,
    buf: Vec<u8>,
    buffer: handoff::Window,
    offset: handoff::Offset,
}

impl Input {
    fn new(call: Call) -> Self {
        let mut ping = tokio::time::interval(Duration::from_secs(5));
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let began = tokio::time::Instant::now();
        Self {
            call,
            began,
            stream_start: began,
            picture: PictureWatch::default(),
            ping,
            buf: vec![0; 65536],
            buffer: handoff::Window::default(),
            offset: handoff::Offset::default(),
        }
    }

    async fn receive(&mut self, feed: Option<&live::Feed>) -> Result<handoff::Sample> {
        let call = &mut self.call;
        loop {
            let video = call.peer.video;
            if let Some(code) = self
                .picture
                .due(Instant::now(), (video.frames, video.audio_packets))
            {
                if let Some(feed) = feed {
                    feed.note_recovery(video);
                }
                observe::incident("ring_refresh", code, None);
                call.peer.request_picture();
            }
            match call.peer.poll()? {
                peer::Next::Wait(wake) => {
                    let wake = self.picture.refresh.map_or(wake, |at| wake.min(at));
                    let wake = if let Some(feed) = feed {
                        call.voice(feed, wake).await?
                    } else {
                        wake
                    };
                    if let Err(error) = call.advance(wake, &mut self.buf, &mut self.ping).await {
                        if let Some(feed) = feed
                            && let Some(end) =
                                call.termination(self.began.elapsed(), self.stream_start.elapsed())
                        {
                            feed.note_end(end);
                        }
                        return Err(error);
                    }
                }
                peer::Next::Send(t) => {
                    call.udp
                        .send_to(&t.contents, t.destination)
                        .await
                        .map_err(|_| peer::failure("send"))?;
                }
                peer::Next::Audio(packet) => {
                    return Ok(handoff::Sample {
                        video: false,
                        packet,
                    });
                }
                peer::Next::Video(packet) => {
                    return Ok(handoff::Sample {
                        video: true,
                        packet,
                    });
                }
            }
        }
    }

    async fn buffer_one(&mut self, feed: Option<&live::Feed>) -> Result<()> {
        let sample = self.receive(feed).await?;
        self.buffer.push(sample)
    }

    async fn buffer_while_waiting(&mut self, feed: Option<&live::Feed>) -> Result<()> {
        loop {
            self.buffer_one(feed).await?;
        }
    }

    async fn align(&mut self, last: &handoff::Tail) -> Result<()> {
        loop {
            if let Some(offset) = self.buffer.join(last) {
                self.offset = offset;
                return Ok(());
            }
            self.buffer_one(None).await?;
        }
    }

    async fn next(&mut self, feed: Option<&live::Feed>) -> Result<handoff::Sample> {
        let mut sample = if let Some(sample) = self.buffer.pop() {
            sample
        } else {
            self.receive(feed).await?
        };
        self.offset.apply(&mut sample)?;
        Ok(sample)
    }
}

struct Output {
    tx: mpsc::Sender<Pending>,
    preview: bool,
    feed: Option<live::Feed>,
    video: Video,
    first: Option<observe::Watch>,
    deadline: tokio::time::Instant,
    tail: handoff::Tail,
}

impl Output {
    fn audio(&mut self, packet: &peer::Packet) {
        if !self.preview
            && let Err(error) = self.video.group.audio.packet(packet.stamp, &packet.data)
        {
            observe::incident("ring_audio", error.0, None);
        } else if let Some(output) = &mut self.video.live
            && let Err(error) = output.sound(packet.stamp, &packet.data)
        {
            observe::incident("live_audio", error.0, None);
        }
    }

    async fn next_sample(&mut self, input: &mut Input) -> Result<handoff::Sample> {
        let mut next = std::pin::pin!(timeout_at(self.deadline, input.next(self.feed.as_ref())));
        if let Some(until) = self.video.recovery_deadline() {
            tokio::select! {
                sample=&mut next=>sample,
                ()=tokio::time::sleep_until(until)=>{
                    self.video.finish_recovery(&self.tx,None)?;
                    next.await
                }
            }
        } else if let Some((until, _, _)) = self.video.group.delayed.as_ref() {
            tokio::select! {
                sample=&mut next=>sample,
                ()=tokio::time::sleep_until((*until).into())=>{
                    self.video.group.release(&self.tx,None)?;
                    next.await
                }
            }
        } else {
            next.await
        }
        .map_err(|_| Fault("timeout"))?
    }

    async fn stream(&mut self, input: &mut Input) -> Result<()> {
        loop {
            if tokio::time::Instant::now() >= self.deadline {
                return Err(Fault("timeout"));
            }
            let frame = if let Some(frame) = self.video.ready(Instant::now()) {
                frame
            } else {
                let sample = self.next_sample(input).await?;
                self.tail.remember(&sample);
                if !sample.video {
                    self.audio(&sample.packet);
                    if self.video.group.delayed.is_some() {
                        self.video.group.release(&self.tx, Some(Instant::now()))?;
                    }
                    continue;
                }
                if !self.preview {
                    self.video.hold(sample.packet)?;
                    continue;
                }
                sample.packet
            };
            let previous = self.video.group.frames.last().map(|f| f.time);
            if let Some(output) = &mut self.video.live {
                output.video = input.call.peer.video;
            }
            let step = self.video.process(&frame, self.preview, &self.tx);
            if !self.preview && matches!(step, Err(Fault("loss")) | Ok(Step::Recovered)) {
                let code = if !frame.contiguous {
                    "loss"
                } else if previous.is_some_and(|t| frame.stamp.time <= t) {
                    "clock_order"
                } else {
                    "clock_gap"
                };
                observe::incident("ring_peer", code, None);
                let video = input.call.peer.video;
                input
                    .picture
                    .interrupted(Instant::now(), (video.frames, video.audio_packets));
                if step.is_err() {
                    input.call.peer.request_picture();
                    continue;
                }
            }
            match step? {
                Step::Waiting => {
                    let video = input.call.peer.video;
                    if self.first.is_some()
                        && input
                            .picture
                            .awaiting_first(Instant::now(), (video.frames, video.audio_packets))
                    {
                        input.call.peer.request_picture();
                        observe::incident("ring_refresh", "initial_key", None);
                    }
                }
                Step::Frame | Step::Recovered => {
                    if let Some(watch) = self.first.take() {
                        watch.end(None, 0);
                    }
                    let key = self
                        .video
                        .group
                        .frames
                        .last()
                        .filter(|f| f.key)
                        .map(|f| f.time);
                    let video = input.call.peer.video;
                    let patience = input.picture.received(
                        Instant::now(),
                        key,
                        (video.frames, video.audio_packets),
                    );
                    self.deadline = tokio::time::Instant::now() + patience;
                }
                Step::Preview => return Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn storage_admission_respects_cancellation_expiry_and_the_connect_deadline() {
        use futures::FutureExt;
        let ready = std::sync::Arc::new(tokio::sync::Notify::new());
        let purpose = || Purpose::Capture {
            ready: ready.clone(),
            feed: Some(live::Feed::default()),
        };
        let (cancel, mut stop) = watch::channel(false);
        let (account, mut linked) = watch::channel(Status {
            revision: "one".to_owned(),
            remembered: true,
            phase: Phase::Ready,
        });
        let until = tokio::time::Instant::now() + Duration::from_secs(24);
        assert!(
            admission(purpose(), &mut stop, &mut linked, until)
                .now_or_never()
                .is_none()
        );
        assert!(cancel.send(true).is_ok());
        assert!(matches!(
            admission(purpose(), &mut stop, &mut linked, until).now_or_never(),
            Some(Err(super::super::INTERRUPTED))
        ));
        assert!(cancel.send(false).is_ok());
        account.send_modify(|s| s.phase = Phase::Expired);
        assert!(matches!(
            admission(purpose(), &mut stop, &mut linked, until).now_or_never(),
            Some(Err(EXPIRED))
        ));
        let deadline = tokio::time::Instant::now();
        assert!(matches!(
            admission(purpose(), &mut stop, &mut linked, deadline).await,
            Err(Fault("slow"))
        ));
        ready.notify_one();
        assert!(matches!(
            admission(purpose(), &mut stop, &mut linked, until).now_or_never(),
            Some(Ok(Some(_)))
        ));
    }

    #[tokio::test]
    async fn queue_saturation_backs_off_but_a_storage_error_still_stops() -> Result<()> {
        use super::super::retry_after;
        let mut video = Video::default();
        let (tx, mut rx) = mpsc::channel(3);
        for i in 0..=3 {
            assert_eq!(
                video.accept(frames::FIRST, 4500 * i, true, false, &tx)?,
                Step::Frame
            );
        }
        let busy = video
            .accept(frames::FIRST, 18_000, true, false, &tx)
            .err()
            .ok_or(Fault("missing"))?;
        assert_eq!(busy, Fault("slow"));
        let mut drained = std::pin::pin!(video.group.drain(tx));
        assert!(futures::poll!(&mut drained).is_pending());
        for i in 0..3 {
            let good = rx.try_recv().map_err(|_| Fault("missing"))?;
            good.waiting.end(None, 0);
            assert_eq!(good.start, i * 4500);
        }
        drained.await?;
        let final_group = rx.try_recv().map_err(|_| Fault("lost_group"))?;
        final_group.waiting.end(None, 0);
        assert_eq!(final_group.start, 13_500);
        assert_eq!(final_group.movie.lengths, [4500]);
        assert!(rx.is_empty());
        assert_eq!(retry_after(busy, true, 0, 60 * 90_000), Some(2));
        assert_eq!(retry_after(busy, true, 2, 0), Some(4));
        assert_eq!(retry_after(busy, false, 0, 0), None);
        assert_eq!(retry_after(Fault("storage"), true, 0, 0), None);
        assert_eq!(
            retry_after(Fault("ring_ended"), true, 0, 60 * 90_000),
            Some(0)
        );
        Ok(())
    }

    #[test]
    fn a_missing_reference_is_distinct_from_the_later_frames_it_blocks() -> Result<()> {
        use super::super::{Jobs, audio::Anchor, tests::shared_view};
        let jobs = Jobs::default();
        let mut job = shared_view();
        let (tx, mut rx) = mpsc::channel(3);
        let mut video = Video::default();
        for i in [0, 1, 2, 4, 5, 6, 7, 8, 9, 10] {
            let packet = peer::Packet {
                data: if matches!(i, 0 | 8 | 10) {
                    frames::FIRST
                } else {
                    &[0, 0, 0, 1, 0x41, 0xe1, 0x14, 0xa0]
                }
                .into(),
                stamp: Anchor {
                    time: i * 4500,
                    arrived: Instant::now(),
                    sender: None,
                },
                contiguous: i != 4,
            };
            let expected = match i {
                4 => Err(Fault("loss")),
                5..=7 => Ok(Step::Waiting),
                _ => Ok(Step::Frame),
            };
            assert_eq!(video.process(&packet, false, &tx), expected);
        }
        for start in [0, 36_000] {
            let group = rx.try_recv().map_err(|_| Fault("missing"))?;
            group.waiting.end(None, 0);
            assert_eq!(group.start, start);
            job.continuity.group(
                group.start,
                group.movie.duration(),
                group.began,
                group.blocked,
            );
        }
        jobs.guard()?.insert(1, job);
        let sessions = jobs.diagnostics().ok_or(Fault("missing"))?;
        assert_eq!(sessions[0]["video_gap_ms"], 250);
        assert_eq!(sessions[0]["key_wait_ms"], 200);
        assert_eq!(sessions[0]["blocked_frames"], 4);
        Ok(())
    }

    #[test]
    fn initial_dependent_pictures_request_one_refresh_until_the_backoff() {
        let mut watch = PictureWatch::default();
        let at = Instant::now();
        assert!(!watch.awaiting_first(at, (0, 1)));
        assert!(watch.awaiting_first(at, (1, 1)));
        assert!(!watch.awaiting_first(at + Duration::from_millis(50), (2, 2)));
        assert!(
            watch
                .due(at + Duration::from_millis(900), (19, 16))
                .is_none()
        );
        assert_eq!(
            watch.due(at + Duration::from_secs(1), (21, 18)),
            Some("waiting_for_key")
        );
        let mut ready = PictureWatch::default();
        ready.received(at, Some(0), (1, 0));
        assert!(!ready.awaiting_first(at, (2, 1)));
    }

    #[test]
    fn missing_pictures_retry_feedback_then_allow_two_full_key_intervals() {
        let mut watch = PictureWatch::default();
        let at = Instant::now();
        let sec = Duration::from_secs;
        assert!(watch.due(at, (0, 0)).is_none());
        assert_eq!(watch.received(at, Some(0), (1, 1)), sec(12));
        assert_eq!(
            watch.received(at + sec(2), Some(180_000), (41, 34)),
            Duration::from_millis(4500)
        );
        watch.interrupted(at + sec(2), (42, 34));
        assert_eq!(watch.due(at + Duration::from_millis(2999), (49, 44)), None);
        assert_eq!(watch.due(at + sec(3), (50, 45)), Some("waiting_for_key"));
        assert_eq!(watch.due(at + sec(3), (50, 45)), None);
        assert_eq!(watch.due(at + sec(4), (50, 50)), Some("audio_only"));
        assert_eq!(watch.due(at + sec(5), (50, 50)), Some("no_media"));
        assert_eq!(
            watch.received(at + sec(6), Some(540_000), (80, 60)),
            Duration::from_millis(4500)
        );
        assert_eq!(watch.due(at + Duration::from_millis(6100), (82, 64)), None);
        assert_eq!(
            watch.received(at + sec(12), Some(1_080_000), (140, 99)),
            sec(12)
        );
    }

    #[test]
    fn a_stall_cannot_train_the_next_picture_deadline() {
        let now = Instant::now();
        let normal = Duration::from_millis(4500);
        for explicit_loss in [false, true] {
            let mut watch = PictureWatch::default();
            watch.received(now, Some(0), (1, 1));
            assert_eq!(
                watch.received(now + Duration::from_secs(2), Some(180_000), (41, 34)),
                normal
            );
            if explicit_loss {
                watch.interrupted(now + Duration::from_millis(2200), (43, 37));
            } else {
                assert_eq!(
                    watch.due(now + Duration::from_secs(3), (41, 46)),
                    Some("audio_only")
                );
            }
            assert_eq!(
                watch.received(now + Duration::from_secs(6), Some(540_000), (42, 100)),
                normal
            );
            assert_eq!(
                watch.received(now + Duration::from_secs(10), Some(900_000), (122, 167)),
                Duration::from_millis(8500)
            );
        }
    }

    #[test]
    fn two_failed_replacements_leave_no_deadline_on_the_working_stream() {
        assert_eq!(renewal_delay(0), Some(Duration::from_mins(9)));
        assert_eq!(renewal_delay(1), Some(Duration::from_secs(9 * 60 + 30)));
        assert_eq!(renewal_delay(2), None);
    }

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

    #[test]
    fn an_incomplete_directory_cannot_hide_a_shared_camera_on_the_next_attempt() -> Result<()> {
        let mut account = Account::restore(Saved {
            hardware: random_id()?,
            refresh: random_id()?,
        });
        account.cameras = sample_devices()?;
        let known = account.cameras[0].source.clone();
        let shared = account.cameras.pop().ok_or(UNAVAILABLE)?;
        assert!(account.needs_listing(Some(&known)));
        account.listed = Some(Instant::now());
        account.partial = true;
        assert_eq!(account.camera(&shared.source), Err(UNAVAILABLE));
        assert!(!account.needs_listing(Some(&known)));
        assert!(account.needs_listing(Some(&shared.source)));
        assert!(account.needs_listing(None));
        account.partial = false;
        assert_eq!(account.camera(&shared.source), Err(Fault("ring_missing")));
        assert!(!account.needs_listing(Some(&shared.source)));
        let source = shared.source.clone();
        let id = shared.camera;
        account.cameras.push(shared);
        assert_eq!(account.camera(&source)?, id);
        assert!(!account.needs_listing(Some(&source)));
        account.listed = Instant::now().checked_sub(Duration::from_secs(301));
        assert!(account.needs_listing(Some(&source)));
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
