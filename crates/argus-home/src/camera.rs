mod account;
mod audio;
pub(super) mod eufy;
mod https;
mod live;
pub(super) use live::Part;
pub(super) mod ring;
pub(super) mod talk;
mod vault;
pub(super) mod vivint;

use crate::{
    fault::{Fault, Result},
    library,
    media::{Format, Frame, MAX_FRAME, Movie},
    observe,
    site::Service,
};
use axum::body::Bytes;
use futures::StreamExt;
use percent_encoding::percent_decode_str;
use retina::{
    client::{
        Credentials, Demuxed, PlayOptions, Session, SessionGroup, SessionOptions, SetupOptions,
    },
    codec::{CodecItem, FrameFormat, ParametersRef, VideoFrame},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{sleep, timeout};
use url::Url;

const LINK: Fault = Fault("link");
const STREAM: Fault = Fault("stream");
const INTERRUPTED: Fault = Fault("interrupted");
const ACTIVE: usize = 4;

pub(super) fn name(value: &str) -> Result<&str> {
    let v = value.trim();
    if v.is_empty()
        || v.chars().count() > 48
        || v.chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err(Fault("name"));
    }
    Ok(v)
}

pub(super) fn private(ip: IpAddr, lab: bool) -> bool {
    if lab {
        return ip.is_loopback();
    }
    let local_range = match ip {
        IpAddr::V4(ip) => ip.is_private(),
        IpAddr::V6(ip) => ip.is_unique_local(),
    };
    local_range && separate_device(ip)
}

fn separate_device(ip: IpAddr) -> bool {
    std::net::UdpSocket::bind((ip, 0))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::AddrNotAvailable)
}

fn endpoint(raw: &str, lab: bool) -> Result<(Url, Option<Credentials>)> {
    if raw.len() > 2048
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.contains('\\')
        || !raw.starts_with("rtsp://")
    {
        return Err(LINK);
    }
    let mut url = Url::parse(raw).map_err(|_| LINK)?;
    let host = url.host_str().ok_or(LINK)?.trim_matches(['[', ']']);
    let ip = host.parse::<IpAddr>().map_err(|_| LINK)?;
    if !private(ip, lab) || url.fragment().is_some() || url.port() == Some(0) {
        return Err(LINK);
    }
    let decode = |s: &str| -> Result<String> {
        let text = percent_decode_str(s).decode_utf8().map_err(|_| LINK)?;
        if text.chars().any(char::is_control) {
            return Err(LINK);
        }
        Ok(text.into_owned())
    };
    let credentials = if url.username().is_empty() && url.password().is_none() {
        None
    } else {
        let username = decode(url.username())?;
        let password = decode(url.password().ok_or(LINK)?)?;
        if username.is_empty() || password.is_empty() {
            return Err(LINK);
        }
        url.set_password(None).map_err(|()| LINK)?;
        url.set_username("").map_err(|()| LINK)?;
        Some(Credentials { username, password })
    };
    Ok((url, credentials))
}

pub(super) fn validate(brand: &str, method: &str, source: &str, lab: bool) -> Result<()> {
    if !matches!(brand, "eufy" | "vivint" | "nest" | "ring" | "other") {
        return Err(Fault("brand"));
    }
    match method {
        "files" if source.is_empty() => Ok(()),
        "direct" if matches!(brand, "eufy" | "vivint" | "other") => {
            endpoint(source, lab).map(|_| ())
        }
        "bridge" => {
            let (address, _) = endpoint(source, lab)?;
            if brand == "ring"
                && address
                    .path()
                    .trim_end_matches('/')
                    .to_ascii_lowercase()
                    .ends_with("_event")
            {
                return Err(Fault("ring"));
            }
            Ok(())
        }
        _ => Err(LINK),
    }
}

pub(super) fn mode(brand: &str, method: &str, setting: &str) -> Result<()> {
    match (brand, method, setting) {
        (_, _, "") | ("eufy", "direct", "events" | "continuous") => Ok(()),
        _ => Err(Fault("limit")),
    }
}

fn capture_limit(brand: &str, setting: &str, live: bool, seconds: u64) -> Result<Option<Duration>> {
    match (live, seconds) {
        (true, 0) => Ok(None),
        (true, 600) => Ok(Some(Duration::from_secs(seconds))),
        _ => duration(brand, setting, seconds),
    }
}

fn duration(brand: &str, setting: &str, seconds: u64) -> Result<Option<Duration>> {
    match seconds {
        0 if matches!(brand, "vivint" | "other")
            || (brand == "eufy" && setting == "continuous") =>
        {
            Ok(None)
        }
        15 | 30 | 60 | 120 => Ok(Some(Duration::from_secs(seconds))),
        _ => Err(Fault("limit")),
    }
}

enum Purpose {
    Preview,
    Capture {
        ready: Arc<Notify>,
        feed: Option<live::Feed>,
    },
}

impl Purpose {
    async fn begin(self) -> Option<live::Feed> {
        match self {
            Self::Preview => None,
            Self::Capture { ready, feed } => {
                ready.notified().await;
                feed
            }
        }
    }
}

async fn run_attempt<R: Future<Output = Result<()>>>(
    read: impl FnOnce(Arc<Notify>) -> R,
    finish: impl Future<Output = Result<()>>,
    store: impl Future<Output = Result<Vec<library::Clip>>>,
) -> Result<(Result<()>, Vec<library::Clip>)> {
    let ready = Arc::new(Notify::new());
    let source = read(ready.clone());
    tokio::try_join!(async { Ok(source.await) }, async {
        finish.await?;
        ready.notify_one();
        store.await
    })
}

fn retry_after(error: Fault, ring: bool, previous: u64, progress: u64) -> Option<u64> {
    match error.0 {
        "stream" | "timeout" | "loss" | "vivint_unavailable" => {
            Some(retry_delay(previous, progress))
        }
        "ring_ended" | "ring_unavailable" if ring => Some(retry_delay(previous, progress)),
        "slow" | "busy" if ring => Some(retry_delay(previous, 0)),
        _ => None,
    }
}

fn retry_delay(previous: u64, ring_ticks: u64) -> u64 {
    if ring_ticks >= 30 * 90_000 {
        0
    } else {
        previous.saturating_mul(2).clamp(2, 60)
    }
}

fn stream_error(e: &retina::Error) -> Fault {
    match e.status_code() {
        Some(401 | 403) => Fault("denied"),
        Some(404) => Fault("not_found"),
        _ => STREAM,
    }
}

async fn connect(
    url: Url,
    credentials: Option<Credentials>,
    group: Arc<SessionGroup>,
) -> Result<Demuxed> {
    let options = SessionOptions::default()
        .session_group(group)
        .creds(credentials);
    let mut session = Session::describe(url, options)
        .await
        .map_err(|e| stream_error(&e))?;
    let mut video = session
        .streams()
        .iter()
        .enumerate()
        .filter(|(_, t)| t.media() == "video");
    let (id, track) = video.next().ok_or(Fault("tracks"))?;
    if video.next().is_some() {
        return Err(Fault("tracks"));
    }
    if !matches!(track.encoding_name(), "h264" | "h265") || track.clock_rate_hz() != 90000 {
        return Err(Fault("codec"));
    }
    session
        .setup(id, SetupOptions::default().frame_format(FrameFormat::MP4))
        .await
        .map_err(|e| stream_error(&e))?;
    session
        .play(PlayOptions::default())
        .await
        .map_err(|e| stream_error(&e))?
        .demuxed()
        .map_err(|e| stream_error(&e))
}

struct Blocked {
    first: i64,
    frames: u64,
}

struct Pending {
    start: i64,
    blocked: Option<Blocked>,
    interrupted: bool,
    began: Instant,
    movie: Movie,
    source_audio: u64,
    holds: Vec<[u64; 2]>,
    waiting: observe::Watch,
}

struct FrameIntervals {
    lengths: Vec<u32>,
    holds: Vec<[u64; 2]>,
    trimmed: bool,
}

#[derive(Default)]
struct Group {
    unsent: Option<Box<Pending>>,
    delayed: Option<(Instant, i64, Box<Pending>)>,
    blocked: Option<Blocked>,
    interrupted: bool,
    began: Option<Instant>,
    audio: audio::Audio,
    format: Option<Format>,
    frames: Vec<Frame>,
    bytes: usize,
    hint: Option<i64>,
}

impl Group {
    async fn drain(mut self, tx: mpsc::Sender<Pending>) -> Result<()> {
        if let Some((_, _, mut part)) = self.delayed.take() {
            self.attach_sound(&mut part)?;
            tx.send(*part).await.map_err(|_| INTERRUPTED)?;
        }
        if let Some(group) = self.unsent {
            tx.send(*group).await.map_err(|_| INTERRUPTED)?;
        }
        Ok(())
    }

    fn loss(&mut self) -> Fault {
        *self = Self {
            interrupted: true,
            ..Self::default()
        };
        Fault("loss")
    }

    fn finish(&mut self, tx: &mpsc::Sender<Pending>, boundary: Option<i64>) -> Result<()> {
        self.publish(tx, boundary, false, None).map(|_| ())
    }

    fn intervals(
        &mut self,
        boundary: Option<i64>,
        keep_ordered_prefix: bool,
    ) -> Result<FrameIntervals> {
        let mut times = self.frames.iter().map(|f| f.time).collect::<Vec<_>>();
        times.sort_unstable();
        if let Some(end) = boundary {
            times.push(end);
        }
        let mut lengths = times
            .windows(2)
            .map(|w| {
                w[1].checked_sub(w[0])
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|&d| d > 0)
                    .ok_or(Fault("timing"))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut sorted = lengths.clone();
        let mid = if keep_ordered_prefix {
            sorted.len().saturating_sub(1) / 2
        } else {
            sorted.len() / 2
        };
        let typical = if sorted.is_empty() {
            self.hint
                .and_then(|d| u32::try_from(d).ok())
                .filter(|&d| d > 0)
                .ok_or(Fault("timing"))?
        } else {
            let nominal = *sorted.select_nth_unstable(mid).1;
            if keep_ordered_prefix && nominal > 90_000 {
                self.hint
                    .and_then(|d| u32::try_from(d).ok())
                    .filter(|v| (1..=90_000).contains(v))
                    .unwrap_or(1)
            } else {
                nominal
            }
        };
        let gap = lengths.iter().enumerate().position(|(index, &d)| {
            let dependent = keep_ordered_prefix && index + 1 < self.frames.len();
            d > 900_000 || (!dependent && (d > 90_000 || d > typical.saturating_mul(4)))
        });
        if let Some(index) = gap {
            if !keep_ordered_prefix
                || typical > 90_000
                || !self
                    .frames
                    .windows(2)
                    .all(|pair| pair[0].time < pair[1].time)
            {
                return Err(self.loss());
            }
            self.frames.truncate(index + 1);
            lengths.truncate(index);
        }
        if boundary.is_none() || gap.is_some() {
            lengths.push(typical);
        }
        let mut holds = Vec::new();
        if keep_ordered_prefix {
            let mut at = 0u64;
            for &duration in &lengths {
                let next = at + u64::from(duration);
                if duration > 90_000 || duration > typical.saturating_mul(4) {
                    holds.push([at + u64::from(typical), next]);
                }
                at = next;
            }
        }
        self.hint = Some(i64::from(typical));
        Ok(FrameIntervals {
            lengths,
            holds,
            trimmed: gap.is_some(),
        })
    }

    fn publish(
        &mut self,
        tx: &mpsc::Sender<Pending>,
        boundary: Option<i64>,
        keep_ordered_prefix: bool,
        audio_until: Option<i64>,
    ) -> Result<Option<i64>> {
        self.release(tx, None)?;
        if self.frames.is_empty() {
            return Ok(None);
        }
        let FrameIntervals {
            mut lengths,
            mut holds,
            trimmed,
        } = self.intervals(boundary, keep_ordered_prefix)?;
        let start = self.frames[0].time;
        let mut live_end = None;
        let sound_limit = if trimmed { boundary } else { audio_until };
        if let Some(limit) = sound_limit {
            let ticks = lengths.iter().map(|&n| u64::from(n)).sum::<u64>();
            let end = start.checked_add_unsigned(ticks).ok_or(Fault("timing"))?;
            let last = lengths.last_mut().ok_or(Fault("timing"))?;
            let extra = self
                .audio
                .available_after(end, limit.min(end.saturating_add(360_000)))
                .min(900_000u32.saturating_sub(*last));
            if extra > 0 {
                *last += extra;
                holds.push([ticks, ticks + u64::from(extra)]);
            }
            live_end = Some(end);
        }
        let movie = Movie::new(
            self.format.take().ok_or(STREAM)?,
            std::mem::take(&mut self.frames),
            90_000,
            lengths,
        )?;
        let cutoff = if trimmed {
            Some(
                start
                    .checked_add(i64::try_from(movie.duration())?)
                    .ok_or(Fault("timing"))?,
            )
        } else {
            None
        };
        self.bytes = 0;
        let mut part = Pending {
            start,
            blocked: self.blocked.take(),
            interrupted: std::mem::take(&mut self.interrupted),
            began: self.began.take().ok_or(INTERRUPTED)?,
            movie,
            source_audio: 0,
            holds,
            waiting: observe::start("archive_audio"),
        };
        if keep_ordered_prefix
            && !trimmed
            && let Some(end) = boundary
            && self.audio.awaiting_packet(end)
        {
            self.delayed = Some((
                Instant::now() + Duration::from_millis(audio::MAX_WAIT_MS),
                end,
                Box::new(part),
            ));
        } else {
            self.attach_sound(&mut part)?;
            self.send(tx, part)?;
        }
        if trimmed {
            self.audio.discontinuity();
            self.interrupted = true;
        }
        Ok(live_end.or(cutoff))
    }

    fn attach_sound(&mut self, part: &mut Pending) -> Result<()> {
        let used = self.audio.coverage.used;
        part.movie.sound = self.audio.take(part.start, part.movie.duration())?;
        part.source_audio = self.audio.coverage.used.saturating_sub(used);
        std::mem::replace(&mut part.waiting, observe::start("queue_wait")).end(None, 0);
        Ok(())
    }

    fn release(&mut self, tx: &mpsc::Sender<Pending>, now: Option<Instant>) -> Result<()> {
        if let Some((deadline, end, _)) = &self.delayed
            && now.is_some_and(|at| at < *deadline)
            && self.audio.awaiting_packet(*end)
        {
            return Ok(());
        }
        if let Some((_, _, mut part)) = self.delayed.take() {
            self.attach_sound(&mut part)?;
            self.send(tx, *part)?;
        }
        Ok(())
    }

    fn send(&mut self, tx: &mpsc::Sender<Pending>, part: Pending) -> Result<()> {
        tx.try_send(part).map_err(|error| match error {
            mpsc::error::TrySendError::Full(group) => {
                self.unsent = Some(Box::new(group));
                Fault("slow")
            }
            mpsc::error::TrySendError::Closed(_) => INTERRUPTED,
        })
    }

    fn enough(&self, boundary: i64) -> bool {
        self.frames.len() >= 2
            && boundary.saturating_sub(self.frames[0].time) >= 135_000
            && self.frames.last().is_some_and(|f| f.time < boundary)
            && self.frames.windows(2).all(|v| v[0].time < v[1].time)
    }

    fn accept(&mut self, media: &Demuxed, f: VideoFrame, tx: &mpsc::Sender<Pending>) -> Result<()> {
        if f.loss() != 0 {
            return Err(self.loss());
        }
        let key = f.is_random_access_point();
        if key {
            self.finish(tx, Some(f.timestamp().timestamp()))?;
            let Some(ParametersRef::Video(p)) = media.streams()[f.stream_id()].parameters() else {
                return Err(Fault("codec"));
            };
            self.format = Some(Format::sample_entry(
                &p.mp4_sample_entry().build().map_err(|_| Fault("codec"))?,
            )?);
            self.hint = p
                .frame_rate()
                .and_then(|(a, b)| (i64::from(a) * 90000).checked_div(i64::from(b)));
        } else if self.frames.is_empty() {
            return Ok(());
        } else if f.has_new_parameters() {
            return Err(Fault("changed_profile"));
        }
        let time = f.timestamp().timestamp();
        let data = Bytes::from(f.into_data());
        self.push(time, key, data)
    }

    fn push(&mut self, time: i64, key: bool, data: Bytes) -> Result<()> {
        self.bytes += data.len();
        if data.len() > MAX_FRAME || self.bytes > 60 * 1024 * 1024 || self.frames.len() >= 1800 {
            return Err(Fault("size"));
        }
        self.began.get_or_insert_with(Instant::now);
        self.frames.push(Frame { time, key, data });
        Ok(())
    }
}

type Route = (Url, Option<Credentials>);

/// Opens the first address that plays. Only the last one gets the full wait.
async fn open(routes: Vec<Route>, group: &Arc<SessionGroup>) -> Result<Demuxed> {
    let mut failure = LINK;
    let last = routes.len().saturating_sub(1);
    for (index, (url, credentials)) in routes.into_iter().enumerate() {
        let wait = Duration::from_secs(if index == last { 14 } else { 6 });
        match timeout(wait, connect(url, credentials, group.clone())).await {
            Ok(Ok(media)) => return Ok(media),
            Ok(Err(error)) => failure = error,
            Err(_) => failure = Fault("timeout"),
        }
    }
    Err(failure)
}

async fn routes(service: &Service, raw: &str) -> Result<(Vec<Route>, Option<vivint::Link>)> {
    if !raw.starts_with("vivint:") {
        return Ok((vec![endpoint(raw, service.access.laboratory())?], None));
    }
    let found = service.vivint.routes(raw).await?;
    let routes = found.addresses.iter().map(|a| endpoint(a, false));
    Ok((routes.collect::<Result<_>>()?, Some(found.link)))
}

async fn unlinked(link: &mut Option<vivint::Link>) {
    match link {
        Some(link) => link.removed().await,
        None => std::future::pending().await,
    }
}

async fn receive(
    service: &Service,
    raw: &str,
    limit: Option<Duration>,
    mut stop: watch::Receiver<bool>,
    tx: mpsc::Sender<Pending>,
    purpose: Purpose,
) -> Result<()> {
    if raw.starts_with("ring:") {
        return Box::pin(service.ring.receive(raw, limit, stop, tx, purpose)).await;
    }
    let preview = matches!(purpose, Purpose::Preview);
    drop(purpose.begin().await);
    let (routes, mut link) = tokio::select! {
        _=stop.wait_for(|v|*v)=>return Ok(()),
        found=routes(service,raw)=>found?,
    };
    let group = Arc::new(SessionGroup::default());
    let mut pending = Group::default();
    let capture = async {
        let opening = observe::start("connect");
        let mut media = tokio::select! {
            _=stop.wait_for(|v|*v)=>return Ok(()),
            result=open(routes,&group)=>opening.result(result)?,
        };
        let mut first = Some(observe::start("first_keyframe"));
        let timer = sleep(limit.unwrap_or(Duration::from_hours(24)));
        tokio::pin!(timer);
        let mut deadline = tokio::time::Instant::now() + Duration::from_secs(18);
        loop {
            tokio::select! {
                biased;
                _=stop.changed()=>break,
                ()=unlinked(&mut link)=>return pending.finish(&tx,None).and(Err(Fault("vivint_expired"))),
                ()=&mut timer, if limit.is_some()=>break,
                item=tokio::time::timeout_at(deadline,media.next())=>{
                    match item {
                        Ok(Some(Ok(CodecItem::VideoFrame(frame))))=>{
                            if preview && !pending.frames.is_empty() && (frame.is_random_access_point() || pending.enough(frame.timestamp().timestamp())){
                                if frame.loss()!=0{return Err(Fault("loss"))}
                                return pending.finish(&tx,Some(frame.timestamp().timestamp()))
                            }
                            if frame.is_random_access_point() && let Some(watch)=first.take(){watch.end(None,0);}
                            pending.accept(&media,frame,&tx)?;
                            if !pending.frames.is_empty(){deadline=tokio::time::Instant::now()+Duration::from_secs(12);}
                        }
                        Ok(Some(Ok(_)))=>{}
                        failure=>{
                            let error=match failure {
                                Err(_)=>Fault("timeout"),
                                Ok(Some(Err(e)))=>stream_error(&e),
                                _=>STREAM,
                            };
                            if let Some(watch)=first.take(){watch.end(Some(error.0),0);}
                            if (!preview || pending.frames.len()>=2) && matches!(error.0,"stream"|"timeout"){
                                pending.finish(&tx,None)?;
                            }
                            return Err(error);
                        }
                    }
                }
            }
        }
        pending.finish(&tx, None)
    };
    let result = capture.await;
    pending.drain(tx).await?;
    if !matches!(
        timeout(Duration::from_secs(3), group.await_teardown()).await,
        Ok(Ok(()))
    ) && result.is_ok()
    {
        return Err(Fault("teardown"));
    }
    result
}

pub(super) async fn sample(service: &Service, raw: &str) -> Result<(Movie, bool)> {
    let (_guard, stop) = watch::channel(false);
    let (tx, mut rx) = mpsc::channel(1);
    let ended = match receive(
        service,
        raw,
        Some(Duration::from_secs(18)),
        stop,
        tx,
        Purpose::Preview,
    )
    .await
    {
        Ok(()) => false,
        Err(Fault("stream" | "timeout")) if !rx.is_empty() => true,
        Err(error) => return Err(error),
    };
    let group = rx.try_recv().map_err(|_| Fault("no_video"))?;
    group.waiting.end(None, 0);
    Ok((group.movie, ended))
}

#[derive(Clone, Default, Serialize)]
pub(super) struct State {
    session: i64,
    phase: &'static str,
    began: u64,
    seconds: u64,
    saved: usize,
    watch: bool,
    groups: i64,
    interruptions: usize,
    duration: u64,
    recorded: u64,
    recorded_audio_ticks: u64,
    recorded_fill_ticks: u64,
    recorded_hold_ticks: u64,
    recorded_no_audio_ticks: u64,
    last_motion_ms: Option<u64>,
    last: Option<i64>,
    error: Option<&'static str>,
    retry_after: u64,
    audio: bool,
    live: bool,
    #[serde(skip)]
    audio_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_group_ms: Option<u64>,
    #[serde(skip)]
    frames: u64,
    #[serde(skip)]
    received_bytes: u64,
    #[serde(skip)]
    queue_peak: usize,
    #[serde(skip)]
    verify_us: u64,
}

impl State {
    fn archive(&mut self, clip: &library::Clip, movie: &Movie, source_audio: u64) {
        self.recorded += movie.duration();
        if let Some(timing) = &clip.timing {
            self.recorded_hold_ticks += timing.holds.iter().map(|[a, b]| b - a).sum::<u64>();
            if timing.silent {
                self.recorded_no_audio_ticks += movie.duration();
            }
            self.interruptions += usize::from(!timing.holds.is_empty());
        }
        let sound = movie.sound.as_ref().map_or(0, |s| u64::from(s.ticks()));
        self.recorded_audio_ticks += source_audio;
        self.recorded_fill_ticks += sound.saturating_sub(source_audio);
        self.last = Some(clip.id);
        self.saved += 1;
    }

    fn progress(
        &mut self,
        movie: &Movie,
        len: usize,
        audio_bytes: usize,
        verify_us: u64,
        queued: usize,
        last_motion: Option<u64>,
    ) {
        if self.phase != "stopping" {
            self.phase = if self.watch { "viewing" } else { "recording" };
        }
        self.groups += 1;
        self.last_group_ms = Some(library::now());
        if last_motion.is_some() {
            self.last_motion_ms = last_motion;
        }
        self.frames += movie.frames.len() as u64;
        self.received_bytes += len as u64;
        self.audio = audio_bytes > 0;
        self.audio_bytes += audio_bytes as u64;
        self.verify_us = self.verify_us.saturating_add(verify_us);
        self.queue_peak = self.queue_peak.max(queued);
        self.duration += movie.duration();
    }
}

#[derive(Default)]
struct Continuity {
    video_end: Option<i64>,
    arrival_end: Option<Instant>,
    gap_ticks: u64,
    key_wait_ticks: u64,
    blocked_frames: u64,
    clock_reversals: u64,
    retries: u64,
    reconnections: u64,
    reconnect: Duration,
}

impl Continuity {
    fn retry(&mut self) {
        self.retries += 1;
        self.video_end = None;
    }

    fn boundary(&self, start: i64, arrived: Instant, lost: bool) -> library::Timing {
        let (before_ms, interrupted) = match (self.video_end, self.arrival_end) {
            (Some(end), _) => (start.abs_diff(end).div_ceil(90), start != end || lost),
            (_, Some(end)) => (
                observe::millis(arrived.saturating_duration_since(end)),
                true,
            ),
            _ => (0, lost),
        };
        library::Timing {
            start_ms: library::now().saturating_sub(observe::millis(arrived.elapsed())),
            end_ms: None,
            before_ms: if self.video_end.is_some_and(|end| start < end) {
                0
            } else {
                before_ms
            },
            interrupted,
            fill_ms: 0,
            holds: Vec::new(),
            silent: false,
        }
    }

    fn group(&mut self, start: i64, ticks: u64, arrived: Instant, blocked: Option<Blocked>) {
        if let Some(end) = self.video_end {
            if start < end {
                self.clock_reversals += 1;
            } else {
                self.gap_ticks = self.gap_ticks.saturating_add(start.abs_diff(end));
                if let Some(wait) = blocked {
                    self.blocked_frames += wait.frames;
                    let ticks = start.abs_diff(wait.first.clamp(end, start));
                    self.key_wait_ticks = self.key_wait_ticks.saturating_add(ticks);
                }
            }
        } else if let Some(end) = self.arrival_end {
            self.reconnections += 1;
            self.reconnect += arrived.saturating_duration_since(end);
        }
        self.video_end = start.checked_add_unsigned(ticks);
        self.arrival_end = arrived.checked_add(Duration::from_micros(ticks * 100 / 9));
    }
}

struct Job {
    state: State,
    continuity: Continuity,
    cancel: Option<watch::Sender<bool>>,
    recent: Option<Segment>,
    viewers: HashMap<u64, Instant>,
    feed: Option<live::Feed>,
    save_from: Option<Instant>,
}

impl Job {
    fn join(&mut self, handle: u64) -> Result<State> {
        if self.feed.is_some() {
            self.sweep(Instant::now());
        }
        if self.state.phase == "stopping" || (self.state.watch && self.viewers.is_empty()) {
            return Err(Fault("recording"));
        }
        if self.state.watch || self.feed.is_some() {
            if self.viewers.len() >= 32 && !self.viewers.contains_key(&handle) {
                return Err(Fault("busy"));
            }
            self.viewers.insert(handle, Instant::now());
        }
        Ok(self.state.clone())
    }

    fn viewer(&mut self, session: i64, handle: u64) -> Result<&live::Feed> {
        let now = Instant::now();
        self.sweep(now);
        if self.state.session != session || self.cancel.is_none() || self.state.phase == "stopping"
        {
            return Err(Fault("changed"));
        }
        let feed = self.feed.as_ref().ok_or(Fault("changed"))?;
        let seen = self.viewers.get_mut(&handle).ok_or(Fault("changed"))?;
        *seen = now;
        Ok(feed)
    }

    fn sweep(&mut self, now: Instant) {
        self.viewers
            .retain(|_, t| now.saturating_duration_since(*t) < Duration::from_secs(25));
        if self.state.watch
            && self.viewers.is_empty()
            && let Some(cancel) = &self.cancel
        {
            self.state.phase = "stopping";
            cancel.send_replace(true);
        }
    }
}

#[derive(Clone)]
pub(super) struct Segment {
    pub(super) id: i64,
    pub(super) codec: String,
    pub(super) bytes: Bytes,
    pub(super) poster: Bytes,
}

#[derive(Default)]
pub(super) struct Jobs(Mutex<HashMap<i64, Job>>);

impl Jobs {
    pub(super) fn talk(&self, id: i64, speech: talk::Speech) -> Result<()> {
        self.guard()?
            .get_mut(&id)
            .ok_or(Fault("changed"))?
            .viewer(speech.session, speech.viewer)?
            .speaker()?
            .apply(speech, Instant::now())
    }

    pub(super) fn opening(
        &self,
        id: i64,
        state: &State,
        viewer: u64,
    ) -> Result<Option<(Part, &'static str)>> {
        if !state.live || !matches!(state.phase, "viewing" | "recording") {
            return Ok(None);
        }
        let feed = self
            .guard()?
            .get_mut(&id)
            .ok_or(Fault("changed"))?
            .viewer(state.session, viewer)?
            .clone();
        let Some(part) = feed.opening() else {
            return Ok(None);
        };
        let talk = feed.speaker()?.status(viewer, Instant::now());
        Ok(Some((part, talk)))
    }

    pub(super) async fn view(
        &self,
        id: i64,
        session: i64,
        viewer: u64,
        after: u64,
    ) -> Result<Option<(live::Part, &'static str)>> {
        let feed = self
            .guard()?
            .get_mut(&id)
            .ok_or(Fault("changed"))?
            .viewer(session, viewer)?
            .clone();
        let Some(part) = feed.read(after).await else {
            return Ok(None);
        };
        let speaker = self
            .guard()?
            .get_mut(&id)
            .ok_or(Fault("changed"))?
            .viewer(session, viewer)?
            .speaker()?
            .status(viewer, Instant::now());
        Ok(Some((part, speaker)))
    }

    async fn expire(&self, id: i64, session: i64) {
        loop {
            sleep(Duration::from_secs(5)).await;
            let Ok(mut jobs) = self.guard() else { break };
            let Some(job) = jobs.get_mut(&id) else { break };
            if job.state.session != session || job.cancel.is_none() {
                break;
            }
            job.sweep(Instant::now());
        }
    }

    fn guard(&self) -> Result<MutexGuard<'_, HashMap<i64, Job>>> {
        self.0.lock().map_err(|_| INTERRUPTED)
    }

    pub(super) fn idle<T>(&self, id: i64, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut jobs = self.guard()?;
        if jobs.get(&id).is_some_and(|j| j.cancel.is_some()) {
            return Err(Fault("recording"));
        }
        let result = operation()?;
        jobs.remove(&id);
        Ok(result)
    }

    pub(super) fn permit_preview(&self, db: &library::Library, raw: &str) -> Result<()> {
        let jobs = self.guard()?;
        if jobs.values().filter(|job| job.cancel.is_some()).count() >= ACTIVE {
            return Err(Fault("busy"));
        }
        for (&id, job) in jobs.iter() {
            if (job.cancel.is_some() || job.state.retry_after > library::now())
                && db.source(id)?.2 == raw
            {
                return Err(if job.cancel.is_some() {
                    Fault("recording")
                } else {
                    Fault("cooldown")
                });
            }
        }
        Ok(())
    }

    pub(super) fn discard(&self, id: i64, operation: impl FnOnce() -> Result<()>) -> Result<()> {
        let jobs = self.guard()?;
        if jobs.get(&id).is_some_and(|j| j.cancel.is_some()) {
            return Err(Fault("recording"));
        }
        operation()
    }

    pub(super) fn change_storage(&self, op: impl FnOnce() -> Result<()>) -> Result<()> {
        let jobs = self.guard()?;
        if jobs
            .values()
            .any(|job| job.cancel.is_some() && !job.state.watch)
        {
            return Err(Fault("recording"));
        }
        op()
    }

    pub(super) fn diagnostics(&self) -> Option<Vec<serde_json::Value>> {
        let jobs = self.0.try_lock().ok()?;
        let mut result = jobs
            .iter()
            .filter(|(_, job)| job.cancel.is_some())
            .map(|(&id, job)| {
                let s = &job.state;
                let mut row = serde_json::json!({
                    "camera": id, "state": s.phase, "session": s.session,
                    "started_ms": s.began, "last_group_ms": s.last_group_ms,
                    "frames": s.frames, "video_bytes": s.received_bytes, "audio_bytes": s.audio_bytes,
                    "queue_peak": s.queue_peak, "groups": s.groups,
                    "interruptions": s.interruptions, "error": s.error,
                    "verification_us": s.verify_us, "watch": s.watch,
                    "viewers": job.viewers.len()
                });
                if let Some(feed) = &job.feed {
                    let continuity = &job.continuity;
                    row["video_gap_ms"] = (continuity.gap_ticks / 90).into();
                    row["video_hold_ms"]=(s.recorded_hold_ticks/90).into();
                    row["missing_audio_ms"]=(s.recorded_no_audio_ticks/90).into();
                    row["key_wait_ms"] = (continuity.key_wait_ticks / 90).into();
                    row["blocked_frames"] = continuity.blocked_frames.into();
                    row["clock_reversals"] = continuity.clock_reversals.into();
                    row["retries"] = continuity.retries.into();
                    row["reconnections"] = continuity.reconnections.into();
                    row["reconnect_ms"] = observe::millis(continuity.reconnect).into();
                    let (sound, total, video) = feed.coverage();
                    row["ring_video"] = serde_json::json!(video);
                    if let Some(end) = feed.last_end() {
                        row["last_ring_end"] = serde_json::json!(end);
                    }
                    row["live_audio_ms"] = (sound.used / 48).into();
                    row["live_fill_ms"] = (total.saturating_sub(sound.used) / 48).into();
                    row["audio_gap_ms"] = (sound.gap / 48).into();
                    row["audio_late_ms"] = (sound.late / 48).into();
                    row["audio_skew_ms"] = (sound.skew / 48).into();
                }
                row
            })
            .collect::<Vec<_>>();
        result.sort_by_key(|r| r["camera"].as_i64());
        Some(result)
    }

    pub(super) fn states(&self) -> Result<HashMap<i64, State>> {
        Ok(self
            .guard()?
            .iter()
            .map(|(&id, job)| (id, job.state.clone()))
            .collect())
    }

    fn capture_target(&self, id: i64, began: Instant) -> Result<Option<library::Target>> {
        let jobs = self.guard()?;
        let job = jobs.get(&id).ok_or(INTERRUPTED)?;
        if job.state.watch || job.save_from.is_some_and(|at| began < at) {
            return Ok(None);
        }
        Ok(Some(library::Target::Capture(id, job.state.session)))
    }

    pub(super) fn recent(&self, id: i64) -> Result<Option<Segment>> {
        Ok(self
            .guard()?
            .get(&id)
            .filter(|job| !job.state.live)
            .and_then(|job| job.recent.clone()))
    }

    pub(super) fn group(
        &self,
        id: i64,
        session: i64,
        viewer: u64,
        after: u64,
    ) -> Result<Option<Segment>> {
        let mut jobs = self.guard()?;
        let job = jobs.get_mut(&id).ok_or(Fault("changed"))?;
        job.viewer(session, viewer)?;
        Ok(job
            .recent
            .as_ref()
            .filter(|s| u64::try_from(s.id).is_ok_and(|n| n > after))
            .cloned())
    }
}
impl Service {
    pub(super) fn save_view(&self, id: i64, session: i64, viewer: u64) -> Result<State> {
        let mut jobs = self.jobs.guard()?;
        let job = jobs.get_mut(&id).ok_or(Fault("changed"))?;
        job.viewer(session, viewer)?;
        if !job.state.watch {
            return Err(Fault("recording"));
        }
        self.library.room(1024 * 1024)?;
        job.save_from = Some(Instant::now());
        job.state.watch = false;
        job.state.phase = "recording";
        Ok(job.state.clone())
    }

    fn validate_capture(&self, brand: &str, method: &str, raw: &str, setting: &str) -> Result<()> {
        if method == "files" {
            return Err(LINK);
        }
        if brand == "ring" && method == "ringLive" && raw.starts_with("ring:") {
            self.ring.connected()?;
        } else if brand == "vivint" && method == "vivintLive" && raw.starts_with("vivint:") {
            self.vivint.linked()?;
        } else {
            validate(brand, method, raw, self.access.laboratory())?;
        }
        mode(brand, method, setting)
    }

    pub(super) fn start(
        self: &Arc<Self>,
        id: i64,
        seconds: u64,
        watch: bool,
        viewer: Option<u64>,
    ) -> Result<State> {
        if viewer == Some(0) || (viewer.is_some() && watch && !matches!(seconds, 30 | 600)) {
            return Err(Fault("input"));
        }
        let mut jobs = self.jobs.guard()?;
        if let Some(existing) = jobs.get_mut(&id).filter(|j| j.cancel.is_some()) {
            if watch && let Some(handle) = viewer {
                return existing.join(handle);
            }
            return Err(Fault("recording"));
        }
        if jobs.values().filter(|j| j.cancel.is_some()).count() >= ACTIVE {
            return Err(Fault("busy"));
        }
        let (brand, method, raw, setting) = self.library.source(id)?;
        self.validate_capture(&brand, &method, &raw, &setting)?;
        let live = raw.starts_with("ring:") && method == "ringLive";
        if live && watch && viewer.is_none() {
            return Err(Fault("input"));
        }
        if !live && viewer.is_some() && (!watch || seconds != 30) {
            return Err(Fault("input"));
        }
        let limit = capture_limit(&brand, &setting, live, seconds)?;
        let began = library::now();
        if jobs.get(&id).is_some_and(|j| j.state.retry_after > began) {
            return Err(Fault("cooldown"));
        }
        if watch && limit.is_none() {
            return Err(Fault("limit"));
        }
        if !watch {
            self.library.room(1024 * 1024)?;
        }
        let session = self.library.session(id, limit.is_none())?;
        let state = State {
            session,
            phase: "connecting",
            began,
            seconds,
            watch,
            live,
            ..State::default()
        };
        let (cancel, stop) = watch::channel(false);
        jobs.insert(
            id,
            Job {
                state: state.clone(),
                cancel: Some(cancel),
                recent: None,
                viewers: viewer.into_iter().map(|v| (v, Instant::now())).collect(),
                feed: live.then(live::Feed::default),
                continuity: Continuity::default(),
                save_from: None,
            },
        );
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let result = tokio::select! {
                () = service.jobs.expire(id, session), if live => Err(INTERRUPTED),
                outcome = service.capture(id, &raw, limit, stop) => outcome,
            };
            service.finish_job(
                id,
                result,
                !live && (brand == "ring" || (brand == "eufy" && setting != "continuous")),
            );
        });
        Ok(state)
    }

    fn finish_job(&self, id: i64, result: Result<()>, rest: bool) {
        if let Ok(mut jobs) = self.jobs.guard()
            && let Some(job) = jobs.get_mut(&id)
        {
            let stopped = job.cancel.take().is_some_and(|s| *s.borrow());
            job.state.phase = "finished";
            job.recent = None;
            if let Some(feed) = job.feed.take() {
                feed.close();
            }
            job.viewers.clear();
            if result.is_err() || (job.state.groups == 0 && !stopped) {
                job.state.phase = "error";
                let reason = result.err().unwrap_or(Fault("no_video")).0;
                observe::incident("capture", reason, Some(id));
                job.state.error = Some(reason);
                if let Err(e) = self.library.pause(id) {
                    job.state.error = Some(e.0);
                }
            } else {
                job.state.error = None;
            }
            if job.state.groups > 0 && rest {
                job.state.retry_after = library::now() + 120_000;
            }
        }
        self.finished.notify_one();
    }

    async fn capture(
        self: &Arc<Self>,
        id: i64,
        raw: &str,
        limit: Option<Duration>,
        mut stop: watch::Receiver<bool>,
    ) -> Result<()> {
        let mut backoff = 0;
        let mut last_recorded = 0;
        let mut pending = Vec::new();
        let result = loop {
            if *stop.borrow() {
                break Ok(());
            }
            let (source, completed) = self.attempt(id, raw, limit, stop.clone(), pending).await?;
            pending = completed;
            let Err(e) = source else { break Ok(()) };
            if *stop.borrow() && matches!(e.0, "stream" | "timeout") {
                break Ok(());
            }
            if limit.is_some() {
                break Err(e);
            }
            let ring = raw.starts_with("ring:");
            let progress = if ring {
                let jobs = self.jobs.guard()?;
                let recorded = jobs.get(&id).ok_or(INTERRUPTED)?.state.recorded;
                let progress = recorded.saturating_sub(last_recorded);
                last_recorded = recorded;
                progress
            } else {
                0
            };
            let Some(delay) = retry_after(e, ring, backoff, progress) else {
                break Err(e);
            };
            backoff = delay;
            if backoff > 0 {
                self.finish_clip(id, &mut pending).await?;
            }
            if *stop.borrow() {
                break Ok(());
            }
            observe::incident("retry", e.0, Some(id));
            {
                let mut jobs = self.jobs.guard()?;
                let j = jobs.get_mut(&id).ok_or(INTERRUPTED)?;
                j.continuity.retry();
                j.state.phase = "retrying";
                j.state.interruptions += 1;
                j.state.error = Some(e.0);
                j.recent = None;
                if let Some(feed) = &j.feed {
                    feed.interrupt();
                }
            }
            if backoff > 0 {
                tokio::select! {
                    _=stop.changed()=>return Ok(()),
                    ()=sleep(Duration::from_secs(backoff))=>{},
                }
            }
        };
        self.finish_clip(id, &mut pending).await?;
        result
    }

    async fn finish_clip(&self, id: i64, parts: &mut Vec<library::Clip>) -> Result<()> {
        if parts.len() < 2 {
            parts.clear();
            return Ok(());
        }
        let pieces = std::mem::take(parts);
        let amount = pieces.len();
        let db = self.library.clone();
        let Some(clip) = tokio::task::spawn_blocking(move || db.consolidate(&pieces)).await??
        else {
            return Ok(());
        };
        let mut jobs = self.jobs.guard()?;
        let job = jobs.get_mut(&id).ok_or(INTERRUPTED)?;
        job.state.saved -= amount - 1;
        job.state.last = Some(clip.id);
        Ok(())
    }

    async fn attempt(
        self: &Arc<Self>,
        id: i64,
        raw: &str,
        limit: Option<Duration>,
        stop: watch::Receiver<bool>,
        mut previous: Vec<library::Clip>,
    ) -> Result<(Result<()>, Vec<library::Clip>)> {
        let (tx, rx) = mpsc::channel(3);
        let feed = self.jobs.guard()?.get(&id).ok_or(INTERRUPTED)?.feed.clone();
        let read = |ready| {
            let purpose = Purpose::Capture { ready, feed };
            Box::pin(receive(self, raw, limit, stop, tx, purpose))
        };
        let store = self.save_groups(id, raw, rx);
        run_attempt(read, self.finish_clip(id, &mut previous), store).await
    }

    async fn save_groups(
        self: &Arc<Self>,
        id: i64,
        raw: &str,
        mut rx: mpsc::Receiver<Pending>,
    ) -> Result<Vec<library::Clip>> {
        let mut detector = crate::motion::Detector::default();
        let mut parts = Vec::new();
        let mut profile = None;
        let (mut size, mut ticks) = (0, 0);
        while let Some(part) = rx.recv().await {
            let start = part.start;
            let started = part.began;
            let movie = part.movie;
            let interrupted = part.interrupted;
            part.waiting.end(None, 0);
            let queued = rx.len() + 1;
            let len = movie.frames.iter().map(|f| f.data.len()).sum::<usize>();
            let audio_bytes = movie
                .sound
                .as_ref()
                .map_or(0, crate::media::sound::Sound::bytes);
            let audio = audio_bytes > 0;
            let mut timing = self
                .jobs
                .guard()?
                .get(&id)
                .ok_or(INTERRUPTED)?
                .continuity
                .boundary(start, started, interrupted || part.blocked.is_some());
            if !part.holds.is_empty() {
                observe::incident("ring_peer", "clock_hold", Some(id));
            }
            if timing.interrupted
                || size + len + audio_bytes > 64 * 1024 * 1024
                || ticks + movie.duration() > 120 * 90000
                || parts.len() >= 300
                || profile.as_ref().is_some_and(|(format, has_sound)| {
                    *format != movie.format || *has_sound != audio
                })
            {
                self.finish_clip(id, &mut parts).await?;
                profile = None;
                size = 0;
                ticks = 0;
            }
            profile.get_or_insert_with(|| (movie.format.clone(), audio));
            size += len + audio_bytes;
            ticks += movie.duration();
            let began = std::time::Instant::now();
            let preview = self.examine(&movie, true).await?;
            let verify_us = began.elapsed().as_micros().try_into().unwrap_or(u64::MAX);
            let (motion, last_motion) = detector.group(
                &movie,
                &preview.samples,
                start,
                started,
                interrupted || part.blocked.is_some(),
                &part.holds,
            );
            let packet = Bytes::from(observe::start("live_pack").result(movie.stream())?);
            let codec = movie.codecs();
            let stored = if let Some(target) = self.jobs.capture_target(id, started)? {
                let mut checked = preview.archive(&movie)?;
                checked.motion = motion;
                timing.fill_ms = movie.sound.as_ref().map_or(0, |s| {
                    u64::from(s.ticks())
                        .saturating_sub(part.source_audio)
                        .div_ceil(48)
                });
                timing.holds = part.holds;
                timing.silent = raw.starts_with("ring:") && !audio;
                checked.timing = Some(timing);
                Some(self.publish(target, checked).await?)
            } else {
                None
            };
            let mut jobs = self.jobs.guard()?;
            let job = jobs.get_mut(&id).ok_or(INTERRUPTED)?;
            if job.state.live {
                job.continuity
                    .group(start, movie.duration(), started, part.blocked);
            }
            job.state
                .progress(&movie, len, audio_bytes, verify_us, queued, last_motion);
            job.state.interruptions += usize::from(interrupted);
            if let Some(clip) = stored {
                job.state.archive(&clip, &movie, part.source_audio);
                if last_motion.is_some() {
                    self.alerts.motion(id);
                }
                parts.push(clip);
            }
            job.state.error = None;
            job.recent = Some(Segment {
                id: job.state.groups,
                codec,
                bytes: packet,
                poster: preview.poster,
            });
        }
        Ok(parts)
    }

    pub(super) fn stop(&self, id: i64, expected: i64, viewer: Option<u64>) -> Result<()> {
        let mut jobs = self.jobs.guard()?;
        let job = jobs
            .get_mut(&id)
            .filter(|job| job.state.session == expected)
            .ok_or(Fault("changed"))?;
        if let Some(handle) = viewer {
            if job.viewers.remove(&handle).is_none() {
                return Err(Fault("changed"));
            }
            if let Some(feed) = &job.feed {
                feed.speaker()?.leave(handle);
            }
            if !job.state.watch || !job.viewers.is_empty() {
                return Ok(());
            }
        } else if job.state.watch && !job.viewers.is_empty() {
            return Err(Fault("changed"));
        }
        if !job.state.watch {
            self.library.pause(id)?;
        }
        if let Some(job) = jobs.get_mut(&id)
            && let Some(s) = &job.cancel
        {
            job.state.phase = "stopping";
            s.send_replace(true);
        }
        Ok(())
    }

    pub(super) async fn drain(&self) -> Result<()> {
        loop {
            let wait = self.finished.notified();
            if self.jobs.guard()?.values().all(|job| job.cancel.is_none()) {
                return Ok(());
            }
            wait.await;
        }
    }

    pub(super) fn stop_all(&self) {
        if let Ok(mut jobs) = self.jobs.guard() {
            for job in jobs.values_mut() {
                if let Some(s) = &job.cancel {
                    s.send_replace(true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn shared_view() -> Job {
        Job {
            state: State {
                session: 42,
                phase: "viewing",
                watch: true,
                live: true,
                ..State::default()
            },
            cancel: Some(watch::channel(false).0),
            recent: None,
            viewers: HashMap::from([(10, Instant::now())]),
            feed: Some(live::Feed::default()),
            continuity: Continuity::default(),
            save_from: None,
        }
    }

    #[test]
    fn a_busy_ring_account_defers_recording_but_a_revoked_one_stops() {
        assert_eq!(retry_after(Fault("busy"), true, 0, 90_000 * 90), Some(2));
        assert_eq!(retry_after(Fault("busy"), true, 2, 0), Some(4));
        for reason in [
            "ring_expired",
            "ring_blocked",
            "ring_owner",
            "storage",
            "capacity",
        ] {
            assert_eq!(retry_after(Fault(reason), true, 0, 0), None);
        }
    }

    #[tokio::test]
    async fn slow_consolidation_cannot_overflow_the_next_capture() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(3);
        let gate = tokio::sync::Notify::new();
        let mut attempt = std::pin::pin!(run_attempt(
            |ready| async move {
                let purpose = Purpose::Capture { ready, feed: None };
                assert!(purpose.begin().await.is_none());
                for i in 0..4 {
                    tx.try_send(i).map_err(|_| Fault("slow"))?;
                    tokio::task::yield_now().await;
                }
                Ok(())
            },
            async {
                gate.notified().await;
                Ok(())
            },
            async {
                let mut groups = Vec::new();
                while let Some(group) = rx.recv().await {
                    groups.push(group);
                }
                assert_eq!(groups, [0, 1, 2, 3]);
                Ok(Vec::new())
            },
        ));
        for _ in 0..6 {
            assert!(futures::poll!(&mut attempt).is_pending());
        }
        gate.notify_one();
        let (source, _) = attempt.await?;
        source
    }

    #[tokio::test]
    async fn the_next_address_is_tried_when_the_first_cannot_play() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listen = || tokio::net::TcpListener::bind("127.0.0.1:0");
        let (missing, guarded) = (listen().await?, listen().await?);
        let mut routes = Vec::new();
        for server in [&missing, &guarded] {
            routes.push(endpoint(
                &format!("rtsp://{}/live", server.local_addr()?),
                true,
            )?);
        }
        let answer = |server: tokio::net::TcpListener, status: &'static str| async move {
            let (mut socket, _) = server.accept().await?;
            let mut request = [0; 1024];
            let size = socket.read(&mut request).await?;
            assert!(request[..size].starts_with(b"DESCRIBE "));
            let reply = format!("RTSP/1.0 {status}\r\nCSeq: 1\r\n\r\n");
            socket.write_all(reply.as_bytes()).await?;
            Ok::<_, Fault>(())
        };
        let group = Arc::new(SessionGroup::default());
        let exchange = async {
            tokio::join!(
                answer(missing, "404 Not Found"),
                answer(guarded, "403 Forbidden"),
                open(routes, &group),
            )
        };
        let (first, second, opened) = timeout(Duration::from_secs(5), exchange)
            .await
            .map_err(|_| Fault("test_second_address_not_tried"))?;
        first.and(second)?;
        assert!(matches!(opened, Err(Fault("denied"))));
        Ok(())
    }

    #[tokio::test]
    async fn reconnect_overlaps_consolidation_but_publication_waits() -> Result<()> {
        use std::cell::Cell;
        let connected = Cell::new(false);
        let published = Cell::new(false);
        let gate = tokio::sync::Notify::new();
        let mut attempt = std::pin::pin!(run_attempt(
            |_| async {
                connected.set(true);
                Err(Fault("ring_ended"))
            },
            async {
                gate.notified().await;
                Ok(())
            },
            async {
                published.set(true);
                Ok(Vec::new())
            },
        ));
        assert!(futures::poll!(&mut attempt).is_pending());
        assert!(connected.get());
        assert!(!published.get());
        gate.notify_one();
        let (source, parts) = attempt.await?;
        assert_eq!(source, Err(Fault("ring_ended")));
        assert!(published.get() && parts.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_consolidation_cancels_reception_and_cannot_be_retried_as_a_stream_error() {
        let published = std::cell::Cell::new(false);
        let attempt = run_attempt(
            |_| std::future::pending(),
            async { Err(Fault("storage")) },
            async {
                published.set(true);
                Ok(Vec::new())
            },
        );
        assert!(matches!(attempt.await, Err(Fault("storage"))));
        assert!(!published.get());
    }

    #[test]
    fn diagnostics_separate_missing_video_from_reconnects_and_clock_resets() -> Result<()> {
        let jobs = Jobs::default();
        let mut job = shared_view();
        let now = Instant::now();
        let capture = &mut job.continuity;
        capture.group(90_000, 18_000, now, None);
        capture.group(108_000, 9_000, now + Duration::from_millis(400), None);
        let missed = capture.boundary(130_500, now + Duration::from_millis(520), false);
        assert_eq!(missed.before_ms, 150);
        assert!(missed.interrupted);
        assert!(!capture.boundary(117_000, now, false).interrupted);
        assert!(capture.boundary(116_000, now, false).interrupted);
        assert_eq!(capture.boundary(116_000, now, false).before_ms, 0);
        capture.group(130_500, 4500, now + Duration::from_millis(520), None);
        capture.group(100, 9000, now + Duration::from_millis(700), None);
        let feed = job.feed.as_ref().ok_or(STREAM)?;
        feed.note_end(ring::Termination {
            category: "close_timeout",
            close_code: Some(6),
            at_ms: 812_000,
            input_ms: 700_000,
            stream_ms: 700_000,
            same_session: None,
            talk_negotiated: true,
            since_ping_ms: Some(540),
            since_pong_ms: None,
        });
        feed.interrupt();
        capture.retry();
        capture.retry();
        let reopened = capture.boundary(900_000_000, now + Duration::from_millis(2450), false);
        assert_eq!(reopened.before_ms, 1650);
        assert!(reopened.interrupted);
        capture.group(900_000_000, 9000, now + Duration::from_millis(2450), None);
        capture.group(900_009_000, 9000, now + Duration::from_millis(2700), None);
        jobs.guard()?.insert(7, job);
        let sessions = jobs.diagnostics().ok_or(STREAM)?;
        let row = &sessions[0];
        assert_eq!(row["video_gap_ms"], 150);
        assert_eq!(row["reconnect_ms"], 1650);
        assert_eq!(
            row["last_ring_end"],
            serde_json::json!({"category":"close_timeout","close_code":6,"at_ms":812_000,"input_ms":700_000,"stream_ms":700_000,
                "since_ping_ms":540, "since_pong_ms":null,"same_session":null,"talk_negotiated":true})
        );
        assert_eq!(row["clock_reversals"], 1);
        assert_eq!(row["retries"], 2);
        assert_eq!(row["reconnections"], 1);
        Ok(())
    }

    #[test]
    fn sustained_recording_clears_the_reconnect_penalty() {
        let mut delay = 0;
        for seconds in [720, 720, 720] {
            delay = retry_delay(delay, seconds * 90_000);
            assert_eq!(delay, 0);
        }
        for expected in [2, 4, 8, 16, 32, 60, 60] {
            delay = retry_delay(delay, 0);
            assert_eq!(delay, expected);
        }
        assert_eq!(retry_delay(delay, 30 * 90_000 - 1), 60);
        assert_eq!(retry_delay(delay, 30 * 90_000), 0);
        assert_eq!(retry_delay(0, 0), 2);
    }

    #[test]
    fn live_audio_counters_separate_late_packets_from_missing_input() -> Result<()> {
        let jobs = Jobs::default();
        let job = shared_view();
        let mut stream = live::Stream::new(job.feed.clone().ok_or(STREAM)?);
        jobs.guard()?.insert(7, job);
        let now = Instant::now();
        let stamp = |time| audio::Anchor {
            time,
            arrived: now,
            sender: Some(time),
        };
        let format = Format::h264(
            &[
                0x67, 0x42, 0xc0, 0x0a, 0xa6, 0x9e, 0x84, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0x52, 0x10,
            ],
            &[0x68, 0xce, 0x3c, 0x80],
        )?;
        let key = |time| Frame {
            time,
            key: true,
            data: Bytes::from_static(&[0, 0, 0, 2, 0x65, 5]),
        };
        stream.audio.video(audio::Anchor {
            sender: Some(28_800),
            ..stamp(0)
        });
        stream.picture(&key(0), &format, now)?;
        for i in [0, 1, 5, 6, 7] {
            stream.audio.packet(stamp(i * 960), &[0xf8, 5])?;
        }
        stream.picture(&key(18_000), &format, now)?;
        for i in 8..20 {
            stream.audio.packet(stamp(i * 960), &[0xf8, 5])?;
        }
        stream.picture(&key(36_000), &format, now)?;
        let sessions = jobs.diagnostics().ok_or(STREAM)?;
        let s = &sessions[0];
        assert_eq!(s["live_audio_ms"], 300);
        assert_eq!(s["live_fill_ms"], 100);
        assert_eq!(s["audio_gap_ms"], 60);
        assert_eq!(s["audio_late_ms"], 40);
        assert_eq!(s["audio_skew_ms"], 600);
        Ok(())
    }

    #[test]
    fn a_direct_ring_recorder_has_an_explicit_unbounded_mode() {
        assert_eq!(capture_limit("ring", "", false, 0), Err(Fault("limit")));
        assert_eq!(capture_limit("ring", "", false, 600), Err(Fault("limit")));
        assert_eq!(
            capture_limit("ring", "", true, 30),
            Ok(Some(Duration::from_secs(30)))
        );
        assert_eq!(
            capture_limit("ring", "", true, 600),
            Ok(Some(Duration::from_secs(600)))
        );
        assert_eq!(capture_limit("ring", "", true, 601), Err(Fault("limit")));
        assert_eq!(capture_limit("ring", "", true, 0), Ok(None));
    }

    #[test]
    fn starting_a_recording_excludes_groups_already_in_flight() -> Result<()> {
        let jobs = Jobs::default();
        let now = Instant::now();
        jobs.guard()?.insert(8, shared_view());
        assert!(jobs.capture_target(8, now)?.is_none());
        let boundary = now + Duration::from_millis(70);
        {
            let mut map = jobs.guard()?;
            let job = map.get_mut(&8).ok_or(INTERRUPTED)?;
            job.state.watch = false;
            job.save_from = Some(boundary);
        }
        assert!(jobs.capture_target(8, now)?.is_none());
        assert!(matches!(
            jobs.capture_target(8, boundary)?,
            Some(library::Target::Capture(8, 42))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn direct_media_is_bound_to_the_open_view() -> Result<()> {
        let jobs = Jobs::default();
        let mut job = shared_view();
        job.recent = Some(Segment {
            id: 3,
            codec: "avc1".to_owned(),
            bytes: Bytes::from_static(b"live"),
            poster: Bytes::from_static(b"still"),
        });
        jobs.guard()?.insert(7, job);
        assert!(jobs.recent(7)?.is_none());
        assert!(jobs.view(7, 42, 11, 0).await.is_err());
        assert!(jobs.view(7, 41, 10, 0).await.is_err());
        assert!(jobs.group(7, 42, 11, 0).is_err());
        assert!(jobs.group(7, 41, 10, 0).is_err());
        let got = jobs.group(7, 42, 10, 0)?.ok_or(Fault("missing"))?;
        assert_eq!(got.poster.as_ref(), b"still");
        assert_eq!(got.bytes.as_ref(), b"live");
        assert!(jobs.group(7, 42, 10, 3)?.is_none());
        jobs.guard()?
            .get_mut(&7)
            .ok_or(Fault("missing"))?
            .viewers
            .clear();
        assert!(jobs.group(7, 42, 10, 0).is_err());
        Ok(())
    }

    #[test]
    fn a_late_poll_cannot_rejoin_a_view_after_its_lease() -> Result<()> {
        let mut job = shared_view();
        job.join(11)?;
        job.viewers.insert(
            10,
            Instant::now()
                .checked_sub(Duration::from_secs(26))
                .ok_or(Fault("timing"))?,
        );
        assert!(job.viewer(42, 10).is_err());
        assert!(job.viewer(43, 11).is_err());
        assert!(job.viewer(42, 11).is_ok());
        assert_eq!(job.viewers.len(), 1);
        job.sweep(Instant::now() + Duration::from_secs(26));
        assert!(job.cancel.is_some_and(|tx| *tx.borrow()));
        assert_eq!(job.state.phase, "stopping");
        Ok(())
    }

    #[test]
    fn leaving_and_expiry_do_not_stop_a_shared_recording() -> Result<()> {
        let mut job = shared_view();
        job.join(20)?;
        job.state.watch = false;
        job.state.phase = "recording";
        job.sweep(Instant::now() + Duration::from_secs(30));
        assert!(job.viewers.is_empty());
        assert_eq!(job.state.phase, "recording");
        assert!(job.cancel.as_ref().is_some_and(|tx| !*tx.borrow()));
        job.join(30)?;
        assert!(job.viewer(42, 30).is_ok());
        Ok(())
    }

    #[test]
    fn stream_access_requires_a_private_published_source() {
        assert!(!separate_device(std::net::Ipv4Addr::LOCALHOST.into()));
        let local = "rtsp://192.168.50.10:8554/door";
        for brand in ["eufy", "vivint", "nest", "ring"] {
            assert!(validate(brand, "bridge", local, false).is_ok());
            assert!(validate(brand, "files", "", false).is_ok());
        }
        for brand in ["ring", "nest"] {
            assert_eq!(validate(brand, "direct", local, false), Err(LINK));
        }
        for url in [
            "rtsp://127.0.0.1/test",
            "rtsp://169.254.1.2/",
            "rtsp://192.168.0.1.example.invalid/",
            "rtsp://100.100.1.1/source",
            "http://10.0.0.2/",
            "rtsp://[::1]/",
        ] {
            assert_eq!(validate("eufy", "direct", url, false), Err(LINK));
        }
        assert!(duration("eufy", "", 0).is_err());
        assert!(duration("ring", "", 0).is_err());
        assert!(duration("nest", "", 120).is_ok());
        assert!(duration("vivint", "", 0).is_ok());
        assert!(duration("eufy", "", 121).is_err());
        assert!(duration("eufy", "events", 0).is_err());
        assert!(duration("eufy", "continuous", 0).is_ok());
        assert!(mode("eufy", "direct", "continuous").is_ok());
        assert!(mode("eufy", "bridge", "continuous").is_err());
        assert!(mode("ring", "bridge", "continuous").is_err());
        assert!(duration("ring", "continuous", 0).is_err());
    }
}
