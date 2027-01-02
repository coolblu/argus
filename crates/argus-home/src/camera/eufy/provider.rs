//! Requests to eufy. Outside sign-in, everything here only reads.
use super::{
    EXPIRED, Fault, Region, Result, Session, UNAVAILABLE,
    cipher::{self, APP_KEY, Half, PASSWORD_KEY},
};
use crate::camera::{account::random_id, https};
use axum::body::Bytes;
use http_body_util::Full;
use hyper::{Request, StatusCode, header};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::timeout;
use zeroize::Zeroizing;

/// The address that tells each account which region holds it.
pub(super) const FRONT: &str = "mega-us-pr.eufy.com";
const VERSION: &str = "6.0.41_26142";
const MAX: usize = 8 * 1024 * 1024;
const KEY_UNKNOWN: u16 = 463;
const REFUSED: Fault = Fault("eufy_login");
const WAIT: Fault = Fault("eufy_wait");

#[derive(Default)]
pub(super) struct Web {
    #[cfg(test)]
    pub(super) cloud: super::fixture::Cloud,
}

#[derive(Clone, Copy)]
enum Service {
    Keys,
    Passport,
    Message,
    House,
}

impl Region {
    fn host(self, service: Service) -> &'static str {
        match (self, service) {
            (Self::Us, Service::Keys) => "app-openapi-us-pr.eufy.com",
            (Self::Us, Service::Passport) => "app-passport-us-pr.eufy.com",
            (Self::Us, Service::Message) => "app-push-us-pr.eufy.com",
            (Self::Us, Service::House) => "app-house-us-pr.eufy.com",
            (Self::Eu, Service::Keys) => "app-openapi-eu-pr.eufy.com",
            (Self::Eu, Service::Passport) => "app-passport-eu-pr.eufy.com",
            (Self::Eu, Service::Message) => "app-push-eu-pr.eufy.com",
            (Self::Eu, Service::House) => "app-house-eu-pr.eufy.com",
        }
    }
}

/// What a sign-in attempt answers.
#[derive(Clone, Copy)]
pub(super) enum Proof<'a> {
    None,
    Picture { id: &'a str, answer: &'a str },
    Code(&'a str),
}

pub(super) enum Outcome {
    Granted,
    /// eufy emailed a code.
    Code,
    /// Letters to read from a PNG, in base64.
    Picture {
        id: String,
        image: String,
    },
}

#[derive(Deserialize)]
struct Envelope {
    code: i64,
    #[serde(default)]
    msg: Option<String>,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    signature: Option<String>,
}

struct Answer {
    status: StatusCode,
    code: i64,
    message: String,
    data: Value,
}

impl Answer {
    /// Busy servers also answer 401, so the wording has to agree.
    fn signed_out(&self) -> bool {
        let text = self.message.to_ascii_lowercase();
        self.code == 26084
            || (self.status == StatusCode::UNAUTHORIZED || self.code == 401)
                && ["token", "user_id is empty", "kicked", "unauthor"]
                    .iter()
                    .any(|t| text.contains(t))
    }

    fn key_unknown(&self) -> bool {
        self.status.as_u16() == KEY_UNKNOWN || self.code == 4404
    }

    fn fault(&self, step: &str) -> Fault {
        match self.code {
            22008 | 26006 | 26050 | 26051 | 26054 | 26055 | 26108 => REFUSED,
            10019 | 26053 | 100_028 | 100_035 | 100_056 | 250_999 => WAIT,
            26502 => Fault("eufy_country"),
            code => {
                let status = self.status.as_u16();
                eprintln!("eufy declined {step} ({status}, code {code}).");
                UNAVAILABLE
            }
        }
    }

    fn accepted(self, step: &str) -> Result<Value> {
        if self.code == 0 {
            Ok(self.data)
        } else {
            Err(self.fault(step))
        }
    }
}

fn private(text: &str) -> Result<header::HeaderValue> {
    let mut value = header::HeaderValue::from_str(text).map_err(|_| UNAVAILABLE)?;
    value.set_sensitive(true);
    Ok(value)
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|v| !v.is_empty() && v.len() <= 8192)
}

/// The time and one-use number every signature covers.
fn moment() -> Result<(String, String)> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_err(|_| UNAVAILABLE)?.as_secs().to_string();
    Ok((now, random_id()?.replace('-', "")))
}

impl Web {
    async fn send(
        &self,
        session: &Session,
        host: &'static str,
        path: &str,
        seal: Option<[(&str, &str); 4]>,
        body: Vec<u8>,
    ) -> Result<(StatusCode, Option<Envelope>)> {
        // eufy reads some of these by one spelling and some by the other.
        let mut request = Request::post(path)
            .header(header::HOST, host)
            .header(header::USER_AGENT, crate::outbound::USER_AGENT)
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/json")
            .header("app-name", "eufy_mega")
            .header("app-version", VERSION)
            .header("app_version", VERSION)
            .header("os-type", "android")
            .header("os_type", "android")
            .header("os-version", "36")
            .header("os_version", "36")
            .header("phone-model", "Argus")
            .header("phone_model", "Argus")
            .header("model-type", "PHONE")
            .header("country", &session.country)
            .header("ab_code", &session.country)
            .header("openudid", &session.device)
            .header("language", "en")
            .header("timezone", "UTC");
        if let Some(seal) = seal {
            request = request
                .header("x-encryption-info", "algo_ecdh")
                .header("x-replay-info", "replay");
            for (name, value) in seal {
                request = request.header(name, value);
            }
            if !session.token.is_empty() {
                request = request
                    .header("x-auth-token", private(&session.token)?)
                    .header(header::AUTHORIZATION, private(&session.token)?)
                    .header("gtoken", private(&cipher::account_tag(&session.user))?);
            }
        }
        let request = request
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| Fault("input"))?;
        let exchange = async {
            #[cfg(not(test))]
            let stream = crate::outbound::tls(host, 0).await?;
            #[cfg(test)]
            let stream = self.cloud.open(host);
            https::exchange(stream, request, MAX).await
        };
        let reply = timeout(Duration::from_secs(15), exchange)
            .await
            .map_err(|_| Fault("timeout"))?
            .ok_or(UNAVAILABLE)?;
        if reply.code == StatusCode::TOO_MANY_REQUESTS {
            return Err(WAIT);
        }
        Ok((reply.code, serde_json::from_slice(&reply.body).ok()))
    }

    /// Learn the account's region, then agree on a key with it.
    pub(super) async fn start(&self, device: &str, country: &str) -> Result<Session> {
        let mut session = Session::new(device, country);
        let ask = json!({"ab":country,"mode":1}).to_string().into_bytes();
        let (_, reply) = self
            .send(&session, FRONT, "/passport/estimate_domain", None, ask)
            .await?;
        let data = reply.filter(|r| r.code == 0).ok_or(UNAVAILABLE)?.data;
        session.region = match data["domain"].as_str() {
            Some("mega-us-pr.eufy.com") => Region::Us,
            Some("mega-eu-pr.eufy.com") => Region::Eu,
            _ => return Err(Fault("eufy_country")),
        };
        self.agree(&mut session).await?;
        Ok(session)
    }

    /// eufy ties a key to whoever is signed in when it is made.
    async fn agree(&self, session: &mut Session) -> Result<()> {
        let half = Half::new()?;
        let offer = cipher::seal(APP_KEY, half.public.as_bytes())?;
        let (now, once) = moment()?;
        let ident = random_id()?.replace('-', "");
        let signature = cipher::sign(APP_KEY, &[&now, &once, &offer]);
        let seal = [
            ("x-key-ident", ident.as_str()),
            ("x-request-ts", &now),
            ("x-request-once", &once),
            ("x-signature", &signature),
        ];
        let host = session.region.host(Service::Keys);
        let body = json!({"client_public_key":offer}).to_string().into_bytes();
        let path = "/openapi/oauth/key/exchange";
        let (status, reply) = self.send(session, host, path, Some(seal), body).await?;
        let reply = reply.ok_or(UNAVAILABLE)?;
        let answer = Answer {
            status,
            code: reply.code,
            message: reply.msg.unwrap_or_default(),
            data: reply.data,
        };
        if answer.signed_out() {
            return Err(EXPIRED);
        }
        let data = answer.accepted("a key")?;
        let peer = cipher::open(
            APP_KEY,
            text(&data["server_public_key"]).ok_or(UNAVAILABLE)?,
        )?;
        let peer = std::str::from_utf8(&peer).map_err(|_| UNAVAILABLE)?;
        session.key = half.share(peer)?.to_string();
        session.ident = ident;
        Ok(())
    }

    async fn call(
        &self,
        session: &Session,
        service: Service,
        path: &str,
        body: &Value,
    ) -> Result<Answer> {
        let plain = Zeroizing::new(body.to_string());
        let body = cipher::seal(&session.key, plain.as_bytes())?;
        let (now, once) = moment()?;
        let signature = cipher::sign(&session.key, &[&now, &once, &body]);
        let seal = [
            ("x-key-ident", session.ident.as_str()),
            ("x-request-ts", &now),
            ("x-request-once", &once),
            ("x-signature", &signature),
        ];
        let host = session.region.host(service);
        let (status, reply) = self
            .send(session, host, path, Some(seal), body.into_bytes())
            .await?;
        let Some(mut reply) = reply else {
            return Ok(Answer {
                status,
                code: i64::from(status.as_u16()),
                message: String::new(),
                data: Value::Null,
            });
        };
        if let Some(sealed) = reply.data.as_str().filter(|v| !v.is_empty()) {
            let genuine = reply
                .signature
                .as_deref()
                .is_none_or(|given| cipher::signed(&session.key, &[&now, &once, sealed], given));
            let opened = cipher::open(&session.key, sealed)
                .and_then(|data| serde_json::from_slice(&data).map_err(|_| UNAVAILABLE));
            reply.data = match opened {
                Ok(data) if genuine => data,
                _ if reply.code == 0 => return Err(UNAVAILABLE),
                _ => Value::Null,
            };
        }
        if reply.code == 0 && !status.is_success() {
            reply.code = i64::from(status.as_u16());
        }
        Ok(Answer {
            status,
            code: reply.code,
            message: reply.msg.unwrap_or_default(),
            data: reply.data,
        })
    }

    pub(super) async fn sign_in(
        &self,
        session: &mut Session,
        email: &str,
        password: &str,
        proof: Proof<'_>,
    ) -> Result<Outcome> {
        let passport = Service::Passport;
        let ask = json!({"email":email});
        let known = self
            .call(session, passport, "/passport/validate_email", &ask)
            .await?
            .accepted("an email check")?;
        let digest;
        let password = if known["enc_text"] == "sha2" {
            digest = Zeroizing::new(cipher::hex(&Sha256::digest(password.trim())));
            &digest
        } else {
            password
        };
        let (public, locked) = cipher::lock(password, PASSWORD_KEY)?;
        let mut form = json!({
            "email":email,"password":locked,"ab":session.country,
            "client_secret_info":{"public_key":public},"verify_code":"","login_id":"",
        });
        match proof {
            Proof::Code(code) => form["verify_code"] = code.into(),
            Proof::Picture { id, answer } => {
                form["captcha_id"] = id.into();
                form["answer"] = answer.into();
            }
            Proof::None => {
                form["captcha_id"] = "".into();
                form["answer"] = "".into();
            }
        }
        let answer = self
            .call(session, passport, "/passport/login", &form)
            .await?;
        if matches!(answer.code, 100_032 | 100_033) {
            return self.picture(session).await;
        }
        let grant = answer.accepted("a sign-in")?;
        let field = |names: &[&str]| names.iter().find_map(|name| text(&grant[name]));
        let token = field(&["auth_token", "token"]).ok_or(UNAVAILABLE)?;
        let user = field(&["user_id", "userId", "ap_cloud_user_id"]).ok_or(UNAVAILABLE)?;
        token.clone_into(&mut session.token);
        user.clone_into(&mut session.user);
        if !matches!(proof, Proof::Code(_)) && text(&grant["fa_info"]["info"]).is_some() {
            let now = moment()?.0;
            // 1004 is a sign-in code and 2 sends it by email.
            let ask = json!({"biz_type":1004,"message_type":2,"transaction":now});
            self.call(session, Service::Message, "/app/sendmsg/verify_code", &ask)
                .await?
                .accepted("a code request")?;
            return Ok(Outcome::Code);
        }
        self.agree(session).await?;
        Ok(Outcome::Granted)
    }

    async fn picture(&self, session: &Session) -> Result<Outcome> {
        let path = "/passport/generate/captcha";
        let data = self
            .call(session, Service::Passport, path, &json!({}))
            .await?
            .accepted("a picture")?;
        let image = data["item"]
            .as_str()
            .and_then(|v| v.strip_prefix("data:image/png;base64,"))
            .filter(|v| {
                v.len() <= 65536
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
            });
        Ok(Outcome::Picture {
            id: text(&data["captcha_id"]).ok_or(UNAVAILABLE)?.to_owned(),
            image: image.ok_or(UNAVAILABLE)?.to_owned(),
        })
    }

    /// Read account data, agreeing on a new key once if eufy forgot this one.
    async fn read(&self, session: &mut Session, path: &str, body: &Value) -> Result<Value> {
        let mut answer = self.call(session, Service::House, path, body).await?;
        if !answer.signed_out() && (answer.key_unknown() || answer.status == StatusCode::FORBIDDEN)
        {
            self.agree(session).await?;
            answer = self.call(session, Service::House, path, body).await?;
            if answer.key_unknown() {
                return Err(EXPIRED);
            }
        }
        if answer.signed_out() {
            return Err(EXPIRED);
        }
        answer.accepted("a device list")
    }

    /// Every record on the account, and whether part of it could not be read.
    /// eufy lists some devices only by home and others only without one.
    pub(super) async fn devices(&self, session: &mut Session) -> Result<(Vec<Value>, bool)> {
        let mut asks = vec![json!({})];
        let homes = self
            .read(session, "/app/house/get_house_list", &json!({}))
            .await;
        let mut partial = match homes {
            Err(EXPIRED) => return Err(EXPIRED),
            Err(_) => true,
            Ok(homes) => {
                let homes = homes["house_infos"].as_array().into_iter().flatten();
                let ids = homes.map(|h| &h["house_id"]).filter(|id| !id.is_null());
                asks.extend(ids.take(16).map(|id| json!({"house_id":id})));
                false
            }
        };
        let mut found = None::<Vec<Value>>;
        let mut problem = UNAVAILABLE;
        for ask in asks {
            match self.read(session, "/app/house/get_devs_list", &ask).await {
                Err(EXPIRED) => return Err(EXPIRED),
                Err(e) => (partial, problem) = (true, e),
                Ok(mut reply) => {
                    let records = found.get_or_insert_default();
                    if let Value::Array(more) = reply["devices"].take() {
                        records.extend(more);
                    }
                }
            }
        }
        found.map(|records| (records, partial)).ok_or(problem)
    }
}
