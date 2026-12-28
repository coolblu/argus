//! System service boundary for a single archive. Each camera has a private
//! runtime directory, while all workers account for the same filesystem.
mod journal;
use super::Settings;
use crate::archive::{Decoded, Metrics, Offer, Pictures, SourceClock};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{StatVfs, StatVfsMountFlags, fstatvfs};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

pub(crate) fn invalid_config(e: &io::Error) -> i32 {
    eprintln!("event=invalid_config error={e}");
    78
}

pub(crate) fn serve(name: &str, path: &Path, volume: &Path, runtime: &Path) -> io::Result<()> {
    let code = journal::capture(|lost| {
        match Config::read(path).and_then(|c| c.record(name, volume, runtime, lost)) {
            Ok(()) => 0,
            Err(e) if e.kind() == ErrorKind::InvalidInput => invalid_config(&e),
            Err(e) => {
                eprintln!("Error: {e:?}");
                1
            }
        }
    })?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn bad(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn config_text(path: &Path) -> io::Result<String> {
    String::from_utf8(fs::read(path)?)
        .map_err(|_| bad("expected UTF-8 recorder settings and volume ID"))
}

fn identifier(value: &str) -> bool {
    (1..=48).contains(&value.len())
        && value.bytes().enumerate().all(|(i, c)| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || (i > 0 && matches!(c, b'-' | b'_'))
        })
}

pub(crate) struct Config {
    volume: String,
    reserve: u64,
    max_used: u64,
    idle: Duration,
    fragments: usize,
    clock: SourceClock,
    recover_since_ms: Option<u64>,
    source_format: Option<&'static str>,
}

impl Config {
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        let text = config_text(path)?;
        let mut fields = BTreeMap::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| bad("expected key=value"))?;
            if fields.insert(key, value).is_some() {
                return Err(bad("duplicate recorder setting"));
            }
        }
        let volume = fields
            .remove("volume_id")
            .filter(|v| identifier(v))
            .ok_or_else(|| bad("invalid or missing volume_id"))?
            .to_owned();
        let mut mib = |key| {
            fields
                .remove(key)
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|v| *v != 0)
                .and_then(|v| v.checked_mul(1 << 20))
                .ok_or_else(|| bad("expected positive reserve_mib and max_used_mib"))
        };
        let reserve = mib("reserve_mib")?;
        let max_used = mib("max_used_mib")?;
        let idle = fields
            .remove("idle_ms")
            .unwrap_or("10000")
            .parse()
            .ok()
            .filter(|n| (100..=60_000).contains(n))
            .ok_or_else(|| bad("invalid idle_ms"))?;
        let fragments = fields
            .remove("archive_fragments")
            .unwrap_or("60")
            .parse()
            .ok()
            .filter(|n| (1..=3600).contains(n))
            .ok_or_else(|| bad("invalid archive_fragments"))?;
        let clock = match fields.remove("source_clock") {
            Some("unix_ms") => SourceClock::UnixMs,
            None | Some("media") => SourceClock::Media,
            _ => return Err(bad("invalid source_clock")),
        };
        let recover_since_ms = match fields.remove("recover_since_ms") {
            None => None,
            Some(s) if clock == SourceClock::UnixMs => Some(
                s.parse::<u64>()
                    .ok()
                    .filter(|&ms| ms > 0 && ms <= i64::MAX.cast_unsigned() / 90)
                    .ok_or_else(|| bad("invalid recovery boundary"))?,
            ),
            Some(_) => return Err(bad("recovery requires source_clock=unix_ms")),
        };
        let source_format = match fields.remove("source_format") {
            None | Some("mpegts") => None,
            Some("h264") => Some("h264"),
            Some("hevc") => Some("hevc"),
            Some("rtp_h264") => Some("rtp_h264"),
            _ => return Err(bad("invalid source_format")),
        };
        if !fields.is_empty() {
            return Err(bad("unknown recorder setting"));
        }
        Ok(Self {
            volume,
            reserve,
            max_used,
            idle: Duration::from_millis(idle),
            fragments,
            clock,
            recover_since_ms,
            source_format,
        })
    }

    fn open(&self, volume: &Path) -> io::Result<File> {
        let marker = volume.join(".argus-volume");
        if !fs::symlink_metadata(volume)?.is_dir()
            || !fs::symlink_metadata(&marker)?.is_file()
            || config_text(&marker)?.trim_end() != self.volume
        {
            return Err(bad("wrong recording volume"));
        }
        File::open(volume)
    }

    fn headroom(&self, stat: &StatVfs, bytes: u64, report: bool) -> io::Result<()> {
        if stat.f_flag.contains(StatVfsMountFlags::RDONLY) {
            return Err(ErrorKind::ReadOnlyFilesystem.into());
        }
        let free = stat.f_bavail.saturating_mul(stat.f_frsize);
        let used = stat
            .f_blocks
            .saturating_sub(stat.f_bfree)
            .saturating_mul(stat.f_frsize);
        let remaining = free
            .saturating_sub(self.reserve)
            .min(self.max_used.saturating_sub(used));
        if report {
            writeln!(
                io::stdout().lock(),
                "used_bytes={used} available_bytes={free} free_inodes={} budget_left_bytes={remaining}",
                stat.f_favail
            )?;
        }
        if remaining == 0 || bytes > remaining || stat.f_favail < 1024 {
            return Err(io::Error::new(
                ErrorKind::StorageFull,
                format!(
                    "storage pressure: remaining_bytes={remaining} requested_bytes={bytes} free_inodes={}",
                    stat.f_favail
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn storage(&self, volume: &Path) -> io::Result<()> {
        self.headroom(&fstatvfs(self.open(volume)?)?, 0, true)
    }

    fn record(
        self,
        name: &str,
        volume: &Path,
        runtime: &Path,
        lost: Arc<AtomicBool>,
    ) -> io::Result<()> {
        if !identifier(name) {
            return Err(bad("invalid camera name"));
        }
        let mounted = self.open(volume)?;
        let dir = volume.join(name);
        let run = runtime.join(name);
        let camera = fs::symlink_metadata(&dir)?;
        let state = fs::symlink_metadata(&run)?;
        if !camera.is_dir()
            || camera.dev() != mounted.metadata()?.dev()
            || !state.is_dir()
            || state.mode() & 0o077 != 0
        {
            return Err(bad(
                "expected local camera directory and private runtime directory",
            ));
        }
        // A restored link into /run could silently put the durable index
        // on tmpfs even when the outer camera directory is on the right disk.
        for (path, directory) in [
            (super::STAGE, true),
            ("archive", true),
            ("archive/index.sqlite", false),
            ("archive/index.sqlite-wal", false),
            ("archive/index.sqlite-shm", false),
            ("archive/index.sqlite-journal", false),
        ] {
            match fs::symlink_metadata(dir.join(path)) {
                Ok(m)
                    if m.dev() == camera.dev()
                        && (if directory {
                            m.is_dir()
                        } else {
                            m.is_file() && m.nlink() == 1
                        }) => {}
                Ok(_) => return Err(bad("unexpected file on recording volume")),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let settings = Settings {
            idle: self.idle,
            source_format: self.source_format,
            fragments: Some(self.fragments),
            monitor: Some(Monitor {
                lost,
                config: self,
                // ProtectSystem=strict exposes only this per-camera mount
                // as writable, even when the parent is on the same disk.
                volume: File::open(&dir)?,
                progress: Mutex::new(Progress::new()),
                refused: AtomicU64::new(0),
            }),
            ..Settings::default()
        };
        super::run_configured(&dir, &run.join("source.sock"), &settings)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Waiting,
    Idle,
    Receiving,
    Recording,
    Rejected,
    Pressure,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Idle => "idle",
            Self::Receiving => "verifying",
            Self::Recording => "recording",
            Self::Rejected => "rejected",
            Self::Pressure => "pressure",
        }
    }
}

// Keep moving replays distinct from repeated stills. The window is per
// service process, even when a new producer connection starts at zero.
const RECENT: usize = 32;

struct Observation {
    end: u64,
    pictures: Pictures,
    sequence: &'static str,
    repeat: &'static str,
    unchanged: u64,
    metrics: Metrics,
}

struct Progress {
    state: State,
    since: Instant,
    verified: u64,
    rejected: u64,
    offered: u64,
    missed: u64,
    last: Option<Instant>,
    latest_end: Option<u64>,
    observation: Option<Observation>,
    recent: VecDeque<Pictures>,
}

impl Progress {
    fn new() -> Self {
        Self {
            state: State::Waiting,
            since: Instant::now(),
            verified: 0,
            rejected: 0,
            offered: 0,
            missed: 0,
            last: None,
            latest_end: None,
            observation: None,
            recent: VecDeque::with_capacity(RECENT),
        }
    }

    fn commit(&mut self, Decoded { span, pictures }: Decoded, metrics: Metrics) {
        match metrics.offer {
            Offer::Queued => self.offered += 1,
            Offer::Full | Offer::Failed => self.missed += 1,
            Offer::Idle | Offer::Disabled => {}
        }
        let sequence = match self.latest_end {
            None => "first",
            Some(last) if span.end <= last => "nonadvancing",
            Some(last) if span.start < last => "overlap",
            Some(last) if span.start > last => "gap",
            Some(_) => "contiguous",
        };
        self.latest_end = self.latest_end.max(Some(span.end));
        let repeat = if pictures == Pictures::Unknown {
            "unknown"
        } else if self.recent.contains(&pictures) {
            "yes"
        } else {
            "no"
        };
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(pictures);
        let mut unchanged = 0;
        if matches!(pictures, Pictures::Unchanged(_)) {
            unchanged = span.end.saturating_sub(span.start);
            if let Some(previous) = &self.observation
                && previous.end == span.start
                && previous.pictures == pictures
            {
                unchanged += previous.unchanged;
            }
        }
        self.observation = Some(Observation {
            end: span.end,
            pictures,
            sequence,
            repeat,
            unchanged,
            metrics,
        });
    }

    fn verdict(&mut self, closed: Instant, decoded: Option<(Decoded, Metrics)>) {
        let accepted = decoded.is_some();
        if let Some((evidence, metrics)) = decoded {
            self.commit(evidence, metrics);
            self.verified += 1;
            self.last = Some(closed);
        } else {
            self.rejected += 1;
            self.observation = None;
        }
        // The writer joins before reconnect. A queued job from a previous
        // connection can still complete after the next one begins.
        if closed >= self.since
            && matches!(
                self.state,
                State::Receiving | State::Recording | State::Rejected
            )
        {
            self.state = if accepted {
                State::Recording
            } else {
                State::Rejected
            };
        }
    }

    fn report(&self, idle: Duration, now: Instant, unix_time: Option<Duration>) -> String {
        let age = self.last.map(|i| now.saturating_duration_since(i));
        let expired = match self.state {
            State::Recording => age.is_none_or(|age| age > idle),
            State::Receiving => now.saturating_duration_since(self.since) > idle,
            _ => false,
        };
        let state = if expired { "stale" } else { self.state.label() };
        let ready = u8::from(self.state == State::Recording && !expired);
        let elapsed = age.map_or_else(|| "none".to_owned(), |d| d.as_millis().to_string());
        let line = format!(
            "ready={ready} state={state} verified={} rejected={} last_verified_age_ms={elapsed} offered={} offer_missed={}",
            self.verified, self.rejected, self.offered, self.missed
        );
        if self.state == State::Recording
            && let Some(obs) = &self.observation
        {
            let offer = match obs.metrics.offer {
                Offer::Idle => "idle",
                Offer::Disabled => "disabled",
                Offer::Queued => "queued",
                Offer::Full => "full",
                Offer::Failed => "failed",
            };
            let picture = match obs.pictures {
                Pictures::Unknown => "unknown",
                Pictures::Single(_) => "single",
                Pictures::Unchanged(_) => "unchanged",
                Pictures::Changing(_) => "changing",
            };
            let (freshness, capture_age) = match unix_time {
                None => ("unmapped", "none".to_owned()),
                Some(utc) => {
                    // Subtract before rounding. Even the largest u64 seconds
                    // fit in i128 when scaled to 90ths of a nanosecond.
                    let ns =
                        i128::from(utc.as_secs()) * 1_000_000_000 + i128::from(utc.subsec_nanos());
                    let age = (90 * ns - i128::from(obs.end) * 1_000_000).div_euclid(90_000_000);
                    let verdict = if age < 0 {
                        "future"
                    } else if age.unsigned_abs() > idle.as_millis() {
                        "late"
                    } else {
                        "recent"
                    };
                    (verdict, age.to_string())
                }
            };
            format!(
                "{line} offer={offer} media_end_ms={} media_end_90k={} sequence={} picture={picture} repeat={} unchanged_ms={} freshness={freshness} capture_age_ms={capture_age} sync_us={} queue_us={} read_us={} decode_us={} index_us={}\n",
                obs.end / 90,
                obs.end,
                obs.sequence,
                obs.repeat,
                obs.unchanged / 90,
                obs.metrics.sync.as_micros(),
                obs.metrics.queue.as_micros(),
                obs.metrics.read.as_micros(),
                obs.metrics.decode.as_micros(),
                obs.metrics.index.as_micros(),
            )
        } else {
            format!("{line}\n")
        }
    }
}

pub(crate) struct Monitor {
    lost: Arc<AtomicBool>,
    config: Config,
    volume: File,
    progress: Mutex<Progress>,
    refused: AtomicU64,
}

impl Monitor {
    pub(crate) fn clock(&self) -> SourceClock {
        self.config.clock
    }

    pub(crate) fn recover_since_ms(&self) -> Option<u64> {
        self.config.recover_since_ms
    }

    // A history download must never trip the live writer's refusal latch.
    pub(crate) fn repair_room(&self, bytes: u64) -> io::Result<()> {
        self.config.headroom(&fstatvfs(&self.volume)?, bytes, false)
    }

    pub(crate) fn headroom(&self, bytes: u64) -> io::Result<()> {
        // Do not repeatedly reconnect when even one complete GOP cannot fit.
        let needed = bytes.max(self.refused.load(Ordering::Relaxed));
        let result = self
            .config
            .headroom(&fstatvfs(&self.volume)?, needed, false);
        if bytes != 0 {
            self.refused
                .store(if result.is_ok() { 0 } else { needed }, Ordering::Relaxed);
        }
        result
    }

    pub(super) fn transition(&self, state: State) {
        let mut p = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if p.state != state {
            p.state = state;
            p.since = Instant::now();
            drop(p);
            eprintln!("event=source state={}", state.label());
        }
    }

    pub(crate) fn resume(&self, latest: Option<u64>) {
        self.progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .latest_end = latest;
    }

    pub(crate) fn verdict(&self, closed: Instant, decoded: Option<(Decoded, Metrics)>) {
        let mut p = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        p.verdict(closed, decoded);
    }

    // A slow status client never owns the recorder's progress lock during I/O.
    pub(super) fn observe(
        &self,
        source: &Path,
        stop: &AtomicBool,
        record: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let path = source.with_file_name("health.sock");
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_socket()
        {
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let (exit, control) = UnixStream::pair()?;
        let result = thread::scope(|scope| {
            let reporter = scope.spawn(move || self.respond(&listener, &control));
            // Recovery may itself open a WAL. Wait for room before touching it.
            let result = loop {
                if stop.load(Ordering::Relaxed) {
                    break Ok(());
                }
                match self.headroom(0) {
                    Ok(()) => {
                        self.transition(State::Waiting);
                        break record();
                    }
                    Err(e) if e.kind() == ErrorKind::StorageFull => {
                        self.transition(State::Pressure);
                        thread::sleep(super::POLL);
                    }
                    Err(e) => break Err(e),
                }
            };
            drop(exit);
            let served = reporter
                .join()
                .map_err(|_| io::Error::other("health thread failed"))?;
            result.and(served)
        });
        result.and(fs::remove_file(path))
    }

    fn respond(&self, listener: &UnixListener, control: &UnixStream) -> io::Result<()> {
        let mut fds = [
            PollFd::new(control, PollFlags::IN),
            PollFd::new(listener, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, None) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
                Ok(_) if !fds[0].revents().is_empty() => return Ok(()),
                Ok(_) => {}
            }
            let mut peer = match listener.accept() {
                Ok((peer, _)) => peer,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock
                            | ErrorKind::Interrupted
                            | ErrorKind::ConnectionAborted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            let unix_time = if self.clock() == SourceClock::UnixMs {
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .ok()
            } else {
                None
            };
            let mut answer = self
                .progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .report(self.config.idle, Instant::now(), unix_time);
            if self.lost.load(Ordering::Relaxed) {
                answer.truncate(answer.len() - 1);
                answer.push_str(" log_loss=1\n");
            }
            if let Err(e) = peer.write_all(answer.as_bytes())
                && e.kind() != ErrorKind::BrokenPipe
            {
                eprintln!("event=health_write_failed kind={:?}", e.kind());
            }
        }
    }
}

pub(crate) fn health(runtime: &Path) -> io::Result<bool> {
    let socket = super::connect(&runtime.join("health.sock"))?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    socket.take(1024).read_to_string(&mut line)?;
    if !line.ends_with('\n') || !line.starts_with("ready=") {
        return Err(bad("invalid health response"));
    }
    write!(io::stdout().lock(), "{line}")?;
    Ok(line.starts_with("ready=1 "))
}

#[cfg(test)]
#[test]
fn delayed_verification_cannot_make_an_old_or_rejected_source_ready() {
    let previous = Instant::now();
    let start = previous + Duration::from_secs(1);
    let idle = Duration::from_secs(10);
    let mut progress = Progress {
        state: State::Receiving,
        since: start,
        ..Progress::new()
    };
    let valid = || {
        Some((
            Decoded {
                span: 0..180_000,
                pictures: Pictures::Unknown,
            },
            Metrics::default(),
        ))
    };
    progress.verdict(previous, valid());
    assert_eq!(
        progress.report(idle, start, None),
        "ready=0 state=verifying verified=1 rejected=0 last_verified_age_ms=1000 offered=0 offer_missed=0\n"
    );
    progress.verdict(start, valid());
    assert_eq!(
        progress.report(idle, start + Duration::from_secs(11), None),
        "ready=0 state=stale verified=2 rejected=0 last_verified_age_ms=11000 offered=0 offer_missed=0 offer=idle media_end_ms=2000 media_end_90k=180000 sequence=nonadvancing picture=unknown repeat=unknown unchanged_ms=0 freshness=unmapped capture_age_ms=none sync_us=0 queue_us=0 read_us=0 decode_us=0 index_us=0\n"
    );
    progress.verdict(start + Duration::from_secs(12), None);
    assert_eq!(
        progress.report(idle, start + Duration::from_secs(12), None),
        "ready=0 state=rejected verified=2 rejected=1 last_verified_age_ms=12000 offered=0 offer_missed=0\n"
    );
}

#[cfg(test)]
#[test]
fn capacity_requires_writable_blocks_and_inodes() -> io::Result<()> {
    let config = Config {
        volume: "test-disk".to_owned(),
        reserve: 2 * 4096,
        max_used: 9 * 4096,
        idle: Duration::from_secs(10),
        fragments: 60,
        clock: SourceClock::Media,
        recover_since_ms: None,
        source_format: None,
    };
    let mut stat = fstatvfs(File::open(std::env::temp_dir())?)?;
    stat.f_blocks = 10;
    stat.f_bfree = 5;
    stat.f_bavail = 4;
    stat.f_frsize = 4096;
    stat.f_favail = 1024;
    stat.f_flag = StatVfsMountFlags::empty();
    config.headroom(&stat, 8192, false)?;
    let check = |stat: &StatVfs, size| config.headroom(stat, size, false).map_err(|e| e.kind());
    assert_eq!(check(&stat, 8193), Err(ErrorKind::StorageFull));
    stat.f_blocks = 13; // Eight used blocks leave only one below the ceiling.
    config.headroom(&stat, 4096, false)?;
    assert_eq!(check(&stat, 4097), Err(ErrorKind::StorageFull));
    stat.f_favail = 1023;
    assert_eq!(check(&stat, 0), Err(ErrorKind::StorageFull));
    stat.f_favail = 1024;
    stat.f_flag.insert(StatVfsMountFlags::RDONLY);
    assert_eq!(check(&stat, 0), Err(ErrorKind::ReadOnlyFilesystem));
    Ok(())
}

#[cfg(test)]
#[test]
fn retry_requires_space_for_a_complete_refused_fragment() -> io::Result<()> {
    let volume = File::open(std::env::temp_dir())?;
    let monitor = Monitor {
        lost: Arc::default(),
        volume,
        refused: AtomicU64::new(0),
        progress: Mutex::new(Progress::new()),
        config: Config {
            volume: "test-disk".to_owned(),
            reserve: 1,
            max_used: u64::MAX,
            idle: Duration::from_secs(10),
            fragments: 60,
            clock: SourceClock::Media,
            recover_since_ms: None,
            source_format: None,
        },
    };
    monitor.headroom(0)?;
    monitor.headroom(1 << 20)?;
    let check = |size| monitor.headroom(size).map_err(|e| e.kind());
    assert_eq!(check(u64::MAX), Err(ErrorKind::StorageFull));
    assert_eq!(check(0), Err(ErrorKind::StorageFull));
    Ok(())
}

#[cfg(test)]
#[test]
fn capture_age_uses_the_same_milliseconds_as_the_freshness_verdict() {
    let mut progress = Progress {
        state: State::Receiving,
        ..Progress::new()
    };
    let now = progress.since;
    let idle = Duration::from_millis(500);
    progress.verdict(
        now,
        Some((
            Decoded {
                span: 0..90_000,
                pictures: Pictures::Single(1),
            },
            Metrics::default(),
        )),
    );
    for (us, expected) in [
        (999_999, "future capture_age_ms=-1 "),
        (1_000_000, "recent capture_age_ms=0 "),
        (1_500_999, "recent capture_age_ms=500 "),
        (1_501_000, "late capture_age_ms=501 "),
    ] {
        let status = progress.report(idle, now, Some(Duration::from_micros(us)));
        assert!(status.contains(expected), "{status}");
        assert!(status.contains("picture=single repeat=no unchanged_ms=0 "));
    }
}

#[cfg(test)]
#[test]
fn late_arrivals_cannot_move_the_live_edge_back() {
    let mut progress = Progress {
        state: State::Receiving,
        ..Progress::new()
    };
    let now = progress.since;
    for (a, b, sequence) in [
        (4, 6, "first"),
        (0, 2, "nonadvancing"),
        (2, 5, "nonadvancing"),
        (5, 7, "overlap"),
        (9, 11, "gap"),
        (11, 12, "contiguous"),
    ] {
        progress.verdict(
            now,
            Some((
                Decoded {
                    span: a * 90_000..b * 90_000,
                    pictures: Pictures::Changing(7),
                },
                Metrics::default(),
            )),
        );
        let status = progress.report(Duration::from_secs(1), now, None);
        assert!(
            status.contains(&format!("sequence={sequence} ")),
            "{status}"
        );
    }
}

#[cfg(test)]
#[test]
fn replay_comparisons_expire_and_separate_still_pictures_from_sequences() {
    let mut progress = Progress {
        state: State::Receiving,
        ..Progress::new()
    };
    let now = progress.since;
    let mut seen = |pictures| {
        let start = 90_000 * progress.verified;
        progress.verdict(
            now,
            Some((
                Decoded {
                    span: start..start + 90_000,
                    pictures,
                },
                Metrics::default(),
            )),
        );
        progress
            .report(Duration::from_secs(1), now, None)
            .contains(" repeat=yes ")
    };
    assert!(!seen(Pictures::Changing(1)));
    assert!(!seen(Pictures::Changing(2)));
    assert!(!seen(Pictures::Unchanged(2)));
    for _ in 0..30 {
        assert!(!seen(Pictures::Unknown));
    }
    assert!(seen(Pictures::Changing(2)));
    assert!(!seen(Pictures::Changing(1)));
}

#[cfg(test)]
#[test]
fn a_tick_changes_sequence_and_freshness_even_within_one_millisecond() {
    let mut progress = Progress {
        state: State::Receiving,
        latest_end: Some(90_000),
        ..Progress::new()
    };
    let now = progress.since;
    progress.verdict(
        now,
        Some((
            Decoded {
                span: 90_001..180_001,
                pictures: Pictures::Unchanged(2),
            },
            Metrics::default(),
        )),
    );
    for (us, expected) in [
        (2_000_011, "future capture_age_ms=-1 "),
        (2_000_012, "recent capture_age_ms=0 "),
        (2_501_011, "recent capture_age_ms=500 "),
        (2_501_012, "late capture_age_ms=501 "),
    ] {
        let status = progress.report(
            Duration::from_millis(500),
            now,
            Some(Duration::from_micros(us)),
        );
        assert!(
            status.contains("media_end_ms=2000 media_end_90k=180001 sequence=gap "),
            "{status}"
        );
        assert!(status.contains(expected), "{status}");
    }
}
