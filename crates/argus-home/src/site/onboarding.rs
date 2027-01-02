use super::{
    App, Bytes, Fault, Id, IntoResponse, Json, Response, Result, State, camera, header, parse,
    timeout,
};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, client::conn::http1};
use hyper_util::rt::TokioIo;
use qrcode::{QrCode, render::svg};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::net::TcpStream;

const BRIDGE: Fault = Fault("bridge");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    address: IpAddr,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    brand: String,
    method: String,
    source: String,
    #[serde(default)]
    sample: bool,
}

pub(super) async fn phone(State(s): State<App>, Id(page): Id<String>) -> Result<Response> {
    let (brand, step) = page.split_once('.').unwrap_or((&page, ""));
    let route = match (brand, step) {
        ("home", "") => String::new(),
        ("import", num) => {
            let (number, app) = num.split_once('.').unwrap_or((num, ""));
            let id = number.parse::<i64>().map_err(|_| Fault("input"))?;
            let brand = s.library.source(id)?.0;
            match (brand.as_str(), app) {
                (_, "") => format!("#import/{id}"),
                ("ring", "webRing") | ("nest", "classic" | "homeWeb") => {
                    format!("#import/{id}/{app}")
                }
                _ => return Err(Fault("input")),
            }
        }
        ("eufy" | "vivint" | "nest" | "ring" | "other", "") => format!("#add/{brand}"),
        (
            "eufy" | "vivint" | "nest" | "ring" | "other",
            "files" | "bridge" | "go" | "shared" | "learn",
        )
        | ("eufy", "solo" | "station" | "unknown" | "eufy")
        | ("vivint" | "other", "direct")
        | ("nest", "classic" | "homeWeb")
        | ("ring" | "nest", "scrypted")
        | ("ring", "webRing" | "mqtt") => format!("#add/{brand}/{step}"),
        _ => return Err(Fault("input")),
    };
    let url = format!("{}/{route}", s.access.origin);
    let code = QrCode::new(url).map_err(|_| Fault("input"))?;
    let image = code.render::<svg::Color>().min_dimensions(240, 240).build();
    Ok(([(header::CONTENT_TYPE, "image/svg+xml")], image).into_response())
}

fn names(body: &[u8]) -> Result<Vec<String>> {
    let streams: BTreeMap<String, Value> = serde_json::from_slice(body).map_err(|_| BRIDGE)?;
    Ok(streams
        .into_iter()
        .filter_map(|(name, info)| {
            let published = info
                .get("producers")
                .is_some_and(|v| v.is_array() || v.is_null());
            let valid = !name.is_empty()
                && name.len() <= 64
                && !name.starts_with('.')
                && name.trim() == name
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '));
            (published && valid).then_some(name)
        })
        .take(128)
        .collect())
}

async fn catalog(ip: IpAddr) -> Result<Vec<String>> {
    let addr = SocketAddr::new(ip, 1984);
    let socket = TcpStream::connect(addr).await.map_err(|_| BRIDGE)?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| BRIDGE)?;
    let read = async {
        let req = Request::get("/api/streams")
            .header(header::HOST, addr.to_string())
            .header(header::ACCEPT, "application/json")
            .header(header::CONNECTION, "close")
            .body(Empty::<Bytes>::new())
            .map_err(|_| BRIDGE)?;
        let response = sender.send_request(req).await.map_err(|_| BRIDGE)?;
        if !response.status().is_success() {
            return Err(BRIDGE);
        }
        let body = Limited::new(response.into_body(), 512 * 1024)
            .collect()
            .await
            .map_err(|_| BRIDGE)?
            .to_bytes();
        names(&body)
    };
    let drive = async {
        connection.await.map_err(|_| BRIDGE)?;
        std::future::pending().await
    };
    tokio::select! {biased;
        result=read=>result,
        result=drive=>result,
    }
}

pub(super) async fn streams(State(s): State<App>, body: Bytes) -> Result<Json<Value>> {
    let cfg: Catalog = parse(&body).map_err(|_| Fault("bridge_address"))?;
    if !camera::private(cfg.address, s.access.laboratory()) {
        return Err(Fault("bridge_address"));
    }
    let _permit = s.setup.try_acquire().map_err(|_| Fault("busy"))?;
    let streams = timeout(Duration::from_secs(5), catalog(cfg.address))
        .await
        .map_err(|_| BRIDGE)??;
    Ok(Json(json!({"streams":streams})))
}

fn preview_body(movie: &crate::media::Movie, poster: Bytes, sample: bool) -> Result<Response> {
    if !sample
        || movie.frames.len() < 2
        || movie.frames.iter().map(|f| f.data.len()).sum::<usize>() > 12 * 1024 * 1024
    {
        return Ok(([(header::CONTENT_TYPE, "image/jpeg")], poster).into_response());
    }
    let video = movie.mp4()?;
    let boundary = format!("argus-{:x}", Sha256::digest(&video));
    let mut body = Vec::with_capacity(poster.len() + video.len() + 512);
    for (name, mime, data) in [
        ("poster", "image/jpeg", &poster[..]),
        ("clip", "video/mp4", &video[..]),
    ] {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes());
        body.extend_from_slice(data);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    Ok((
        [(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )],
        body,
    )
        .into_response())
}

pub(super) async fn preview(
    State(s): State<App>,
    super::Extension(viewer): super::Extension<super::Viewer>,
    body: Bytes,
) -> Result<Response> {
    let cfg: Preview = parse(&body)?;
    let source = s.camera_source(viewer, &cfg.brand, &cfg.method, &cfg.source)?;
    if cfg.method == "files" {
        return Err(Fault("link"));
    }
    let _setup = s.setup.try_acquire().map_err(|_| Fault("busy"))?;
    s.jobs.permit_preview(&s.library, source)?;
    let (movie, ended) = camera::sample(&s, source).await?;
    let checked = s.examine(&movie, false).await?;
    let mut response = preview_body(&movie, checked.poster, cfg.sample)?;
    let headers = response.headers_mut();
    if ended {
        headers.insert("x-ended", "1".parse().map_err(|_| Fault("input"))?);
    }
    for (key, value) in [
        ("x-codec", movie.format.codec.to_string()),
        ("x-width", movie.format.width.to_string()),
        ("x-height", movie.format.height.to_string()),
        ("x-depth", checked.depth.to_string()),
        ("x-frames", movie.frames.len().to_string()),
        ("x-duration", movie.duration().to_string()),
    ] {
        headers.insert(key, value.parse().map_err(|_| Fault("input"))?);
    }
    Ok(response)
}
