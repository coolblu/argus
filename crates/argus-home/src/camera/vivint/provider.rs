//! Requests to Vivint. Outside sign-in, everything here only reads.
use super::{BLOCKED, EXPIRED, Fault, Result, UNAVAILABLE};
use axum::body::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, StatusCode, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::time::timeout;
use url::{Position, Url, form_urlencoded::Serializer};
use zeroize::{Zeroize, Zeroizing};

const LOGIN: &str = "id.vivint.com";
const API: &str = "www.vivintsky.com";
const CLIENT: &str = "ios";
const RETURN: &str = "vivint://app/oauth_redirect";
const MAX: usize = 8 * 1024 * 1024;
const REFUSED: Fault = Fault("vivint_login");

#[derive(Default)]
pub(super) struct Web {
    #[cfg(test)]
    pub(super) wire: super::fixture::Wire,
}

/// A sign-in in progress. Vivint ties its verification code to these cookies.
pub(super) struct Visit {
    cookies: Vec<(String, String)>,
    verifier: Zeroizing<String>,
    factor: &'static str,
}

impl Drop for Visit {
    fn drop(&mut self) {
        for (_, value) in &mut self.cookies {
            value.zeroize();
        }
    }
}

pub(super) enum Outcome {
    Granted(Grant),
    Verify(Visit),
}

#[derive(Deserialize)]
pub(super) struct Grant {
    pub(super) access_token: String,
    #[serde(default)]
    pub(super) refresh_token: Option<String>,
    #[serde(default)]
    pub(super) expires_in: Option<u64>,
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

impl Grant {
    fn checked(self) -> Result<Self> {
        let usable = |v: &String| !v.is_empty() && v.len() <= 16_384;
        if usable(&self.access_token) && self.refresh_token.as_ref().is_none_or(usable) {
            Ok(self)
        } else {
            Err(UNAVAILABLE)
        }
    }
}

struct Reply {
    code: StatusCode,
    location: Option<String>,
    cookies: Vec<(String, String)>,
    body: Zeroizing<Vec<u8>>,
}

impl Reply {
    fn read<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|_| UNAVAILABLE)
    }
}

fn random() -> Result<Zeroizing<String>> {
    use std::fmt::Write;
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut bytes[..]).map_err(|_| UNAVAILABLE)?;
    let mut text = Zeroizing::new(String::with_capacity(64));
    for byte in bytes.iter() {
        write!(text, "{byte:02x}").map_err(|_| UNAVAILABLE)?;
    }
    Ok(text)
}

/// The unpadded URL-safe base64 that PKCE requires.
fn base64url(data: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let bits =
            chunk.iter().fold(0u32, |v, b| v << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for index in 0..=chunk.len() {
            text.push(char::from(SET[(bits >> (18 - 6 * index) & 63) as usize]));
        }
    }
    text
}

impl Visit {
    fn new() -> Result<Self> {
        Ok(Self {
            cookies: Vec::new(),
            verifier: random()?,
            factor: "code",
        })
    }

    fn entry(&self) -> Result<String> {
        let challenge = base64url(&Sha256::digest(self.verifier.as_bytes()));
        let query = Serializer::new(String::new())
            .append_pair("response_type", "code")
            .append_pair("client_id", CLIENT)
            .append_pair("scope", "openid email devices email_verified")
            .append_pair("redirect_uri", RETURN)
            .append_pair("state", &random()?)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .finish();
        Ok(format!("/oauth2/auth?{query}"))
    }

    fn keep(&mut self, cookies: Vec<(String, String)>) -> Result<()> {
        for (name, value) in cookies {
            self.cookies.retain(|(known, _)| *known != name);
            if !value.is_empty() {
                self.cookies.push((name, value));
            }
        }
        if self.cookies.len() > 32 {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }
}

impl Web {
    async fn exchange(&self, host: &'static str, request: Request<Full<Bytes>>) -> Result<Reply> {
        #[cfg(not(test))]
        let stream = crate::outbound::tls(host, 0).await.ok_or(UNAVAILABLE)?;
        #[cfg(test)]
        let stream = self.wire.open(host)?;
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
            let text = |v: &header::HeaderValue| v.to_str().ok().map(str::to_owned);
            let code = response.status();
            let location = response.headers().get(header::LOCATION).and_then(text);
            let cookies = response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| {
                    let (name, value) = v.to_str().ok()?.split(';').next()?.split_once('=')?;
                    Some((name.trim().to_owned(), value.trim().to_owned()))
                })
                .collect();
            let body = Limited::new(response.into_body(), MAX)
                .collect()
                .await
                .map_err(|_| UNAVAILABLE)?
                .to_bytes();
            Ok(Reply {
                code,
                location,
                cookies,
                body: Zeroizing::new(body.to_vec()),
            })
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

    async fn send(
        &self,
        host: &'static str,
        request: axum::http::request::Builder,
        body: Vec<u8>,
    ) -> Result<Reply> {
        let request = request
            .header(header::HOST, host)
            .header(header::USER_AGENT, crate::outbound::USER_AGENT)
            .header(header::ACCEPT, "application/json")
            .body(Full::new(Bytes::from_owner(Zeroizing::new(body))))
            .map_err(|_| Fault("input"))?;
        let reply = timeout(Duration::from_secs(12), self.exchange(host, request))
            .await
            .map_err(|_| Fault("timeout"))??;
        if reply.code == StatusCode::TOO_MANY_REQUESTS {
            return Err(Fault("vivint_wait"));
        }
        Ok(reply)
    }

    async fn step(
        &self,
        visit: &mut Visit,
        request: axum::http::request::Builder,
        body: Vec<u8>,
    ) -> Result<Reply> {
        let jar = visit
            .cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>();
        let request = if jar.is_empty() {
            request
        } else {
            request.header(header::COOKIE, private(&jar.join("; "))?)
        };
        let mut reply = self.send(LOGIN, request, body).await?;
        visit.keep(std::mem::take(&mut reply.cookies))?;
        Ok(reply)
    }

    async fn submit(&self, visit: &mut Visit, path: &str, form: &Value) -> Result<Reply> {
        let request = Request::post(format!("{path}?client_id={CLIENT}"))
            .header(header::CONTENT_TYPE, "application/json");
        self.step(visit, request, form.to_string().into_bytes())
            .await
    }

    /// Follow Vivint's own redirects until it returns to the app with a code.
    async fn finish(&self, visit: &mut Visit, start: String) -> Result<Grant> {
        let mut page = Url::parse(&format!("https://{LOGIN}"))
            .and_then(|base| base.join(&start))
            .map_err(|_| UNAVAILABLE)?;
        let home = page.origin();
        for _ in 0..4 {
            if page.scheme() == "vivint" {
                let code = page
                    .query_pairs()
                    .find(|(key, _)| key == "code")
                    .ok_or(UNAVAILABLE)?
                    .1
                    .into_owned();
                return self.redeem(visit, &Zeroizing::new(code)).await;
            }
            if page.scheme() != "https" || page.origin() != home || page.host_str() != Some(LOGIN) {
                return Err(UNAVAILABLE);
            }
            let request = Request::get(&page[Position::BeforePath..Position::AfterQuery]);
            let reply = self.step(visit, request, Vec::new()).await?;
            let next = reply
                .location
                .filter(|_| reply.code.is_redirection())
                .ok_or(UNAVAILABLE)?;
            page = page.join(&next).map_err(|_| UNAVAILABLE)?;
        }
        Err(UNAVAILABLE)
    }

    async fn redeem(&self, visit: &mut Visit, code: &str) -> Result<Grant> {
        let form = Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("client_id", CLIENT)
            .append_pair("redirect_uri", RETURN)
            .append_pair("code", code)
            .append_pair("code_verifier", &visit.verifier)
            .finish();
        let request = Request::post("/oauth2/token")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let reply = self.step(visit, request, form.into_bytes()).await?;
        if reply.code != StatusCode::OK {
            return Err(UNAVAILABLE);
        }
        reply.read::<Grant>()?.checked()
    }

    /// Vivint may answer with a grant, a page to continue from, or only cookies.
    async fn granted(&self, visit: &mut Visit, reply: Reply) -> Result<Grant> {
        match reply.code {
            StatusCode::OK => {}
            StatusCode::BAD_REQUEST
            | StatusCode::UNAUTHORIZED
            | StatusCode::UNPROCESSABLE_ENTITY => return Err(REFUSED),
            StatusCode::FORBIDDEN => {
                return Err(if reply.read::<Value>().is_ok() {
                    REFUSED
                } else {
                    BLOCKED
                });
            }
            _ => return Err(UNAVAILABLE),
        }
        if let Ok(grant) = reply.read::<Grant>() {
            return grant.checked();
        }
        let next = match reply.read::<Value>()?["url"].as_str() {
            Some(path) => path.to_owned(),
            None => visit.entry()?,
        };
        self.finish(visit, next).await
    }

    pub(super) async fn sign_in(&self, email: &str, password: &str) -> Result<Outcome> {
        let mut visit = Visit::new()?;
        let entry = Request::get(visit.entry()?);
        let opened = self.step(&mut visit, entry, Vec::new()).await?;
        if opened.code == StatusCode::FORBIDDEN {
            return Err(BLOCKED);
        }
        if !opened.code.is_redirection() {
            return Err(UNAVAILABLE);
        }
        let form = json!({"username":email,"password":password});
        let reply = self.submit(&mut visit, "/idp/api/submit", &form).await?;
        if let Ok(answer) = reply.read::<Value>() {
            // A texted or emailed code uses "validate" and an authenticator app "mfa".
            for (key, factor) in [("validate", "code"), ("mfa", "mfa")] {
                if answer.get(key).is_some() {
                    visit.factor = factor;
                    return Ok(Outcome::Verify(visit));
                }
            }
        }
        Ok(Outcome::Granted(self.granted(&mut visit, reply).await?))
    }

    pub(super) async fn verify(
        &self,
        visit: &mut Visit,
        email: &str,
        password: &str,
        code: &str,
    ) -> Result<Grant> {
        let path = if visit.factor == "code" {
            "/idp/api/validate"
        } else {
            "/idp/api/submit"
        };
        let form = json!({visit.factor:code,"username":email,"password":password});
        let reply = self.submit(visit, path, &form).await?;
        self.granted(visit, reply).await
    }

    pub(super) async fn renew(&self, refresh: &str) -> Result<Grant> {
        let form = Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", refresh)
            .finish();
        let request = Request::post(format!("/oauth2/token?client_id={CLIENT}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let reply = self.send(LOGIN, request, form.into_bytes()).await?;
        match reply.code {
            StatusCode::OK => reply.read::<Grant>()?.checked(),
            StatusCode::UNAUTHORIZED => Err(EXPIRED),
            StatusCode::BAD_REQUEST
                if reply.read::<Value>().is_ok_and(|v| {
                    matches!(
                        v["error"].as_str(),
                        Some("invalid_grant" | "token_inactive")
                    )
                }) =>
            {
                Err(EXPIRED)
            }
            _ => Err(UNAVAILABLE),
        }
    }

    pub(super) async fn get(&self, access: &str, path: &str) -> Result<Value> {
        let request = Request::get(format!("/api/{path}"))
            .header(header::AUTHORIZATION, private(&format!("Bearer {access}"))?);
        let reply = self.send(API, request, Vec::new()).await?;
        match reply.code {
            StatusCode::OK => reply.read(),
            StatusCode::UNAUTHORIZED => Err(EXPIRED),
            StatusCode::FORBIDDEN => Err(BLOCKED),
            _ => Err(UNAVAILABLE),
        }
    }
}

fn private(text: &str) -> Result<header::HeaderValue> {
    let mut value = header::HeaderValue::from_str(text).map_err(|_| UNAVAILABLE)?;
    value.set_sensitive(true);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_in_challenge_matches_the_published_pkce_example() {
        // RFC 7636, appendix B.
        let digest = Sha256::digest(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(
            base64url(&digest),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
    }
}
