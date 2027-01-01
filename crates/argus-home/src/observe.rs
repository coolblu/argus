mod linux;

use crate::{fault::Result, library::now, site::Service};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::time::MissedTickBehavior;

const WINDOW: Duration = Duration::from_mins(15);
const MAX_TIMES: usize = 256;
const MAX_ISSUES: usize = 32;
const HISTORY: usize = 360;
const MAX_RECORD: usize = 64 * 1024;
const SCHEMA: &str = "argus.health.v1";

pub(crate) fn millis(d: Duration) -> u64 {
    d.as_millis().try_into().unwrap_or(u64::MAX)
}

#[derive(Default, Clone)]
struct Timing {
    ok: u64,
    failed: u64,
    cancelled: u64,
    active: u64,
    bytes: u64,
    last_ok: Option<u64>,
    samples: VecDeque<(Instant, u64)>,
}

impl Timing {
    fn success(&mut self, at: Instant, us: u64, bytes: u64, wall: u64) {
        self.ok += 1;
        self.bytes = self.bytes.saturating_add(bytes);
        self.last_ok = Some(wall);
        if self.samples.len() >= MAX_TIMES {
            self.samples.pop_front();
        }
        self.samples.push_back((at, us));
    }

    fn report(&self, at: Instant) -> Value {
        let mut times = self
            .samples
            .iter()
            .filter_map(|&(when, d)| (at.saturating_duration_since(when) <= WINDOW).then_some(d))
            .collect::<Vec<_>>();
        times.sort_unstable();
        let n = times.len();
        let middle = n / 2;
        let work = times.iter().copied().fold(0u64, u64::saturating_add);
        let p50 = if n == 0 {
            None
        } else {
            Some(u64::midpoint(times[(n - 1) / 2], times[middle]))
        };
        let p95 = (n > 0).then(|| times[(n * 95).div_ceil(100) - 1]);
        json!({"ok":self.ok,"failed":self.failed,"cancelled":self.cancelled,"active":self.active,
            "bytes":self.bytes,"last_ok_ms":self.last_ok,"n":n,"sampled_us":work,"median_us":p50,"p95_us":p95,"max_us":times.last()})
    }
}

#[derive(Clone, Serialize)]
struct Incident {
    first_ms: u64,
    last_ms: u64,
    stage: &'static str,
    code: &'static str,
    camera: Option<i64>,
    count: u64,
}

#[derive(Default, Clone)]
struct Book {
    stages: BTreeMap<&'static str, Timing>,
    issues: VecDeque<Incident>,
    issue_count: u64,
}

impl Book {
    fn issue(&mut self, stage: &'static str, code: &'static str, camera: Option<i64>, at: u64) {
        self.issue_count += 1;
        let index = self.issues.iter().position(|e| {
            e.stage == stage
                && e.code == code
                && e.camera == camera
                && at.checked_sub(e.last_ms).is_some_and(|dt| dt < 60_000)
        });
        let mut item = index
            .and_then(|i| self.issues.remove(i))
            .unwrap_or(Incident {
                first_ms: at,
                last_ms: at,
                stage,
                code,
                camera,
                count: 0,
            });
        item.count += 1;
        item.last_ms = at;
        self.issues.push_front(item);
        self.issues.truncate(MAX_ISSUES);
    }
}

static BOOK: LazyLock<Mutex<Book>> = LazyLock::new(Mutex::default);
fn book() -> MutexGuard<'static, Book> {
    BOOK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn incident(stage: &'static str, code: &'static str, camera: Option<i64>) {
    book().issue(stage, code, camera, now());
}

#[cfg(test)]
pub(super) fn saw_incident(stage: &str, code: &str) -> bool {
    book()
        .issues
        .iter()
        .any(|item| item.stage == stage && item.code == code)
}

pub(super) struct Watch {
    stage: &'static str,
    began: Instant,
    complete: bool,
}

pub(super) fn start(stage: &'static str) -> Watch {
    book().stages.entry(stage).or_default().active += 1;
    Watch {
        stage,
        began: Instant::now(),
        complete: false,
    }
}

impl Watch {
    pub(super) fn result<T>(self, r: Result<T>) -> Result<T> {
        self.end(r.as_ref().err().map(|e| e.0), 0);
        r
    }
    pub(super) fn end(mut self, code: Option<&'static str>, bytes: u64) {
        self.complete = true;
        let at = Instant::now();
        let wall = now();
        let mut b = book();
        let stage = b.stages.entry(self.stage).or_default();
        stage.active = stage.active.saturating_sub(1);
        if let Some(reason) = code {
            stage.failed += 1;
            b.issue(self.stage, reason, None, wall);
        } else {
            stage.success(
                at,
                at.saturating_duration_since(self.began)
                    .as_micros()
                    .try_into()
                    .unwrap_or(u64::MAX),
                bytes,
                wall,
            );
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if !self.complete {
            let mut b = book();
            let stage = b.stages.entry(self.stage).or_default();
            stage.active = stage.active.saturating_sub(1);
            stage.cancelled += 1;
        }
    }
}

#[derive(Default)]
struct History {
    readings: VecDeque<Arc<Value>>,
    written_ms: Option<u64>,
    write_failures: u64,
}

pub(super) struct Monitor {
    began: Instant,
    started_ms: u64,
    history: Mutex<History>,
    pub(super) restored: Arc<tokio::sync::Notify>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            started_ms: now(),
            history: Mutex::default(),
            restored: Arc::default(),
        }
    }
}

impl Monitor {
    fn history(&self) -> MutexGuard<'_, History> {
        self.history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn record(&self, sample: Value) {
        let mut h = self.history();
        if h.readings
            .back()
            .is_some_and(|last| last["at_ms"].as_u64() >= sample["at_ms"].as_u64())
        {
            h.readings.clear();
        }
        if h.readings.len() >= HISTORY {
            h.readings.pop_front();
        }
        h.readings.push_back(Arc::new(sample));
    }
    pub(super) fn report(&self, service: &Service, after: Option<u64>) -> Value {
        let b = book().clone();
        let at = Instant::now();
        let stages = b
            .stages
            .iter()
            .map(|(name, t)| (*name, t.report(at)))
            .collect::<BTreeMap<_, _>>();
        let (readings, written, failures) = {
            let h = self.history();
            let data = if after.is_some() {
                h.readings.clone()
            } else {
                h.readings.back().cloned().into_iter().collect()
            };
            (data, h.written_ms, h.write_failures)
        };
        let mut value = json!({
            "schema":SCHEMA,"at_ms":now(),"started_ms":self.started_ms,"uptime_ms":millis(self.began.elapsed()),
            "sample_period_s":10,"time_window_s":WINDOW.as_secs(),"sample_cap":MAX_TIMES,
            "resources":readings.back().map(AsRef::as_ref),
            "pipeline":service.pipeline(),"stages":stages,
            "incident_count":b.issue_count,"incidents":b.issues,
            "observer":{"last_write_ms":written,"write_failures":failures}
        });
        if let Some(since) = after {
            value["history"] = Value::Array(
                readings
                    .iter()
                    .filter(|point| point["at_ms"].as_u64().is_some_and(|at| at > since))
                    .map(|point| point.as_ref().clone())
                    .collect(),
            );
        }
        value
    }
}

fn journal(item: &Value) {
    let _result = writeln!(io::stderr().lock(), "{item}");
}

fn write_snapshot(root: &Path, data: &Value, at: u64) -> io::Result<()> {
    let payload = serde_json::to_vec(data)?;
    if payload.len() > MAX_RECORD {
        return Err(io::Error::other("oversize snapshot"));
    }
    let dir = root.join("diagnostics");
    if !dir.try_exists()? {
        DirBuilder::new().mode(0o700).create(&dir)?;
    }
    let uid = rustix::process::getuid().as_raw();
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != uid {
        return Err(io::Error::other("private directory unavailable"));
    }
    let slot = dir.join(format!("{:02}.json", (at / 900_000) % 96));
    if slot.try_exists()? || slot.is_symlink() {
        let old = slot.symlink_metadata()?;
        if !old.is_file()
            || old.uid() != uid
            || old.nlink() != 1
            || old.len() > MAX_RECORD as u64
            || serde_json::from_slice::<Value>(&fs::read(&slot)?)?["schema"] != SCHEMA
        {
            return Err(io::Error::other("unexpected snapshot"));
        }
    }
    for index in 0..8 {
        let pending = dir.join(format!(".pending-{index}"));
        let mut file = match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&pending)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let result = file
            .write_all(&payload)
            .and_then(|()| fs::rename(&pending, &slot));
        if result.is_err() {
            let _cleanup = fs::remove_file(pending);
        }
        return result;
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "all diagnostic staging slots occupied",
    ))
}

pub(super) fn launch(service: &Arc<Service>, root: &Path) {
    let weak = Arc::downgrade(service);
    let restored = service.monitor.restored.clone();
    let root = root.to_path_buf();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(10));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut probe = linux::Probe::new();
        let mut previous = 0;
        let mut saved = None::<Instant>;
        let mut warned = false;
        loop {
            let sample = tokio::select! {
                biased;
                _ = ticker.tick() => true,
                () = restored.notified() => false,
            };
            let Some(s) = weak.upgrade() else { break };
            let path = root.clone();
            let result = tokio::task::spawn_blocking(move || {
                let at = now();
                if sample {
                    s.monitor
                        .record(probe.sample(s.library.recording_folder().as_ref(), at));
                }
                let issues = book().issue_count;
                if !sample
                    || issues != previous
                    || saved.is_none_or(|t| t.elapsed() >= Duration::from_mins(1))
                {
                    let report = s.monitor.report(&s, None);
                    let latest = &report["incidents"][0];
                    if issues != previous && latest["stage"] != "access" {
                        journal(&json!({
                            "event": "argus.incident",
                            "new": issues.saturating_sub(previous),
                            "latest": latest
                        }));
                    }
                    let timestamp = report["at_ms"].as_u64().unwrap_or(at);
                    let ok = write_snapshot(&path, &report, timestamp).is_ok();
                    if ok {
                        s.monitor.history().written_ms = Some(timestamp);
                    } else {
                        s.monitor.history().write_failures += 1;
                        if !warned {
                            journal(&json!({"event": "argus.diagnostics_write_failed"}));
                        }
                    }
                    warned = !ok;
                    previous = issues;
                    saved = Some(Instant::now());
                }
                (probe, previous, saved, warned)
            })
            .await;
            let Ok(state) = result else {
                journal(&json!({"event":"argus.sampler_interrupted"}));
                break;
            };
            (probe, previous, saved, warned) = state;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timings_expire_and_use_nearest_rank_without_failed_samples() {
        let mut t = Timing {
            failed: 3,
            ..Timing::default()
        };
        let at = Instant::now();
        for i in (1..=20).rev() {
            t.success(at, i * 10, 4, 100);
        }
        let r = t.report(at);
        assert_eq!(r["median_us"], 105);
        assert_eq!(r["p95_us"], 190);
        assert_eq!(r["bytes"], 80);
        assert_eq!(r["sampled_us"], 2100);
        assert_eq!(r["n"], 20);
        assert_eq!(r["failed"], 3);
        let old = t.report(at + Duration::from_secs(901));
        assert!(old["median_us"].is_null() && old["p95_us"].is_null());
        for i in 1..=300 {
            t.success(at, i, 0, 101);
        }
        assert_eq!(t.samples.len(), 256);
        assert_eq!(t.report(at)["p95_us"], 288);
    }
    #[test]
    fn resource_history_drops_future_samples_after_a_clock_correction() {
        let monitor = Monitor::default();
        for at in 1..=400 {
            monitor.record(json!({"at_ms":at}));
        }
        assert_eq!(monitor.history().readings.len(), 360);
        monitor.record(json!({"at_ms":20}));
        assert_eq!(monitor.history().readings.len(), 1);
        assert_eq!(monitor.history().readings[0]["at_ms"], 20);
    }
    #[test]
    fn repeated_incidents_are_counted_and_old_records_evicted() {
        let mut b = Book::default();
        for i in 1..=90 {
            b.issue("capture", "loss", Some(i), 0);
        }
        b.issue("capture", "loss", Some(89), 59_999);
        assert_eq!(b.issues.len(), 32);
        assert_eq!(b.issues[0].count, 2);
        assert_eq!(b.issues[0].camera, Some(89));
        assert_eq!(b.issue_count, 91);
        b.issue("capture", "loss", Some(89), 120_000);
        assert_eq!(b.issues[0].count, 1);
    }
    #[test]
    fn private_snapshot_is_bounded_and_preserves_unrelated_paths() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let root =
            std::env::temp_dir().join(format!("argus-observer-{}-{}", std::process::id(), now()));
        fs::create_dir(&root)?;
        let path = root.join("diagnostics/00.json");
        for i in 0..=96 {
            write_snapshot(&root, &json!({"schema":SCHEMA,"n":i}), i * 900_000)?;
        }
        assert_eq!(fs::read_dir(root.join("diagnostics"))?.count(), 96);
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path)?)?["n"], 96);
        let dir = root.join("diagnostics");
        let old = dir.join(".pending-0");
        fs::write(&old, "interrupted")?;
        symlink("00.json", dir.join(".pending-1"))?;
        write_snapshot(&root, &json!({"schema":SCHEMA,"n":97}), 97 * 900_000)?;
        assert_eq!(fs::read(&old)?, b"interrupted");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(root.join("diagnostics/01.json"))?)?["n"],
            97
        );
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path)?)?["n"], 96);
        for i in 2..8 {
            fs::write(dir.join(format!(".pending-{i}")), "interrupted")?;
        }
        let blocked = write_snapshot(&root, &json!({"schema":SCHEMA,"n":98}), 98 * 900_000);
        assert!(matches!(blocked, Err(e) if e.kind() == io::ErrorKind::AlreadyExists));
        assert_eq!(fs::read_dir(&dir)?.count(), 104);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(dir.join("02.json"))?)?["n"],
            2
        );
        assert_eq!(fs::read(&old)?, b"interrupted");
        assert!(dir.join(".pending-1").is_symlink());
        fs::remove_file(dir.join(".pending-7"))?;
        write_snapshot(&root, &json!({"schema":SCHEMA,"n":98}), 98 * 900_000)?;
        assert_eq!(fs::read_dir(&dir)?.count(), 103);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(dir.join("02.json"))?)?["n"],
            98
        );
        fs::write(&path, "untouched")?;
        assert!(write_snapshot(&root, &json!({}), 0).is_err());
        assert_eq!(fs::read(&path)?, b"untouched");
        fs::remove_file(&path)?;
        symlink("01.json", &path)?;
        assert!(write_snapshot(&root, &json!({"schema":SCHEMA}), 0).is_err());
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(root.join("diagnostics/01.json"))?)?["n"],
            97
        );
        fs::remove_dir_all(root)
    }
}
