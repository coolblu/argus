use super::{BLOCKED, Fault, Result, UNAVAILABLE, peer::endpoint};
use axum::body::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Method, Request, StatusCode, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{
    net::{TcpStream, lookup_host},
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, pki_types::ServerName},
};
use zeroize::{Zeroize, Zeroizing};

pub(super) const USER_AGENT: &str = concat!("Argus-Home/", env!("CARGO_PKG_VERSION"), " (Linux)");
const OAUTH: &str = "oauth.ring.com";
const API: &str = "api.ring.com";
const SIGNAL: &str = "prd-api-us.prd.rings.solutions";
const CLIENT: &str = "ring_official_android";
const MAX: usize = 2 * 1024 * 1024;

pub(super) type Channel = TlsStream<TcpStream>;

pub(super) async fn tls(host: &'static str) -> Result<Channel> {
    let address = lookup_host((host, 443))
        .await
        .map_err(|_| UNAVAILABLE)?
        .find(|addr| endpoint(*addr))
        .ok_or(UNAVAILABLE)?;
    let socket = TcpStream::connect(address).await.map_err(|_| UNAVAILABLE)?;
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| UNAVAILABLE)?
        .with_root_certificates(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth();
    let server = ServerName::try_from(host).map_err(|_| UNAVAILABLE)?;
    TlsConnector::from(Arc::new(config))
        .connect(server, socket)
        .await
        .map_err(|_| UNAVAILABLE)
}

fn status(code: StatusCode, login: bool) -> Result<()> {
    match code {
        StatusCode::OK | StatusCode::CREATED => Ok(()),
        StatusCode::PRECONDITION_FAILED if login => Err(Fault("ring_verify")),
        StatusCode::TOO_MANY_REQUESTS => Err(Fault("ring_wait")),
        StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED if login => Err(Fault("ring_login")),
        StatusCode::UNAUTHORIZED => Err(Fault("ring_expired")),
        StatusCode::FORBIDDEN => Err(BLOCKED),
        _ => Err(UNAVAILABLE),
    }
}

async fn send<T: DeserializeOwned>(
    host: &'static str,
    request: Request<Full<Bytes>>,
    login: bool,
) -> Result<T> {
    #[cfg(not(test))]
    let stream = tls(host).await?;
    #[cfg(test)]
    let stream = fixture::stream(host)?;
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(64 * 1024)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|_| UNAVAILABLE)?;
    let receive = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let failed_renewal =
            host == OAUTH && !login && response.status() == StatusCode::BAD_REQUEST;
        if !failed_renewal {
            status(response.status(), login)?;
        }
        let body = Limited::new(response.into_body(), MAX)
            .collect()
            .await
            .map_err(|_| UNAVAILABLE)?
            .to_bytes();
        if failed_renewal {
            #[derive(Deserialize)]
            struct Reason<'a> {
                error: &'a str,
            }
            return Err(
                if serde_json::from_slice::<Reason>(&body)
                    .is_ok_and(|reason| reason.error == "invalid_grant")
                {
                    Fault("ring_expired")
                } else {
                    UNAVAILABLE
                },
            );
        }
        serde_json::from_slice(&body).map_err(|_| UNAVAILABLE)
    };
    tokio::pin!(receive);
    tokio::select! {
        biased;
        result=&mut receive=>result,
        end=connection=>{
            end.map_err(|_|UNAVAILABLE)?;
            receive.await
        }
    }
}

fn headers(
    host: &'static str,
    path: &'static str,
    method: Method,
    hardware: &str,
) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, host)
        .header(header::USER_AGENT, USER_AGENT)
        .header(header::ACCEPT, "application/json")
        .header("hardware_id", hardware)
}

#[derive(Deserialize)]
pub(super) struct Grant {
    pub(super) access_token: String,
    #[serde(default)]
    pub(super) refresh_token: Option<String>,
    pub(super) expires_in: u64,
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

#[derive(Clone, Copy)]
pub(super) enum Authorization<'a> {
    Login {
        email: &'a str,
        password: &'a str,
        code: &'a str,
    },
    Renew(&'a str),
}

fn form(hardware: &str, authorization: Authorization<'_>) -> Result<Request<Full<Bytes>>> {
    let mut request = headers(OAUTH, "/oauth/token", Method::POST, hardware)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let mut body = url::form_urlencoded::Serializer::new(String::new());
    body.append_pair("client_id", CLIENT);
    match authorization {
        Authorization::Login {
            email,
            password,
            code,
        } => {
            body.append_pair("grant_type", "password")
                .append_pair("scope", "client")
                .append_pair("username", email)
                .append_pair("password", password);
            if !code.is_empty() {
                request = request
                    .header("2fa-support", "true")
                    .header("2fa-code", code);
            }
        }
        Authorization::Renew(value) => {
            body.append_pair("grant_type", "refresh_token")
                .append_pair("refresh_token", value);
        }
    }
    let data = Bytes::from_owner(Zeroizing::new(body.finish().into_bytes()));
    request.body(Full::new(data)).map_err(|_| Fault("input"))
}

pub(super) async fn authorize(hardware: &str, kind: Authorization<'_>) -> Result<Grant> {
    let login = matches!(kind, Authorization::Login { .. });
    let request = form(hardware, kind)?;
    let result = timeout(
        Duration::from_secs(12),
        send::<Grant>(OAUTH, request, login),
    )
    .await
    .map_err(|_| Fault("timeout"))??;
    if result.access_token.is_empty()
        || result.access_token.len() > 16_384
        || result.expires_in < 60
        || result
            .refresh_token
            .as_ref()
            .is_some_and(|v| v.is_empty() || v.len() > 16_384)
    {
        return Err(UNAVAILABLE);
    }
    Ok(result)
}

pub(super) struct Api<'a> {
    pub(super) hardware: &'a str,
    pub(super) access: &'a str,
}

impl Api<'_> {
    async fn call<T: DeserializeOwned>(
        &self,
        host: &'static str,
        path: &'static str,
        method: Method,
        body: Bytes,
    ) -> Result<T> {
        let mut auth = hyper::header::HeaderValue::from_str(&format!("Bearer {}", self.access))
            .map_err(|_| UNAVAILABLE)?;
        auth.set_sensitive(true);
        let request = headers(host, path, method, self.hardware)
            .header(header::AUTHORIZATION, auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(body))
            .map_err(|_| UNAVAILABLE)?;
        timeout(Duration::from_secs(12), send(host, request, false))
            .await
            .map_err(|_| Fault("timeout"))?
    }

    pub(super) async fn register(&self) -> Result<()> {
        let body = json!({"device":{"hardware_id":self.hardware,"metadata":{"api_version":"11","device_model":"Argus Home"},"os":"linux"}});
        self.call::<serde::de::IgnoredAny>(
            API,
            "/clients_api/session",
            Method::POST,
            body.to_string().into(),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn list(&self) -> Result<Devices> {
        let (legacy, directory) = tokio::join!(
            biased;
            self.call::<Devices>(API, "/clients_api/ring_devices", Method::GET, Bytes::new()),
            async {
                let check = crate::observe::start("ring_shared");
                let request = self.call::<Directory>(
                    API,
                    "/device_info/v3/devices",
                    Method::GET,
                    Bytes::new(),
                );
                let result = timeout(Duration::from_secs(4), request)
                    .await
                    .unwrap_or(Err(Fault("timeout")));
                check.result(result)
            }
        );
        let mut devices = legacy?;
        devices.additional = directory
            .ok()
            .map(|d| d.devices.iter().filter_map(Entry::camera).collect());
        Ok(devices)
    }

    pub(super) async fn ticket(&self) -> Result<Zeroizing<String>> {
        #[derive(Deserialize)]
        struct Reply {
            ticket: String,
        }
        let reply: Reply = self
            .call(
                SIGNAL,
                "/api/v1/clap/ticket/request/signalsocket",
                Method::POST,
                Bytes::new(),
            )
            .await?;
        if reply.ticket.is_empty() || reply.ticket.len() > 16384 {
            return Err(UNAVAILABLE);
        }
        Ok(Zeroizing::new(reply.ticket))
    }
}

#[derive(Deserialize)]
struct Directory {
    devices: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    id: serde_json::Value,
    #[serde(default)]
    kind: serde_json::Value,
    #[serde(default)]
    description: serde_json::Value,
}

impl Entry {
    fn camera(&self) -> Option<Device> {
        let kind = self.kind.as_str()?;
        let family = kind
            .rsplit_once("_v")
            .filter(|(_, v)| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .map_or(kind, |(family, _)| family);
        if !matches!(
            family,
            "doorbot"
                | "doorbell"
                | "lpd"
                | "jbox"
                | "doorbell_oyster"
                | "doorbell_portal"
                | "doorbell_scallop"
                | "doorbell_scallop_lite"
                | "doorbell_graham_cracker"
                | "doorbell_tahoe"
                | "doorbell_sunray"
                | "df_doorbell_clownfish"
                | "newport_portal"
                | "stickup_cam"
                | "stickup_cam_elite"
                | "stickup_cam_wired"
                | "stickup_cam_longfin"
                | "stickup_cam_lunar"
                | "stickup_cam_mini"
                | "stickup_cam_mini_ptz"
                | "spotlightw"
                | "hp_cam"
                | "floodlight"
                | "floodlight_pro"
                | "cocoa_camera"
                | "cocoa_doorbell"
                | "cocoa_doorbell_v4w"
                | "cocoa_floodlight"
                | "cocoa_spotlight"
                | "osprey_floodlight"
                | "chromis_stickup"
                | "hexa_camera_2"
                | "hexa_camera_6"
                | "onvif_camera"
        ) {
            return None;
        }
        let id = self
            .id
            .as_u64()
            .or_else(|| self.id.as_str()?.parse().ok())?;
        let description = self.description.as_str().map(str::to_owned);
        Some(Device { id, description })
    }
}

#[derive(Deserialize)]
pub(super) struct Devices {
    #[serde(default)]
    pub(super) doorbots: Vec<Device>,
    #[serde(default)]
    pub(super) authorized_doorbots: Vec<Device>,
    #[serde(default)]
    pub(super) stickup_cams: Vec<Device>,
    #[serde(skip)]
    pub(super) additional: Option<Vec<Device>>,
}

#[derive(Deserialize)]
pub(super) struct Device {
    pub(super) id: u64,
    pub(super) description: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verification_and_provider_refusals_are_distinct() {
        assert_eq!(
            status(StatusCode::PRECONDITION_FAILED, true),
            Err(Fault("ring_verify"))
        );
        assert_eq!(
            status(StatusCode::PRECONDITION_FAILED, false),
            Err(UNAVAILABLE)
        );
        assert_eq!(
            status(StatusCode::UNAUTHORIZED, true),
            Err(Fault("ring_login"))
        );
        assert_eq!(
            status(StatusCode::UNAUTHORIZED, false),
            Err(Fault("ring_expired"))
        );
        assert_eq!(status(StatusCode::FORBIDDEN, true), Err(BLOCKED));
        assert_eq!(
            status(StatusCode::TOO_MANY_REQUESTS, true),
            Err(Fault("ring_wait"))
        );
        assert_eq!(
            status(StatusCode::TEMPORARY_REDIRECT, true),
            Err(UNAVAILABLE)
        );
    }
}

#[cfg(test)]
mod fixture;
