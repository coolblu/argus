use crate::{
    fault::{Fault, Result},
    library::notifications::Device,
    observe, outbound,
    site::Service,
};
use futures::{StreamExt, stream};
use http_body_util::Full;
use hyper::{Request, StatusCode, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use std::{
    sync::{Arc, OnceLock, Weak},
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, task::spawn_blocking, time::timeout};
use webpush::{Client, Subscription, VapidKey};

const INVALID: Fault = Fault("alert_device");
const DELIVERY: Fault = Fault("alert_delivery");

fn provider(endpoint: &str) -> Result<&'static str> {
    let services = [
        ("web.push.apple.com", "/"),
        ("fcm.googleapis.com", "/fcm/send/"),
        ("fcm.googleapis.com", "/wp/"),
        ("updates.push.services.mozilla.com", "/wpush/v2/"),
    ];
    for (host, path) in services {
        if let Some(id) = endpoint
            .strip_prefix("https://")
            .and_then(|s| s.strip_prefix(host))
            .and_then(|s| s.strip_prefix(path))
            && (1..=2048).contains(&id.len())
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_=:".contains(&c))
        {
            return Ok(host);
        }
    }
    Err(INVALID)
}

fn client(key: VapidKey) -> Result<Client> {
    Client::new(key, "https://github.com/coolblu/argus")
        .map(|c| c.with_ttl(Duration::from_secs(60)).with_topic("motion"))
        .map_err(|_| INVALID)
}

pub(super) fn subscription(record: &str) -> Result<Subscription> {
    let sub: Subscription = serde_json::from_str(record).map_err(|_| INVALID)?;
    provider(&sub.endpoint)?;
    sub.validate().map_err(|_| INVALID)?;
    Ok(sub)
}

fn prepare(c: &Client, sub: &Subscription) -> Result<Request<Vec<u8>>> {
    let host = provider(&sub.endpoint)?;
    let mut req = c.request(sub, b"motion").map_err(|_| INVALID)?;
    let path = req.uri().path().parse().map_err(|_| INVALID)?;
    *req.uri_mut() = path;
    req.headers_mut()
        .insert(header::HOST, header::HeaderValue::from_static(host));
    Ok(req)
}

fn receipt(code: StatusCode) -> Result<bool> {
    match code {
        StatusCode::OK | StatusCode::CREATED | StatusCode::ACCEPTED => Ok(false),
        StatusCode::NOT_FOUND | StatusCode::GONE => Ok(true),
        _ => Err(DELIVERY),
    }
}

async fn transmit<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: S,
    req: Request<Vec<u8>>,
) -> Result<bool> {
    let (mut tx, connection) = http1::Builder::new()
        .max_buf_size(16384)
        .handshake(TokioIo::new(socket))
        .await
        .map_err(|_| DELIVERY)?;
    let request = req.map(|data| Full::new(axum::body::Bytes::from(data)));
    let response = tx.send_request(request);
    tokio::pin!(response);
    let result = tokio::select! {
        biased;
        result=&mut response=>result,
        result=connection=>{
            result.map_err(|_|DELIVERY)?;
            response.await
        }
    };
    receipt(result.map_err(|_| DELIVERY)?.status())
}

#[derive(Default)]
pub(super) struct Alerts(OnceLock<mpsc::Sender<(i64, Instant)>>);

impl Alerts {
    pub(super) fn start(&self, app: &Arc<Service>) {
        if app.access.laboratory() {
            return;
        }
        self.0.get_or_init(|| {
            let (tx, rx) = mpsc::channel(8);
            tokio::spawn(worker(Arc::downgrade(app), rx));
            tx
        });
    }

    pub(super) fn motion(&self, id: i64) {
        if let Some(tx) = self.0.get()
            && tx.try_send((id, Instant::now())).is_err()
        {
            observe::incident("motion_alert", "busy", Some(id));
        }
    }
}

async fn worker(service: Weak<Service>, mut rx: mpsc::Receiver<(i64, Instant)>) {
    let mut last = std::collections::HashMap::new();
    while let Some((camera, detected)) = rx.recv().await {
        if detected.elapsed() > Duration::from_secs(30) {
            observe::incident("motion_alert", "stale", Some(camera));
            continue;
        }
        last.retain(|_, t| detected.saturating_duration_since(*t) < Duration::from_secs(20));
        if last.contains_key(&camera) {
            continue;
        }
        let Some(app) = service.upgrade() else {
            break;
        };
        last.insert(camera, detected);
        if let Err(e) = dispatch(&app).await {
            observe::incident("motion_alert", e.0, Some(camera));
        }
    }
}

async fn dispatch(app: &Arc<Service>) -> Result<()> {
    let db = app.library.clone();
    let Some((key, devices)) = spawn_blocking(move || db.alert_list()).await?? else {
        return Ok(());
    };
    let c = client(key)?;
    stream::iter(devices)
        .for_each_concurrent(4, |device| {
            let c = &c;
            async move {
                let timer = observe::start("motion_alert");
                let result = timeout(Duration::from_secs(6), notify(app, &device, c))
                    .await
                    .unwrap_or(Err(DELIVERY));
                if let Err(e) = timer.result(result) {
                    observe::incident("motion_alert", e.0, None);
                }
            }
        })
        .await;
    Ok(())
}

async fn notify(app: &Arc<Service>, device: &Device, c: &Client) -> Result<()> {
    if app.access.subscriber(device.peer).await != Some(device.owner) {
        return Err(Fault("alert_access"));
    }
    let sub = subscription(&device.record)?;
    let host = provider(&sub.endpoint)?;
    let req = prepare(c, &sub)?;
    let socket = outbound::tls(host, 0).await.ok_or(DELIVERY)?;
    let db = app.library.clone();
    let recipient = device.clone();
    if !spawn_blocking(move || db.alert_current(&recipient)).await?? {
        return Ok(());
    }
    if transmit(socket, req).await? {
        let db = app.library.clone();
        let retired = device.clone();
        spawn_blocking(move || db.remove_alert(&retired)).await??;
        return Err(Fault("alert_expired"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use webpush::UserAgent;

    const APPLE: &str = "https://web.push.apple.com/example";

    #[test]
    fn only_supported_browser_services_may_receive_notifications() {
        for url in [
            APPLE,
            "https://fcm.googleapis.com/fcm/send/example:123",
            "https://updates.push.services.mozilla.com/wpush/v2/example_2",
        ] {
            assert!(provider(url).is_ok());
        }
        for url in [
            "http://web.push.apple.com/event",
            "https://web.push.apple.com/",
            "https://web.push.apple.com:9000/abc",
            "https://web.push.apple.com.other.invalid/id",
            "https://web.push.apple.com@other.invalid/id",
            "https://web.push.apple.com/a?data",
            "https://web.push.apple.com/../abc",
            "https://fcm.googleapis.com/other/fire",
            "https://127.0.0.1/send",
            "https://web.push.apple.com/abc#q",
        ] {
            assert!(provider(url).is_err());
        }
    }

    #[tokio::test]
    async fn mock_push_service_receives_only_encrypted_motion_and_returns_expiry() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let browser = UserAgent::generate();
        let sub = browser.subscription(APPLE);
        let req = prepare(&client(VapidKey::generate())?, &sub)?;
        let len = req.body().len();
        let (sender, mut receiver) = tokio::io::duplex(8192);
        let service = async {
            let mut bytes = Vec::new();
            let mut buf = [0u8; 2048];
            let end = loop {
                let n = receiver.read(&mut buf).await?;
                if n == 0 || bytes.len() > 8192 {
                    return Err(DELIVERY);
                }
                bytes.extend_from_slice(&buf[..n]);
                if let Some(split) = bytes.windows(4).position(|v| v == b"\r\n\r\n")
                    && bytes.len() >= split + 4 + len
                {
                    break split + 4;
                }
            };
            assert!(bytes.starts_with(b"POST /example HTTP/1.1\r\n"));
            assert_eq!(bytes.len() - end, len);
            assert_eq!(
                browser.decrypt(&bytes[end..]).map_err(|_| INVALID)?,
                b"motion"
            );
            receiver
                .write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\n\r\n")
                .await?;
            Ok(())
        };
        let (expired, ()) = timeout(Duration::from_secs(2), async {
            tokio::try_join!(transmit(sender, req), service)
        })
        .await
        .map_err(|_| DELIVERY)??;
        assert!(expired);
        Ok(())
    }

    #[test]
    fn encrypted_delivery_contains_no_camera_or_home_information() -> Result<()> {
        let browser = UserAgent::generate();
        let sub = browser.subscription(APPLE);
        let client = client(webpush::VapidKey::generate())?;
        let req = prepare(&client, &sub)?;
        assert_eq!(req.method(), hyper::Method::POST);
        assert_eq!(req.uri().path(), "/example");
        assert!(req.uri().host().is_none());
        assert_eq!(req.headers()["host"], "web.push.apple.com");
        assert_eq!(req.headers()["ttl"], "60");
        assert_ne!(req.body().as_slice(), b"motion");
        assert_eq!(browser.decrypt(req.body()).map_err(|_| INVALID)?, b"motion");
        for code in [201, 202, 404, 410, 301, 429, 502] {
            let status = hyper::StatusCode::from_u16(code).map_err(|_| INVALID)?;
            let result = receipt(status);
            match code {
                201 | 202 => assert_eq!(result, Ok(false)),
                404 | 410 => assert_eq!(result, Ok(true)),
                _ => assert!(result.is_err()),
            }
        }
        Ok(())
    }
}
