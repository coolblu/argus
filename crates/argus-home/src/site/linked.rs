use super::{
    App, Bytes, Fault, IntoResponse, Json, Response, Result, State, header, parse, timeout,
};
use crate::observe;
use axum::body::Body;
use futures::stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines, Take},
    net::UnixStream,
    sync::Semaphore,
    time::Instant,
};

const UNAVAILABLE: Fault = Fault("link_unavailable");
const LIMIT: u64 = 256 * 1024;

pub(super) struct Connection {
    socket: Option<PathBuf>,
    views: Arc<Semaphore>,
    listing: Semaphore,
}

type Replies = Lines<BufReader<Take<UnixStream>>>;

fn local(path: &Path, socket: bool) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        m.uid() == rustix::process::getuid().as_raw()
            && m.mode() & 0o777 == if socket { 0o600 } else { 0o700 }
            && if socket {
                m.file_type().is_socket() && m.nlink() == 1
            } else {
                m.is_dir()
            }
    })
}

impl Connection {
    pub(super) fn new(root: &Path, access: &super::Access) -> Self {
        Self {
            socket: access
                .laboratory()
                .then(|| root.join("connections/home.sock")),
            views: Arc::new(Semaphore::new(4)),
            listing: Semaphore::new(2),
        }
    }
    pub(super) fn remaining(&self) -> usize {
        self.socket
            .as_ref()
            .map_or(0, |_| self.views.available_permits())
    }
    pub(super) fn present(&self) -> bool {
        self.socket.as_ref().is_some_and(|path| {
            path.parent().is_some_and(|dir| local(dir, false)) && local(path, true)
        })
    }
    async fn open(&self, request: &Value) -> Result<Replies> {
        if !self.present() {
            return Err(UNAVAILABLE);
        }
        let mut socket = UnixStream::connect(self.socket.as_ref().ok_or(UNAVAILABLE)?)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if socket.peer_cred().map_err(|_| UNAVAILABLE)?.uid() != rustix::process::getuid().as_raw()
        {
            return Err(UNAVAILABLE);
        }
        let line = format!("{request}\n");
        socket
            .write_all(line.as_bytes())
            .await
            .map_err(|_| UNAVAILABLE)?;
        Ok(BufReader::new(socket.take(LIMIT)).lines())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}

#[derive(Deserialize, Serialize)]
struct Device {
    id: String,
    brand: String,
    kind: String,
    name: String,
    state: String,
    live: bool,
    data_channel: bool,
}

impl Device {
    fn valid(&self) -> bool {
        valid_id(&self.id)
            && matches!(self.brand.as_str(), "eufy" | "ring" | "vivint" | "nest")
            && matches!(
                self.kind.as_str(),
                "camera" | "doorbell" | "hub" | "contact" | "motion" | "safety" | "glass"
            )
            && matches!(
                self.state.as_str(),
                "available" | "unavailable" | "unknown" | "on" | "off"
            )
            && !self.name.contains('@')
            && !self.name.contains("://")
            && super::camera::name(&self.name).is_ok_and(|s| s == self.name)
            && (!self.live || matches!(self.kind.as_str(), "camera" | "doorbell"))
    }
}

async fn first(replies: &mut Replies) -> Result<String> {
    replies
        .next_line()
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAVAILABLE)
}

pub(super) async fn list(State(s): State<App>) -> Result<Json<Value>> {
    let _permit = s.link.listing.try_acquire().map_err(|_| Fault("busy"))?;
    let records = timeout(Duration::from_secs(4), async {
        let mut replies = s.link.open(&json!({"op":"list"})).await?;
        let line = first(&mut replies).await?;
        serde_json::from_str::<Vec<Device>>(&line).map_err(|_| UNAVAILABLE)
    })
    .await
    .map_err(|_| UNAVAILABLE)??;
    if records.len() > 128 || !records.iter().all(Device::valid) {
        return Err(UNAVAILABLE);
    }
    Ok(Json(json!({"devices":records})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    id: String,
    offer: String,
}

fn passive(sdp: &str) -> bool {
    let mut media = None;
    let mut video = false;
    let mut audio = false;
    let mut channel = false;
    for line in sdp.lines() {
        if line.starts_with("m=") {
            if media == Some(false) {
                return false;
            }
            media = match line.split_ascii_whitespace().next() {
                Some("m=video") if !video => {
                    video = true;
                    Some(false)
                }
                Some("m=audio") if !audio => {
                    audio = true;
                    Some(false)
                }
                Some("m=application") if !channel => {
                    channel = true;
                    None
                }
                _ => return false,
            };
        } else if line == "a=recvonly" {
            if media != Some(false) {
                return false;
            }
            media = Some(true);
        } else if matches!(line.trim(), "a=sendrecv" | "a=sendonly" | "a=inactive") {
            return false;
        }
    }
    video && media != Some(false)
}

fn signal(line: &str) -> Option<Value> {
    let packet = serde_json::from_str::<Value>(line).ok()?;
    let safe = match packet["type"].as_str()? {
        "answer" => json!({"type":"answer","answer":packet["answer"].as_str()?}),
        "candidate" => {
            let c = &packet["candidate"];
            json!({"type":"candidate","candidate":{"candidate":c["candidate"].as_str()?,
                "sdpMid":c["sdpMid"].as_str(),"sdpMLineIndex":c["sdpMLineIndex"].as_u64()}})
        }
        "error" => json!({"type":"error"}),
        _ => return None,
    };
    Some(safe)
}

pub(super) async fn view(State(s): State<App>, body: Bytes) -> Result<Response> {
    let input: Offer = parse(&body)?;
    if !valid_id(&input.id) || input.offer.len() > 32768 || !passive(&input.offer) {
        return Err(Fault("input"));
    }
    let permit = s
        .link
        .views
        .clone()
        .try_acquire_owned()
        .map_err(|_| Fault("busy"))?;
    let replies = timeout(Duration::from_secs(5), async {
        let mut replies = s
            .link
            .open(&json!({"op":"view","id":input.id,"offer":input.offer}))
            .await?;
        match first(&mut replies).await?.as_str() {
            "ready" => Ok(replies),
            "busy" => Err(Fault("busy")),
            "offline" => Err(Fault("device_offline")),
            _ => Err(UNAVAILABLE),
        }
    })
    .await
    .map_err(|_| UNAVAILABLE)??;
    let deadline = Instant::now() + Duration::from_secs(45);
    let answer = Some(observe::start("linked_answer"));
    let output = stream::unfold(Some((replies, permit, answer)), move |state| async move {
        let (mut replies, permit, mut pending) = state?;
        let message = match tokio::time::timeout_at(deadline, replies.next_line()).await {
            Ok(Ok(Some(line))) => signal(&line).unwrap_or_else(|| json!({"type":"error"})),
            Ok(Ok(None)) if pending.is_none() => return None,
            _ => json!({"type":"error"}),
        };
        if message["type"] == "error" {
            if let Some(timer) = pending.take() {
                timer.end(Some("link_unavailable"), 0);
            } else {
                observe::incident("linked_signal", "link_unavailable", None);
            }
        } else if message["type"] == "answer"
            && let Some(timer) = pending.take()
        {
            timer.end(None, 0);
        }
        let bytes = Bytes::from(format!("{message}\n"));
        let more = (message["type"] != "error").then_some((replies, permit, pending));
        Some((Ok::<_, io::Error>(bytes), more))
    });
    Ok((
        [(header::CONTENT_TYPE, "application/x-ndjson")],
        Body::from_stream(output),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_ignores_a_same_host_provider() -> io::Result<()> {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        let root = std::env::temp_dir().join(format!("argus-provider-{}", std::process::id()));
        fs::create_dir(&root)?;
        fs::set_permissions(&root, Permissions::from_mode(0o700))?;
        let directory = root.join("connections");
        fs::create_dir(&directory)?;
        fs::set_permissions(&directory, Permissions::from_mode(0o700))?;
        let socket = directory.join("home.sock");
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, Permissions::from_mode(0o600))?;
        let config = root.join("service.json");
        fs::write(
            &config,
            br#"{"hostname":"argus.example.ts.net","owner":77}"#,
        )?;
        let access = super::super::Access::load(&root)?;
        let available = Connection::new(&root, &access).present();
        drop(listener);
        fs::remove_file(socket)?;
        fs::remove_file(config)?;
        fs::remove_dir(directory)?;
        fs::remove_dir(root)?;
        assert!(!available, "production recognized a local provider");
        Ok(())
    }

    #[test]
    fn browser_offers_receive_only() {
        assert!(passive(
            "m=audio 9\r\na=recvonly\r\nm=video 9\r\na=recvonly\r\nm=application 9\r\n"
        ));
        assert!(!passive("m=video 9\na=sendrecv"));
        assert!(!passive("m=audio 9\na=sendonly\nm=video 9\na=recvonly"));
        assert!(!passive("m=video 9\nm=application 9"));
        assert!(!passive("m=audio 9\na=recvonly"));
        assert!(!passive("m=video 9\na=recvonly\na=recvonly"));
        assert!(!passive("m=video 9\na=recvonly\na=inactive"));
        assert!(!passive(
            "m=video 9\na=recvonly\nm=audio 9\na=recvonly\nm=audio 9\na=recvonly"
        ));
    }
}
