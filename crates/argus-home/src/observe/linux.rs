use super::millis;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Instant,
};

fn rows(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn number(row: &str) -> Option<u64> {
    row.split_ascii_whitespace().next()?.parse().ok()
}

fn field(rows: &str, name: &str) -> Option<u64> {
    rows.lines().find_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        if fields.next()? == name {
            number(fields.next()?)
        } else {
            None
        }
    })
}

fn kib(rows: &str, name: &str) -> Option<u64> {
    field(rows, name)?.checked_mul(1024)
}

fn cpu(data: &str) -> Option<(u64, u64)> {
    let values = data
        .lines()
        .next()?
        .strip_prefix("cpu ")?
        .split_ascii_whitespace()
        .take(8)
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let all = values.iter().sum::<u64>();
    Some((all, all.checked_sub(values.get(3)? + values.get(4)?)?))
}

fn process(data: &str) -> Option<(u64, u64)> {
    let mut words = data.rsplit_once(')')?.1.split_ascii_whitespace().skip(11);
    let mut pair = || number(words.next()?)?.checked_add(number(words.next()?)?);
    Some((pair()?, pair()?))
}

fn pressure(data: &str) -> Option<f64> {
    let p: f64 = data
        .lines()
        .find_map(|s| s.strip_prefix("some avg10="))?
        .split_ascii_whitespace()
        .next()?
        .parse()
        .ok()?;
    (0.0..=100.0).contains(&p).then_some(p)
}

fn disk(data: &str) -> Option<(u64, u64)> {
    let mut fields = data.split_ascii_whitespace();
    Some((
        number(fields.nth(2)?)?.checked_mul(512)?,
        number(fields.nth(3)?)?.checked_mul(512)?,
    ))
}

fn traffic(data: &str) -> Option<(u64, u64)> {
    let mut result = None;
    for row in data.lines() {
        let Some((name, fields)) = row.split_once(':') else {
            continue;
        };
        if name.trim() == "lo" {
            continue;
        }
        let mut cols = fields.split_ascii_whitespace();
        let (rx, tx) = result.get_or_insert((0u64, 0u64));
        *rx = rx.checked_add(number(cols.next()?)?)?;
        *tx = tx.checked_add(number(cols.nth(7)?)?)?;
    }
    result
}

fn io(data: &str) -> Option<(u64, u64)> {
    let mut read = 0u64;
    let mut written = 0u64;
    if data.trim().is_empty() {
        return None;
    }
    for line in data.lines() {
        let key = |prefix: &str| {
            number(
                line.split_ascii_whitespace()
                    .find_map(|f| f.strip_prefix(prefix))?,
            )
        };
        read = read.checked_add(key("rbytes=")?)?;
        written = written.checked_add(key("wbytes=")?)?;
    }
    Some((read, written))
}

fn cgroup() -> Option<PathBuf> {
    let path = rows("/proc/self/cgroup");
    let unit = path.lines().find_map(|l| l.strip_prefix("0::/"))?;
    if !unit.ends_with("/argus-home.service") || unit.split('/').any(|s| s == ".." || s.is_empty())
    {
        return None;
    }
    Some(Path::new("/sys/fs/cgroup").join(unit))
}

#[derive(Default)]
struct Counters {
    host: Option<(u64, u64)>,
    server: Option<(u64, u64)>,
    volume: Option<(u64, u64)>,
    network: Option<(u64, u64)>,
    service: Option<u64>,
    storage: Option<(u64, u64)>,
}

fn delta(prev: Option<u64>, now: Option<u64>) -> Option<u64> {
    now?.checked_sub(prev?)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Rounded utilization uses counter differences over one short interval"
)]
fn ratio(part: u64, total: u64, scale: f64) -> Option<f64> {
    (total > 0).then(|| ((part as f64 / total as f64) * scale * 100.0).round() / 100.0)
}

fn rates(
    old: Option<(u64, u64)>,
    new: Option<(u64, u64)>,
    ms: u64,
    scale: f64,
) -> [Option<f64>; 2] {
    let Some(((a, b), (c, d))) = old.zip(new) else {
        return [None, None];
    };
    [c.checked_sub(a), d.checked_sub(b)].map(|value| value.and_then(|v| ratio(v, ms, scale)))
}

fn utilization(a: Option<(u64, u64)>, b: Option<(u64, u64)>) -> Option<f64> {
    let ((t1, b1), (t2, b2)) = a.zip(b)?;
    let total = t2.checked_sub(t1)?;
    let busy = b2.checked_sub(b1)?;
    if busy > total {
        return None;
    }
    ratio(busy, total, 100.0)
}

pub(super) struct Probe {
    group: Option<PathBuf>,
    device: Option<PathBuf>,
    previous: Counters,
    last: Instant,
}

impl Probe {
    pub(super) fn new() -> Self {
        Self {
            group: cgroup(),
            device: None,
            previous: Counters::default(),
            last: Instant::now(),
        }
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "The Linux clock tick frequency is a small integer"
    )]
    pub(super) fn sample(&mut self, folder: Option<&std::fs::File>, at: u64) -> Value {
        let group = |file: &str| {
            self.group
                .as_ref()
                .and_then(|d| fs::read_to_string(d.join(file)).ok())
                .unwrap_or_default()
        };
        let cpu_info = rows("/proc/stat");
        let mem = rows("/proc/meminfo");
        let status = rows("/proc/self/status");
        let stat = group("memory.stat");
        let events = group("memory.events");
        let vol = folder.and_then(|f| rustix::fs::fstatvfs(f).ok());
        let device = folder.and_then(|f| f.metadata().ok()).map(|meta| {
            let id = meta.dev();
            PathBuf::from(format!(
                "/sys/dev/block/{}:{}/stat",
                rustix::fs::major(id),
                rustix::fs::minor(id)
            ))
        });
        if self.device != device {
            self.previous.volume = None;
            self.device = device;
        }
        let next = Counters {
            host: cpu(&cpu_info),
            server: process(&rows("/proc/self/stat")),
            volume: self
                .device
                .as_ref()
                .and_then(|p| disk(&fs::read_to_string(p).ok()?)),
            network: traffic(&rows("/proc/net/dev")),
            service: field(&group("cpu.stat"), "usage_usec"),
            storage: io(&group("io.stat")),
        };
        let now = Instant::now();
        let ms = millis(now.saturating_duration_since(self.last));
        self.last = now;
        let prev = std::mem::replace(&mut self.previous, next);
        let c = &self.previous;
        let [rx, tx] = rates(prev.network, c.network, ms, 1000.0);
        let [read, write] = rates(prev.volume, c.volume, ms, 1000.0);
        let [app_read, app_write] = rates(prev.storage, c.storage, ms, 1000.0);
        let [main, children] = rates(
            prev.server,
            c.server,
            ms,
            100_000.0 / rustix::param::clock_ticks_per_second() as f64,
        );
        let service = delta(prev.service, c.service).and_then(|d| ratio(d, ms, 0.1));
        let cores = cpu_info
            .lines()
            .filter(|r| {
                r.strip_prefix("cpu")
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
            })
            .count();
        let host = json!({
            "cpu_pct":utilization(prev.host,c.host),"cpus":cores,
            "memory_total":kib(&mem,"MemTotal:"),"memory_available":kib(&mem,"MemAvailable:"),
            "swap_used":kib(&mem,"SwapTotal:").zip(kib(&mem,"SwapFree:")).and_then(|(a,b)|a.checked_sub(b)),
            "disk_total":vol.as_ref().map(|s|s.f_blocks.saturating_mul(s.f_frsize)),
            "disk_free":vol.as_ref().map(|s|s.f_bavail.saturating_mul(s.f_frsize)),
            "read_bps":read,"write_bps":write,"rx_bps":rx,"tx_bps":tx,
            "cpu_wait_pct":pressure(&rows("/proc/pressure/cpu")),
            "memory_wait_pct":pressure(&rows("/proc/pressure/memory")),
            "io_wait_pct":pressure(&rows("/proc/pressure/io"))
        });
        let app = json!({
            "cpu_pct":service,"main_cpu_pct":main,"child_cpu_pct":children,
            "rss":kib(&status,"VmRSS:"),"threads":field(&status,"Threads:"),
            "memory":number(&group("memory.current")),"peak":number(&group("memory.peak")),
            "high":number(&group("memory.high")),"limit":number(&group("memory.max")),
            "anonymous":field(&stat,"anon"),"file":field(&stat,"file"),"kernel":field(&stat,"kernel"),
            "high_events":field(&events,"high"),"oom_kills":field(&events,"oom_kill"),
            "read_bps":app_read,"write_bps":app_write,
            "cpu_wait_pct":pressure(&group("cpu.pressure")),"io_wait_pct":pressure(&group("io.pressure")),
            "memory_wait_pct":pressure(&group("memory.pressure"))
        });
        json!({"at_ms":at,"interval_ms":prev.server.map(|_|ms),"host":host,"app":app})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linux_counters_preserve_units_and_unknowns() {
        assert_eq!(kib("VmRSS:\t   53 kB\nThreads:\t4", "VmRSS:"), Some(54272));
        assert_eq!(field("VmRSS:\t   53 kB\nThreads:\t4", "Threads:"), Some(4));
        assert_eq!(kib("Other: 5 kB", "VmRSS:"), None);
        let a = cpu("cpu 30 10 40 100 20 0 0 0 40 10");
        let b = cpu("cpu 50 10 45 165 30 0 0 0 50 10");
        assert_eq!(utilization(a, b), Some(25.0));
        assert_eq!(utilization(b, a), None);
        assert_eq!(utilization(b, b), None);
        assert_eq!(
            process("37 (two ) words) S 1 2 3 4 5 6 7 8 9 10 41 4 51 7"),
            Some((45, 58))
        );
        assert_eq!(disk("1 0 20 0 7 0 3 0"), Some((10240, 1536)));
        assert_eq!(
            traffic("lo: 12 0 0 0 0 0 0 0 12\n eth0: 70 0 0 0 0 0 0 0 32"),
            Some((70, 32))
        );
        assert_eq!(
            io("8:2 wbytes=40 rbytes=20\n9:1 rbytes=5 wbytes=65"),
            Some((25, 105))
        );
        assert_eq!(io(""), None);
        assert_eq!(
            pressure("some avg10=0.72 avg60=0.40\nfull avg10=0"),
            Some(0.72)
        );
        assert_eq!(pressure(""), None);
        assert_eq!(
            rates(Some((8, 400)), Some((23, 100)), 2000, 1000.0),
            [Some(7.5), None]
        );
        assert_eq!(rates(None, Some((0, 0)), 1000, 1000.0), [None, None]);
        assert_eq!(ratio(3_000_000, 2000, 0.1), Some(150.0));
    }
}
