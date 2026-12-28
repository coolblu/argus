//! A single authorized, video-only RTSP pull outside the recorder's sandbox.
mod live;

use retina::client::Credentials;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::net::IpAddr;
use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::{Duration, Instant};
use url::Url;

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

struct Source {
    url: Url,
    credentials: Option<Credentials>,
    codec: &'static str,
    step: u32,
    limit: Option<Duration>,
}

// Consume only a panel-scoped camera record or a standalone device's
// published RTSP state. A panel proxy and a paired station are other sources.
fn endpoint(cfg: &Value, limit: Option<Duration>) -> io::Result<Url> {
    let device = &cfg["device"];
    let bad = || invalid("unconfirmed direct camera endpoint");
    let (url, expected_ip) = match cfg["model"].as_str() {
        Some("ODC350")
            if device["act"] == "vivint_odc350_camera_device"
                && device["cda"] == true
                && cfg["device_id"].is_u64()
                && device["_id"] == cfg["device_id"] =>
        {
            let ip = device["caip"].as_str().ok_or_else(bad)?;
            let port = device["cap"]
                .as_u64()
                .filter(|v| (1..=65535).contains(v))
                .ok_or_else(bad)?;
            let path = device["cdp"]
                .as_str()
                .filter(|p| !p.is_empty())
                .ok_or_else(bad)?;
            (
                Url::parse(&format!("rtsp://{ip}:{port}/{path}")).map_err(|_| bad())?,
                ip,
            )
        }
        Some("T8170")
            if cfg["standalone"] == true
                && device["rtspStream"] == true
                && limit.is_some_and(|d| d.as_secs() <= 120) =>
        {
            let url = Url::parse(device["rtspUrl"].as_str().ok_or_else(bad)?).map_err(|_| bad())?;
            (url, cfg["ip"].as_str().ok_or_else(bad)?)
        }
        _ => return Err(bad()),
    };
    let ip = expected_ip
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .map_err(|_| bad())?;
    let local = match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback(),
    };
    if !local
        || url
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse().ok())
            != Some(ip)
        || url.scheme() != "rtsp"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    Ok(url)
}

impl Source {
    fn read(camera: &str) -> io::Result<Self> {
        let mut input = Vec::new();
        io::stdin().take(16385).read_to_end(&mut input)?;
        if input.len() > 16384 {
            return Err(invalid("oversized direct stream configuration"));
        }
        let cfg: Value = serde_json::from_slice(&input)
            .map_err(|_| invalid("invalid direct stream configuration"))?;
        if cfg["camera"] != camera || cfg["sender_clock_verified"] != true {
            return Err(invalid(
                "camera binding and a qualified sender clock required",
            ));
        }
        let limit = match cfg.get("seconds") {
            None => None,
            Some(s) => Some(Duration::from_secs(
                s.as_u64()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| invalid("invalid session duration"))?,
            )),
        };
        let url = endpoint(&cfg, limit)?;
        let credentials = match (cfg.get("username"), cfg.get("password")) {
            (None, None) => None,
            (Some(Value::String(u)), Some(Value::String(p))) if !u.is_empty() && !p.is_empty() => {
                Some(Credentials {
                    username: u.clone(),
                    password: p.clone(),
                })
            }
            _ => return Err(invalid("incomplete RTSP credentials")),
        };
        let codec = match cfg["codec"].as_str() {
            Some("h264") => "h264",
            Some("hevc") => "h265",
            _ => return Err(invalid("expected h264 or hevc")),
        };
        let step = cfg["step90k"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| matches!(n, 9000 | 6006 | 6000 | 3600 | 3003 | 3000))
            .ok_or_else(|| invalid("unsupported picture duration"))?;
        Ok(Self {
            url,
            credentials,
            codec,
            step,
            limit,
        })
    }
}

fn serve(dir: &Path) -> io::Result<()> {
    let name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("missing camera name"))?;
    let source = Source::read(name)?;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(invalid("expected a private camera runtime directory"));
    }
    let lock = File::open(dir)?;
    lock.try_lock()
        .map_err(|_| invalid("camera producer already active"))?;
    let path = dir.join("source.sock");
    // The directory lock coordinates Argus workers. It cannot prove an
    // existing source.sock belongs to us. Only reclaim our own named socket.
    let target = Path::new("direct.sock");
    let owned = dir.join(target);
    let linked = path.read_link().is_ok_and(|p| p == target);
    if !linked && path.symlink_metadata().is_ok() {
        return Err(invalid("camera already has a different producer"));
    }
    if owned
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket())
    {
        fs::remove_file(&owned)?;
    }
    let listener = UnixListener::bind(&owned)?;
    if !linked {
        symlink(target, &path)?;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut delay = 1;
    loop {
        // A disconnected recorder must not keep a camera awake.
        let (sink, _) = listener.accept()?;
        sink.set_nonblocking(true)?;
        let start = Instant::now();
        let result = runtime.block_on(live::pull(&source, sink));
        if source.limit.is_some()
            || result.as_ref().is_err_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData
                )
            })
        {
            if path.read_link().is_ok_and(|p| p == target) {
                fs::remove_file(path)?;
            }
            fs::remove_file(owned)?;
            return result;
        }
        if start.elapsed() >= Duration::from_secs(30) {
            delay = 1;
        }
        eprintln!("event=stream_ended retry_seconds={delay}");
        std::thread::sleep(Duration::from_secs(delay));
        delay = (delay * 2).min(30);
    }
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next(), args.next()) {
        (Some(mode), Some(dir), None) if mode == "live" => serve(Path::new(&dir)),
        _ => Err(invalid(
            "usage: argus-ingest live CAMERA_RUNTIME < private.json",
        )),
    }
}
