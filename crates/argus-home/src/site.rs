mod delivery;
mod devices;
mod discovery;
mod linked;
mod notifications;
mod onboarding;

use crate::{
    access::{Access, Peer, Viewer},
    camera::{self, Jobs},
    fault::{Fault, Result},
    library::{self, Clip, Library, Target},
    media, observe, verify,
};
use axum::{
    Extension, Json, Router,
    body::{Bytes, to_bytes},
    extract::{ConnectInfo, DefaultBodyLimit, Path as Id, Request, State},
    http::{
        StatusCode,
        header::{self, HeaderValue},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Semaphore, task::spawn_blocking, time::timeout};

pub(super) struct Service {
    pub(super) access: Access,
    pub(super) library: Arc<Library>,
    pub(super) jobs: Jobs,
    pub(super) ring: camera::ring::Connection,
    pub(super) vivint: Arc<camera::vivint::Connection>,
    eufy: Arc<camera::eufy::Connection>,
    pub(super) monitor: observe::Monitor,
    pub(super) alerts: crate::push::Alerts,
    reader: PathBuf,
    link: linked::Connection,
    decode: Semaphore,
    storage_task: Mutex<Option<&'static str>>,
    setup: Semaphore,
    last_discovery: std::sync::Mutex<Option<std::time::Instant>>,
    pub(super) finished: tokio::sync::Notify,
}

struct StorageTask<'a>(&'a Mutex<Option<&'static str>>);

impl Drop for StorageTask<'_> {
    fn drop(&mut self) {
        if let Ok(mut task) = self.0.lock() {
            *task = None;
        }
    }
}

impl Service {
    fn camera_source<'s>(
        &self,
        viewer: Viewer,
        brand: &str,
        method: &str,
        source: &'s str,
    ) -> Result<&'s str> {
        if brand == "ring" && method == "ringLive" {
            return self.ring.selection(viewer, source);
        }
        if brand == "vivint" && method == "vivintLive" {
            return self.vivint.selection(viewer, source);
        }
        camera::validate(brand, method, source, self.access.laboratory())?;
        Ok(source)
    }

    fn start_storage(&self, action: &'static str) -> Result<StorageTask<'_>> {
        let mut active = self.storage_task.lock().map_err(|_| Fault("busy"))?;
        if active.is_some() {
            return Err(Fault("busy"));
        }
        *active = Some(action);
        Ok(StorageTask(&self.storage_task))
    }

    fn storage_task(&self) -> Result<Option<&'static str>> {
        self.storage_task
            .lock()
            .map(|task| *task)
            .map_err(|_| Fault("busy"))
    }

    pub(super) fn open(root: &Path) -> io::Result<Self> {
        let meta = root.symlink_metadata()?;
        if !meta.is_dir()
            || meta.mode() & 0o077 != 0
            || meta.uid() != rustix::process::getuid().as_raw()
            || root.canonicalize()? != root
        {
            return Err(io::Error::other("expected an owned private directory"));
        }
        let reader = std::env::current_exe()?.with_file_name("argus-recorder");
        if !reader.symlink_metadata()?.is_file() {
            return Err(io::Error::other("native recorder unavailable"));
        }
        let access = Access::load(root)?;
        Ok(Self {
            link: linked::Connection::new(root, &access),
            ring: camera::ring::Connection::new(root, access.laboratory()),
            vivint: camera::vivint::Connection::new(root, access.laboratory()),
            eufy: camera::eufy::Connection::new(root, access.laboratory()),
            library: Arc::new(
                Library::open(root, access.laboratory()).map_err(|e| io::Error::other(e.0))?,
            ),
            access,
            jobs: Jobs::default(),
            monitor: observe::Monitor::default(),
            alerts: crate::push::Alerts::default(),
            reader,
            decode: Semaphore::new(2),
            storage_task: Mutex::default(),
            setup: Semaphore::new(1),
            last_discovery: std::sync::Mutex::default(),
            finished: tokio::sync::Notify::new(),
        })
    }

    pub(super) fn pipeline(&self) -> Value {
        json!({
            "camera_sessions":self.jobs.diagnostics(),
            "decode_free":self.decode.available_permits(),
            "import_free":usize::from(self.storage_task().is_ok_and(|task| task.is_none())),
            "setup_free":self.setup.available_permits(),
            "linked_free":self.link.remaining(),
            "storage":self.library.capacity()
        })
    }

    pub(super) fn begin(self: &Arc<Self>) -> io::Result<library::storage::drives::Restore> {
        self.alerts.start(self);
        let plan = self
            .library
            .restore_plan()
            .map_err(|e| io::Error::other(e.0))?;
        if plan.selected.is_none() {
            self.resume()?;
        }
        Ok(plan)
    }

    pub(super) async fn restore(self: &Arc<Self>, plan: &Arc<library::storage::drives::Restore>) {
        for id in plan.selected.iter().chain(&plan.others) {
            if !plan.running() {
                break;
            }
            let library = self.library.clone();
            let attempt = observe::start("drive_reopen");
            let current = id.clone();
            let request = plan.clone();
            let result =
                spawn_blocking(move || library.reopen_drive(&current, Some(&request))).await;
            if attempt
                .result(result.unwrap_or(Err(Fault("interrupted"))))
                .unwrap_or(false)
                && plan.selected.as_ref() == Some(id)
                && plan.running()
            {
                if self.resume().is_err() {
                    observe::incident("resume", "storage", None);
                }
                self.monitor.restored.notify_one();
            }
        }
    }

    fn resume(self: &Arc<Self>) -> io::Result<()> {
        for id in self.library.resume().map_err(|e| io::Error::other(e.0))? {
            if let Err(e) = self.start(id, 0, false, None) {
                observe::incident("resume", e.0, Some(id));
            }
        }
        Ok(())
    }

    pub(super) async fn examine(
        &self,
        movie: &media::Movie,
        capture: bool,
    ) -> Result<verify::Preview> {
        let _permit = observe::start("decode_wait")
            .result(self.decode.acquire().await.map_err(|_| Fault("busy")))?;
        verify::check(&self.reader, movie, None, capture).await
    }

    pub(super) async fn publish(&self, target: Target, checked: verify::Checked) -> Result<Clip> {
        let db = self.library.clone();
        observe::start("publish")
            .result(spawn_blocking(move || db.store(target, &checked, &[])).await?)
    }
}

/// Changes that need a sign-in checked now rather than a remembered one.
const FRESH: [&str; 6] = [
    "/api/alerts",
    "/api/ring",
    "/api/vivint",
    "/api/eufy",
    "/api/setup/preview",
    "/api/cameras",
];

type App = Arc<Service>;

async fn guard(
    State(s): State<App>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    mut req: Request,
    next: Next,
) -> Response {
    let entered = std::time::Instant::now();
    let gate = observe::start("access");
    let path = req.uri().path();
    let fresh = (req.method() == axum::http::Method::POST
        && (path.starts_with("/api/storage/drives")
            || (path.starts_with("/api/cameras/")
                && (path.ends_with("/start")
                    || path.ends_with("/stop")
                    || path.ends_with("/record")))
            || FRESH.contains(&path)))
        || (req.method() == axum::http::Method::PATCH && path.starts_with("/api/cameras/"));
    let Some(viewer) = s
        .access
        .viewer(peer, req.headers(), req.method(), fresh)
        .await
    else {
        gate.end(Some("forbidden"), 0);
        return (
            StatusCode::FORBIDDEN,
            [(header::CACHE_CONTROL, "private, no-store")],
        )
            .into_response();
    };
    req.extensions_mut().insert(viewer);
    gate.end(None, 0);
    let route = match req.uri().path() {
        "/api/home" => "home",
        "/api/ring" => "ring_setup",
        "/api/vivint" => "vivint_setup",
        "/api/eufy" => "eufy_setup",
        "/api/setup/preview" => "preview",
        "/api/setup/streams" => "bridge",
        "/api/setup/discover" => "discovery",
        "/api/storage" | "/api/storage/drives" => "storage",
        "/api/storage/drives/check" => "drive_review",
        "/api/storage/drives/format" => "drive_format",
        "/api/connections" => "devices",
        "/api/connections/view" => "linked_view",
        p if p.starts_with("/api/setup/import/") || p.ends_with("/import") => "import",
        p if p.starts_with("/api/recheck/") => "recheck",
        p if p.starts_with("/api/media/") => "media_open",
        p if p.starts_with("/api/poster/") => "poster",
        p if p.starts_with("/api/clips/") => "catalog",
        p if p.starts_with("/api/admin/") => "admin",
        p if p.ends_with("/view") => "live_wait",
        p if p.ends_with("/talk") => "talk",
        p if p.starts_with("/api/") => "control",
        _ => "assets",
    };
    let accepted = std::time::Instant::now();
    let timer = observe::start(route);
    let mut res = next.run(req).await;
    let reason = if res.status().is_success() || res.status().is_redirection() {
        None
    } else {
        Some(res.extensions().get::<Fault>().map_or(
            if res.status().is_server_error() {
                "server"
            } else {
                "request"
            },
            |e| e.0,
        ))
    };
    timer.end(reason, 0);
    let h = res.headers_mut();
    if route == "live_wait" && reason.is_none() {
        let check = accepted.saturating_duration_since(entered).as_millis();
        let wait = accepted.elapsed().as_millis();
        if let Ok(timing) = HeaderValue::from_str(&format!("access;dur={check}, live;dur={wait}")) {
            h.append("server-timing", timing);
        }
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(self), geolocation=()"),
    );
    h.insert("content-security-policy",HeaderValue::from_static("default-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'none'; img-src 'self' blob:; manifest-src 'self'; worker-src 'self'; script-src 'self'; style-src 'self'; media-src 'self' blob:; connect-src 'self'"));
    res
}

async fn diagnostics(State(s): State<App>, uri: axum::http::Uri) -> Result<Json<Value>> {
    let after = match uri.query() {
        Some(raw) => raw
            .strip_prefix("after=")
            .and_then(|n| n.parse::<u64>().ok())
            .ok_or(Fault("input"))?,
        None => 0,
    };
    Ok(Json(
        spawn_blocking(move || s.monitor.report(&s, Some(after))).await?,
    ))
}

async fn overview(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
) -> Result<Json<Value>> {
    let (cameras, storage, destination) = s.library.list()?;
    Ok(Json(
        json!({"cameras":cameras,"ring":s.ring.overview(viewer),"vivint":s.vivint.overview(viewer),"eufy":s.eufy.overview(viewer),"storage":storage,"destination":destination,"storage_task":s.storage_task()?,"drive_setup":s.library.drive_setup(viewer),"jobs":s.jobs.states()?,"now":library::now(),"lab":s.access.laboratory(),"linked":s.link.present(),"all_serve_users":s.access.allow_all_serve_users}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCamera {
    name: String,
    device: Option<library::devices::Link>,
    brand: String,
    method: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    mode: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    name: String,
    method: Option<String>,
    #[serde(default)]
    source: String,
    #[serde(default)]
    mode: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    seconds: u64,
    #[serde(default)]
    watch: bool,
    viewer: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    session: i64,
    viewer: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quota {
    gib: u64,
    reserve_gib: Option<u64>,
    revision: Option<u64>,
}

fn parse<T: serde::de::DeserializeOwned>(b: &[u8]) -> Result<T> {
    serde_json::from_slice(b).map_err(|_| Fault("input"))
}

async fn ring(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    body: Bytes,
) -> Result<Json<Value>> {
    if viewer != Viewer::Owner || s.access.laboratory() {
        return Err(Fault("ring_owner"));
    }
    Ok(Json(s.ring.manage(viewer, parse(&body)?).await?))
}

async fn vivint(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    body: Bytes,
) -> Result<Json<Value>> {
    if viewer != Viewer::Owner || s.access.laboratory() {
        return Err(Fault("vivint_owner"));
    }
    Ok(Json(s.vivint.manage(viewer, parse(&body)?).await?))
}

async fn eufy(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    body: Bytes,
) -> Result<Json<Value>> {
    if viewer != Viewer::Owner || s.access.laboratory() {
        return Err(Fault("eufy_owner"));
    }
    Ok(Json(s.eufy.manage(viewer, parse(&body)?).await?))
}

async fn add(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    body: Bytes,
) -> Result<Json<Value>> {
    let c: NewCamera = parse(&body)?;
    let source = s.camera_source(viewer, &c.brand, &c.method, &c.source)?;
    camera::mode(&c.brand, &c.method, &c.mode)?;
    let id = s.library.add(
        camera::name(&c.name)?,
        &c.brand,
        &c.method,
        source,
        &c.mode,
        c.device.as_ref(),
    )?;
    Ok(Json(json!({"id":id})))
}

async fn change(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    Id(id): Id<i64>,
    body: Bytes,
) -> Result<StatusCode> {
    let c: Update = parse(&body)?;
    let name = camera::name(&c.name)?;
    if let Some(method) = c.method {
        let (brand, _, _, _) = s.library.source(id)?;
        camera::mode(&brand, &method, &c.mode)?;
        let source = s.camera_source(viewer, &brand, &method, &c.source)?;
        s.jobs.idle(id, || {
            s.library.change(id, name, Some((&method, source, &c.mode)))
        })?;
    } else {
        if !c.source.is_empty() || !c.mode.is_empty() {
            return Err(Fault("input"));
        }
        s.library.change(id, name, None)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(State(s): State<App>, Id(id): Id<i64>) -> Result<StatusCode> {
    s.jobs.idle(id, || s.library.remove(id))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start(
    State(s): State<App>,
    Id(id): Id<i64>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let cmd: Capture = parse(&body)?;
    let job = s.start(id, cmd.seconds, cmd.watch, cmd.viewer)?;
    if cmd.watch
        && let Some(viewer) = cmd.viewer
        && headers
            .get(header::ACCEPT)
            .is_some_and(|h| h == "video/mp4")
        && let Some((part, talk)) = s.jobs.opening(id, &job, viewer)?
    {
        let mut response = live_part(part, talk);
        let status = serde_json::to_string(&job).map_err(|_| Fault("input"))?;
        response.headers_mut().insert(
            "x-job",
            HeaderValue::from_str(&status).map_err(|_| Fault("input"))?,
        );
        return Ok(response);
    }
    Ok(Json(job).into_response())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Output {
    #[default]
    Stream,
    Group,
    Still,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    session: i64,
    viewer: u64,
    after: u64,
    #[serde(default)]
    output: Output,
}

async fn view(State(s): State<App>, Id(id): Id<i64>, body: Bytes) -> Result<Response> {
    let cmd: View = parse(&body)?;
    if !matches!(cmd.output, Output::Stream) {
        let Some(segment) = s.jobs.group(id, cmd.session, cmd.viewer, cmd.after)? else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        return Ok(if matches!(cmd.output, Output::Still) {
            (
                [
                    ("content-type", "image/jpeg".to_owned()),
                    ("x-part", segment.id.to_string()),
                ],
                segment.poster,
            )
                .into_response()
        } else {
            full_group(segment)
        });
    }
    let Some((part, talk)) = s.jobs.view(id, cmd.session, cmd.viewer, cmd.after).await? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok(live_part(part, talk))
}

fn live_part(part: camera::Part, talk: &'static str) -> Response {
    (
        [
            ("content-type", "video/mp4".to_owned()),
            ("server-timing", part.pacing(std::time::Instant::now())),
            ("x-codec", part.codec),
            ("x-part", part.sequence.to_string()),
            ("x-sync", u8::from(part.independent).to_string()),
            ("x-audio", u8::from(part.sound).to_string()),
            ("x-talk", talk.to_owned()),
        ],
        part.bytes,
    )
        .into_response()
}

async fn talk(
    State(s): State<App>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    Id(id): Id<i64>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    let speech: camera::talk::Speech = parse(&body)?;
    if speech.begins()
        && s.access
            .viewer(peer, &headers, &axum::http::Method::POST, true)
            .await
            .is_none()
    {
        return Ok(StatusCode::FORBIDDEN);
    }
    s.jobs.talk(id, speech)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn save_view(
    State(s): State<App>,
    Id(id): Id<i64>,
    body: Bytes,
) -> Result<Json<camera::State>> {
    let cmd: Stop = parse(&body)?;
    Ok(Json(s.save_view(
        id,
        cmd.session,
        cmd.viewer.ok_or(Fault("input"))?,
    )?))
}

async fn stop(State(s): State<App>, Id(id): Id<i64>, body: Bytes) -> Result<StatusCode> {
    let stop = parse::<Stop>(&body)?;
    s.stop(id, stop.session, stop.viewer)?;
    Ok(StatusCode::ACCEPTED)
}

async fn locations(State(s): State<App>) -> Result<Json<Value>> {
    Ok(Json(spawn_blocking(move || s.library.choices()).await??))
}

async fn choose(State(s): State<App>, body: Bytes) -> Result<StatusCode> {
    let request: library::storage::Selection = parse(&body)?;
    spawn_blocking(move || {
        let _permit = s.start_storage("selecting")?;
        s.jobs.change_storage(|| Ok(()))?;
        s.library.reconnect(&request)?;
        s.jobs.change_storage(|| s.library.choose(&request))
    })
    .await??;
    Ok(StatusCode::NO_CONTENT)
}

async fn scan_drives(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
) -> Result<Json<Value>> {
    Ok(Json(
        spawn_blocking(move || {
            let _permit = s.setup.try_acquire().map_err(|_| Fault("busy"))?;
            if s.storage_task()?.is_some() {
                return Err(Fault("busy"));
            }
            s.library.available_drives(viewer)
        })
        .await??,
    ))
}

async fn connect_drive(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    body: Bytes,
) -> Result<StatusCode> {
    let request: library::storage::drives::ConnectionRequest = parse(&body)?;
    spawn_blocking(move || {
        let _permit = s.start_storage("connecting")?;
        s.jobs.change_storage(|| Ok(()))?;
        let volume = match s.library.prepare_drive(viewer, &request) {
            Err(Fault("drive_offline")) => return Err(Fault("drive_connect")),
            result => result?,
        };
        s.jobs
            .change_storage(|| s.library.select_drive(&request, volume))
    })
    .await??;
    Ok(StatusCode::NO_CONTENT)
}

async fn review_disk(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    body: Bytes,
) -> Result<Json<Value>> {
    let target = parse(&body)?;
    Ok(Json(
        spawn_blocking(move || {
            let _permit = s.start_storage("checking")?;
            s.library.review_disk(viewer, target)
        })
        .await??,
    ))
}

async fn format_disk(
    State(s): State<App>,
    Extension(viewer): Extension<Viewer>,
    body: Bytes,
) -> Result<StatusCode> {
    let confirmation = parse(&body)?;
    spawn_blocking(move || {
        let _permit = s.start_storage("formatting")?;
        s.jobs.change_storage(|| Ok(()))?;
        s.library.format_disk(viewer, &confirmation)
    })
    .await??;
    Ok(StatusCode::NO_CONTENT)
}

async fn quota(State(s): State<App>, body: Bytes) -> Result<StatusCode> {
    let q: Quota = parse(&body)?;
    let _task = s.start_storage("limits")?;
    s.library.quota(q.gib, q.reserve_gib, q.revision)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn clips(
    State(s): State<App>,
    uri: axum::http::Uri,
    Id((id, from, until, before)): Id<(i64, u64, u64, i64)>,
) -> Result<Json<Value>> {
    let limit = if uri.query() == Some("timeline") {
        512
    } else {
        48
    };
    let mut items =
        spawn_blocking(move || s.library.clips(id, from, until, before, limit)).await??;
    let more = items.len() > limit;
    items.truncate(limit);
    let mut page = json!({"clips":items,"more":more});
    if uri.query() == Some("timeline") {
        page["replay"] = true.into();
    }
    Ok(Json(page))
}

async fn upload(State(s): State<App>, Id(id): Id<i64>, req: Request) -> Result<Json<Clip>> {
    s.library.source(id)?;
    import(s, Target::Camera(id), req).await
}

async fn first(State(s): State<App>, Id(brand): Id<String>, req: Request) -> Result<Json<Clip>> {
    camera::validate(&brand, "files", "", s.access.laboratory())?;
    let raw = req.headers().get("x-argus-label").ok_or(Fault("name"))?;
    let decoded = percent_encoding::percent_decode(raw.as_bytes())
        .decode_utf8()
        .map_err(|_| Fault("name"))?;
    let name = camera::name(&decoded)?.to_owned();
    import(s, Target::New { name, brand }, req).await
}

async fn import(s: App, target: Target, req: Request) -> Result<Json<Clip>> {
    let _permit = s.start_storage("importing")?;
    let length = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<usize>().ok())
        .ok_or(Fault("size"))?;
    if !(1..=media::LIMIT).contains(&length) {
        return Err(Fault("size"));
    }
    s.library.room(length as u64)?;
    let incoming = observe::start("upload");
    let body = incoming.result(
        timeout(
            Duration::from_secs(300),
            to_bytes(req.into_body(), media::LIMIT),
        )
        .await
        .map_err(|_| Fault("timeout"))
        .and_then(|body| body.map_err(|_| Fault("size"))),
    )?;
    if body.len() != length {
        return Err(Fault("size"));
    }
    let movie = observe::start("parse").result(media::parse(&body))?;
    let preview = s.examine(&movie, false).await?;
    Ok(Json(s.publish(target, preview.archive(&movie)?).await?))
}

async fn recheck(State(s): State<App>, Id(id): Id<i64>) -> Result<StatusCode> {
    let _file = s.start_storage("verifying")?;
    let _permit = observe::start("decode_wait")
        .result(s.decode.acquire().await.map_err(|_| Fault("busy")))?;
    let db = s.library.clone();
    let read = observe::start("read_clip");
    let (depth, movie, poster) = read.result(
        spawn_blocking(move || -> Result<_> {
            let (depth, movie) = db.confirmed(id)?;
            Ok((depth, movie, db.poster(id)?))
        })
        .await?,
    )?;
    if verify::check(&s.reader, &movie, Some(poster), false)
        .await?
        .depth
        != depth
    {
        return Err(Fault("changed"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn discard(State(s): State<App>, Id((id, clip)): Id<(i64, i64)>) -> Result<StatusCode> {
    s.jobs.discard(id, || s.library.discard(clip, id))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn image(State(s): State<App>, Id(id): Id<i64>) -> Result<Response> {
    let Some(seg) = s.jobs.recent(id)? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], seg.poster).into_response())
}

async fn recent(State(s): State<App>, Id((id, after)): Id<(i64, i64)>) -> Result<Response> {
    let Some(seg) = s.jobs.recent(id)?.filter(|seg| seg.id > after) else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok(full_group(seg))
}

fn full_group(seg: camera::Segment) -> Response {
    (
        [
            ("content-type", "video/mp4".to_owned()),
            ("x-codec", seg.codec),
            ("x-part", seg.id.to_string()),
        ],
        seg.bytes,
    )
        .into_response()
}

pub(super) fn routes(service: App) -> Router {
    Router::new()
        .route("/", get(delivery::page))
        .route("/manifest.webmanifest", get(delivery::manifest))
        .route("/sw.js", get(delivery::worker))
        .route("/app-192.png", get(delivery::small_icon))
        .route("/app-512.png", get(delivery::big_icon))
        .route("/home.css", get(delivery::style))
        .route("/appearance.js", get(delivery::appearance))
        .route("/home.js", get(delivery::script))
        .route("/timeline.js", get(delivery::timeline))
        .route("/alerts.js", get(delivery::alerts))
        .route("/live.js", get(delivery::live))
        .route("/talk.js", get(delivery::talk))
        .route("/pcm.js", get(delivery::pcm))
        .route("/health.js", get(delivery::health))
        .route("/devices.js", get(delivery::equipment))
        .route("/text.js", get(delivery::text))
        .route("/flow.js", get(delivery::flow))
        .route("/zip.js", get(delivery::zip))
        .route("/icon.svg", get(delivery::icon))
        .route("/touch.png", get(delivery::touch))
        .route("/api/home", get(overview))
        .route(
            "/api/alerts",
            post(notifications::control).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/ring", post(ring).layer(DefaultBodyLimit::max(8192)))
        .route(
            "/api/vivint",
            post(vivint).layer(DefaultBodyLimit::max(8192)),
        )
        .route("/api/eufy", post(eufy).layer(DefaultBodyLimit::max(8192)))
        .route("/api/connections", get(linked::list))
        .route(
            "/api/connections/view",
            post(linked::view).layer(DefaultBodyLimit::max(49152)),
        )
        .route("/api/devices", get(devices::list).post(devices::add))
        .route(
            "/api/devices/{id}",
            patch(devices::edit).delete(devices::remove),
        )
        .route("/api/admin/diagnostics", get(diagnostics))
        .route("/api/phone/{page}", get(onboarding::phone))
        .route("/api/setup/discover", post(discovery::find))
        .route("/api/setup/streams", post(onboarding::streams))
        .route("/api/setup/preview", post(onboarding::preview))
        .route("/api/setup/import/{brand}", post(first))
        .route("/api/quota", post(quota))
        .route("/api/storage", get(locations).post(choose))
        .route("/api/storage/drives", get(scan_drives).post(connect_drive))
        .route("/api/storage/drives/check", post(review_disk))
        .route("/api/storage/drives/format", post(format_disk))
        .route("/api/cameras", post(add))
        .route("/api/cameras/{id}", patch(change).delete(remove))
        .route("/api/cameras/{id}/start", post(start))
        .route("/api/cameras/{id}/stop", post(stop))
        .route("/api/cameras/{id}/view", post(view))
        .route(
            "/api/cameras/{id}/talk",
            post(talk).layer(DefaultBodyLimit::max(14_336)),
        )
        .route("/api/cameras/{id}/record", post(save_view))
        .route("/api/cameras/{id}/import", post(upload))
        .route("/api/cameras/{id}/image", get(image))
        .route("/api/cameras/{id}/live/{after}", get(recent))
        .route(
            "/api/cameras/{id}/clips/{clip}",
            axum::routing::delete(discard),
        )
        .route("/api/clips/{id}/{from}/{until}/{before}", get(clips))
        .route("/api/media/{id}", get(delivery::media))
        .route("/api/poster/{id}", get(delivery::poster))
        .route("/api/recheck/{id}", post(recheck))
        .layer(DefaultBodyLimit::max(16384))
        .layer(middleware::from_fn_with_state(service.clone(), guard))
        .with_state(service)
}
