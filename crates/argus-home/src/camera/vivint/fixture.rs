use super::{
    super::account::{Command, Login, Phase, random_id},
    CHANGED, Connection, EXPIRED, Fault, MISSING, OWNER, REMOTE, Result, UNAVAILABLE,
};
use crate::access::Viewer;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Instant,
};
use tokio::io::{DuplexStream, duplex};

const LOGIN: &str = "id.vivint.com";
const API: &str = "www.vivintsky.com";

struct Exchange {
    host: &'static str,
    status: u16,
    response: Value,
    location: Option<String>,
    cookie: Option<&'static str>,
    hold: Option<Arc<tokio::sync::Semaphore>>,
}

/// What Argus sent, kept so tests can check it against Vivint's expectations.
#[derive(Debug)]
struct Seen {
    line: String,
    cookie: String,
    token: String,
    body: String,
}

#[derive(Default)]
struct Script {
    replies: VecDeque<Exchange>,
    seen: Vec<Seen>,
}

#[derive(Clone, Default)]
pub(super) struct Wire(Arc<Mutex<Script>>);

impl Wire {
    fn script(&self) -> MutexGuard<'_, Script> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn open(&self, host: &str) -> Result<DuplexStream> {
        let step = self.script().replies.pop_front().ok_or(UNAVAILABLE)?;
        assert_eq!(step.host, host);
        let (client, server) = duplex(8192);
        let wire = self.clone();
        tokio::spawn(async move {
            let respond = service_fn(|req| wire.reply(req, &step));
            let _closed = http1::Builder::new()
                .serve_connection(TokioIo::new(server), respond)
                .await;
        });
        Ok(client)
    }

    async fn reply(
        &self,
        req: Request<Incoming>,
        step: &Exchange,
    ) -> std::result::Result<Response<Full<Bytes>>, Infallible> {
        let text = |name: header::HeaderName| {
            let value = req.headers().get(name).and_then(|v| v.to_str().ok());
            value.unwrap_or_default().to_owned()
        };
        let mut seen = Seen {
            line: format!("{} {}", req.method(), req.uri()),
            cookie: text(header::COOKIE),
            token: text(header::AUTHORIZATION),
            body: String::new(),
        };
        let data = req
            .collect()
            .await
            .map_or_else(|_| Bytes::new(), http_body_util::Collected::to_bytes);
        seen.body = String::from_utf8_lossy(&data).into_owned();
        self.script().seen.push(seen);
        if let Some(hold) = &step.hold {
            let _released = hold.acquire().await;
        }
        let mut response = Response::new(Full::new(Bytes::from(step.response.to_string())));
        *response.status_mut() = hyper::StatusCode::from_u16(step.status)
            .unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
        for (name, value) in [
            (header::LOCATION, step.location.as_deref()),
            (header::SET_COOKIE, step.cookie),
        ] {
            if let Some(value) = value.and_then(|v| v.parse().ok()) {
                response.headers_mut().insert(name, value);
            }
        }
        Ok(response)
    }
}

fn reply(host: &'static str, status: u16, response: Value) -> Exchange {
    Exchange {
        host,
        status,
        response,
        location: None,
        cookie: None,
        hold: None,
    }
}

fn redirect(to: &str, cookie: &'static str) -> Exchange {
    Exchange {
        location: Some(to.to_owned()),
        cookie: Some(cookie),
        ..reply(LOGIN, 302, json!({}))
    }
}

fn grant(access: &str, refresh: &str) -> Exchange {
    let body = json!({"access_token":access,"refresh_token":refresh,"expires_in":3600});
    reply(LOGIN, 200, body)
}

fn profile() -> Exchange {
    reply(API, 200, json!({"u":{"system":[{"panid":77,"sn":"Home"}]}}))
}

fn system() -> Exchange {
    let drive = json!({
        "_id":5,"n":"Driveway","act":"vivint_odc350_camera_device","t":"camera_device",
        "cda":true,"caip":"192.168.77.20","cap":8554,"cdp":"hd","un":"cam","pswd":"p@ss/%41",
        "ciu":["rtsp://192.168.77.2:8554/drive"],"cetu":["rtsp://video.example.invalid/drive"]
    });
    let side = json!({
        "_id":6,"n":"Side yard","act":"vivint_odc350_camera_device","t":"camera_device",
        "cda":false,"caip":"192.168.77.21","cap":8554,"cdp":"hd","un":"cam","pswd":"x",
        "ciu":["rtsp://192.168.77.2:8554/side"]
    });
    let cloud = json!({
        "_id":7,"n":"Cloud only","act":"vivint_idc350_camera_device",
        "ciu":["rtsp://203.0.113.9:8554/idc"],"cetu":["rtsp://video.example.invalid/idc"]
    });
    let lock = json!({"_id":8,"n":"Front lock","act":"door_lock_device","t":"door_lock_device"});
    reply(
        API,
        200,
        json!({"system":{"par":[{"d":[drive,side]},{"d":[lock,cloud]}]}}),
    )
}

fn panel() -> Exchange {
    reply(API, 200, json!({"n":"viewer","pswd":"hub:pass"}))
}

struct Lab {
    link: Arc<Connection>,
    root: PathBuf,
}

impl Lab {
    fn open() -> Result<Self> {
        let root = std::env::temp_dir().join(random_id()?);
        fs::create_dir(&root)?;
        Ok(Self {
            link: Connection::new(&root, false),
            root,
        })
    }

    fn queue(&self, steps: impl IntoIterator<Item = Exchange>) {
        self.link.web.wire.script().replies.extend(steps);
    }

    fn seen(&self) -> Vec<Seen> {
        let mut script = self.link.web.wire.script();
        assert!(script.replies.is_empty(), "Argus skipped an expected step");
        std::mem::take(&mut script.seen)
    }

    fn revision(&self) -> String {
        self.link.gate.status.borrow().revision.clone()
    }

    async fn connect(&self, code: &str, remember: bool) -> Result<Value> {
        let login = Login {
            email: "camera@example.invalid".to_owned(),
            password: "synthetic secret".to_owned(),
            code: code.to_owned(),
            answer: String::new(),
            country: String::new(),
            remember,
        };
        let revision = self.revision();
        self.link
            .manage(Viewer::Owner, Command::Connect { revision, login })
            .await
    }

    /// Signed in with a remembered account and its cameras listed.
    async fn linked() -> Result<Self> {
        let lab = Self::open()?;
        lab.queue([
            redirect("/idp/login/", "voa=one; Path=/"),
            grant("access-1", "refresh-1"),
            profile(),
            system(),
        ]);
        lab.connect("", true).await?;
        lab.seen();
        Ok(lab)
    }

    async fn source(&self, name: &str) -> Result<String> {
        let state = self.link.state.lock().await;
        let account = state.account.as_ref().ok_or(EXPIRED)?;
        let camera = account.cameras.iter().find(|c| c.name == name);
        Ok(camera.ok_or(MISSING)?.source.clone())
    }

    async fn stale(&self) {
        if let Some(account) = &mut self.link.state.lock().await.account {
            account.listed = None;
        }
    }

    async fn expire(&self) {
        if let Some(account) = &mut self.link.state.lock().await.account {
            account.expires = Instant::now();
        }
    }

    fn saved(&self) -> Result<Option<String>> {
        Ok(self.link.vault.load()?.map(|s| s.refresh.clone()))
    }

    fn close(self) -> Result<()> {
        Ok(fs::remove_dir_all(self.root)?)
    }
}

fn fields(text: &str) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(text.as_bytes())
        .into_owned()
        .collect()
}

#[tokio::test]
async fn a_texted_code_finishes_the_same_sign_in_and_lists_only_cameras() -> Result<()> {
    let lab = Lab::open()?;
    lab.queue([
        redirect("/idp/login/?client_id=ios", "voa=one; Path=/; HttpOnly"),
        Exchange {
            cookie: Some("session=two; Secure"),
            ..reply(LOGIN, 200, json!({"validate":true}))
        },
    ]);
    let first = lab.connect("", true).await?;
    assert_eq!(first["verify"], true);
    assert_eq!(lab.link.gate.status.borrow().phase, Phase::Off);
    assert_eq!(lab.saved()?, None);

    lab.queue([
        reply(LOGIN, 200, json!({"url":"/oauth2/auth?continue=1"})),
        redirect(
            "vivint://app/oauth_redirect?code=one-time&state=s",
            "done=1",
        ),
        grant("access-1", "refresh-1"),
        profile(),
        system(),
    ]);
    let result = lab.connect("123456", true).await?;
    let names = result["cameras"].as_array().ok_or(MISSING)?;
    let names = names.iter().map(|c| &c["name"]).collect::<Vec<_>>();
    assert_eq!(names, ["Driveway", "Side yard", "Cloud only"]);
    assert_eq!(result["status"]["phase"], "ready");
    assert_eq!(lab.saved()?.as_deref(), Some("refresh-1"));
    let public = result.to_string();
    for private in [
        "synthetic secret",
        "p@ss",
        "192.168",
        "refresh-1",
        "access-1",
        "example.invalid",
    ] {
        assert!(!public.contains(private), "{private} reached the browser");
    }

    let seen = lab.seen();
    let lines = seen.iter().map(|s| s.line.as_str()).collect::<Vec<_>>();
    assert_eq!(lines[1], "POST /idp/api/submit?client_id=ios");
    assert_eq!(
        lines[2..],
        [
            "POST /idp/api/validate?client_id=ios",
            "GET /oauth2/auth?continue=1",
            "POST /oauth2/token",
            "GET /api/authuser",
            "GET /api/systems/77?includerules=false",
        ]
    );
    assert_eq!(seen[1].cookie, "voa=one");
    assert_eq!(seen[2].cookie, "voa=one; session=two");
    let answer = serde_json::from_str::<Value>(&seen[2].body).map_err(|_| UNAVAILABLE)?;
    assert_eq!(
        answer,
        json!({"code":"123456","username":"camera@example.invalid","password":"synthetic secret"})
    );
    let asked = fields(lines[0].split_once('?').ok_or(UNAVAILABLE)?.1);
    let redeemed = fields(&seen[4].body);
    assert_eq!(asked["code_challenge_method"], "S256");
    assert_eq!(asked["code_challenge"].len(), 43);
    assert_eq!(redeemed["code"], "one-time");
    assert!((43..=128).contains(&redeemed["code_verifier"].len()));
    assert!(seen[5].cookie.is_empty() && seen[6].cookie.is_empty());
    assert_eq!(seen[6].token, "Bearer access-1");
    lab.close()
}

#[tokio::test]
async fn an_authenticator_code_uses_its_own_step_and_a_wrong_one_can_be_retyped() -> Result<()> {
    let lab = Lab::open()?;
    lab.queue([
        redirect("/idp/login/", "voa=one"),
        reply(LOGIN, 200, json!({"mfa":true})),
        reply(LOGIN, 401, json!({"message":"invalid"})),
        reply(LOGIN, 200, json!({})),
        redirect("vivint://app/oauth_redirect?code=c", "done=1"),
        grant("access-1", "refresh-1"),
        profile(),
        system(),
    ]);
    assert_eq!(lab.connect("", false).await?["verify"], true);
    assert_eq!(
        lab.connect("111111", false).await,
        Err(Fault("vivint_login"))
    );
    let result = lab.connect("222222", false).await?;
    assert_eq!(result["status"]["remembered"], false);
    assert_eq!(lab.saved()?, None, "Access was kept without permission");
    let seen = lab.seen();
    assert_eq!(seen[3].line, "POST /idp/api/submit?client_id=ios");
    let answer = serde_json::from_str::<Value>(&seen[3].body).map_err(|_| UNAVAILABLE)?;
    assert_eq!(answer["mfa"], "222222");
    lab.close()
}

#[tokio::test]
async fn refused_details_are_distinct_from_a_blocked_sign_in() -> Result<()> {
    let blocked = Exchange {
        response: Value::Null,
        ..reply(LOGIN, 403, Value::Null)
    };
    let cases = [
        (
            vec![
                redirect("/idp/", "a=1"),
                reply(LOGIN, 401, json!({"msg":"no"})),
            ],
            "vivint_login",
        ),
        (
            vec![redirect("/idp/", "a=1"), reply(LOGIN, 422, json!({}))],
            "vivint_login",
        ),
        (
            vec![redirect("/idp/", "a=1"), reply(LOGIN, 429, json!({}))],
            "vivint_wait",
        ),
        (vec![blocked], "vivint_blocked"),
    ];
    for (steps, expected) in cases {
        let lab = Lab::open()?;
        lab.queue(steps);
        assert_eq!(lab.connect("", true).await, Err(Fault(expected)));
        lab.seen();
        assert_eq!(lab.saved()?, None);
        lab.close()?;
    }
    Ok(())
}

#[tokio::test]
async fn sign_in_never_follows_a_link_away_from_vivint() -> Result<()> {
    for link in [
        "https://elsewhere.invalid/a",
        "//elsewhere.invalid/a",
        "http://id.vivint.com/a",
    ] {
        let lab = Lab::open()?;
        lab.queue([
            redirect("/idp/", "a=1"),
            reply(LOGIN, 200, json!({"url":link})),
            redirect("vivint://app/oauth_redirect?code=c", "a=2"),
        ]);
        assert_eq!(lab.connect("", true).await, Err(UNAVAILABLE));
        assert_eq!(lab.link.web.wire.script().seen.len(), 2, "Followed {link}");
        lab.close()?;
    }
    Ok(())
}

#[tokio::test]
async fn local_video_is_tried_at_the_camera_then_through_the_hub() -> Result<()> {
    let lab = Lab::linked().await?;
    lab.queue([panel(), panel()]);
    let drive = lab.source("Driveway").await?;
    let routes = lab.link.routes(&drive).await?;
    let found = routes
        .addresses
        .iter()
        .map(|a| super::endpoint(a, false))
        .collect::<Result<Vec<_>>>()?;
    let found = found
        .iter()
        .map(|(url, login)| {
            let login = login
                .as_ref()
                .map(|c| (c.username.as_str(), c.password.as_str()));
            (url.as_str(), login)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            ("rtsp://192.168.77.20:8554/hd", Some(("cam", "p@ss/%41"))),
            (
                "rtsp://192.168.77.2:8554/drive",
                Some(("viewer", "hub:pass"))
            ),
        ]
    );
    // No reported direct access, so the camera itself is never contacted.
    let side = lab.link.routes(&lab.source("Side yard").await?).await?;
    assert_eq!(side.addresses.len(), 1);
    assert!(side.addresses[0].ends_with("@192.168.77.2:8554/side"));
    assert!(
        lab.seen()
            .iter()
            .all(|s| s.line == "GET /api/panel-login/77")
    );

    lab.queue([panel()]);
    let cloud = lab.source("Cloud only").await?;
    assert_eq!(lab.link.routes(&cloud).await.err(), Some(REMOTE));
    lab.close()
}

#[tokio::test]
async fn a_renewed_key_is_saved_even_if_the_request_is_abandoned() -> Result<()> {
    let lab = Lab::linked().await?;
    let drive = lab.source("Driveway").await?;
    lab.expire().await;
    lab.stale().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    lab.queue([
        Exchange {
            hold: Some(gate.clone()),
            ..grant("access-2", "refresh-2")
        },
        profile(),
        system(),
        panel(),
    ]);
    {
        let mut abandoned = std::pin::pin!(lab.link.routes(&drive));
        assert!(futures::poll!(&mut abandoned).is_pending());
        while lab.link.web.wire.script().seen.is_empty() {
            tokio::task::yield_now().await;
        }
    }
    gate.add_permits(1);
    lab.link.routes(&drive).await.map(drop)?;
    assert_eq!(lab.saved()?.as_deref(), Some("refresh-2"));
    let script = lab.link.web.wire.script();
    let renewals = script.seen.iter().filter(|s| s.line.contains("token"));
    let used = renewals.map(|s| fields(&s.body)["refresh_token"].clone());
    assert_eq!(used.collect::<Vec<_>>(), ["refresh-1"]);
    drop(script);
    lab.close()
}

#[tokio::test]
async fn a_rejected_token_is_renewed_once_and_a_dead_key_asks_for_sign_in() -> Result<()> {
    let lab = Lab::linked().await?;
    let cameras = || Command::Cameras {
        revision: lab.revision(),
    };
    lab.queue([
        reply(API, 401, json!({})),
        grant("access-2", "refresh-2"),
        profile(),
        system(),
    ]);
    lab.link.manage(Viewer::Owner, cameras()).await?;
    assert_eq!(lab.seen()[2].token, "Bearer access-2");

    lab.expire().await;
    lab.queue([reply(LOGIN, 500, json!({}))]);
    let outage = lab.link.manage(Viewer::Owner, cameras()).await;
    assert_eq!(outage, Err(UNAVAILABLE));
    assert_eq!(lab.link.gate.status.borrow().phase, Phase::Ready);

    lab.queue([reply(LOGIN, 400, json!({"error":"invalid_grant"}))]);
    let refused = lab.link.manage(Viewer::Owner, cameras()).await;
    assert_eq!(refused, Err(EXPIRED));
    assert_eq!(lab.link.gate.status.borrow().phase, Phase::Expired);
    lab.close()
}

#[tokio::test]
async fn known_local_video_survives_an_outage_and_an_expired_sign_in() -> Result<()> {
    let lab = Lab::linked().await?;
    let side = lab.source("Side yard").await?;
    lab.queue([panel()]);
    let before = lab.link.routes(&side).await?.addresses;

    lab.stale().await;
    lab.queue([reply(API, 503, json!({})), reply(API, 503, json!({}))]);
    assert_eq!(lab.link.routes(&side).await?.addresses, before);

    lab.expire().await;
    lab.queue([reply(LOGIN, 401, json!({}))]);
    let mut routes = lab.link.routes(&side).await?;
    assert_eq!(routes.addresses, before);
    assert_eq!(lab.link.gate.status.borrow().phase, Phase::Expired);
    lab.seen();
    lab.link.routes(&side).await.map(drop)?;
    assert!(
        lab.seen().is_empty(),
        "An expired account kept calling Vivint"
    );

    {
        let mut removed = std::pin::pin!(routes.link.removed());
        assert!(
            futures::poll!(&mut removed).is_pending(),
            "An expired sign-in stopped local video"
        );
    }
    let revision = lab.revision();
    lab.link
        .manage(Viewer::Owner, Command::Disconnect { revision })
        .await?;
    routes.link.removed().await;
    assert_eq!(lab.link.routes(&side).await.err(), Some(EXPIRED));
    assert_eq!(lab.saved()?, None);
    lab.close()
}

#[tokio::test]
async fn only_the_owner_can_see_or_change_the_account() -> Result<()> {
    let lab = Lab::linked().await?;
    let revision = lab.revision();
    let drive = lab.source("Driveway").await?;
    let choice = format!("{revision}/{drive}");
    assert_eq!(lab.link.overview(Viewer::Member), Value::Null);
    assert_eq!(lab.link.selection(Viewer::Member, &choice), Err(OWNER));
    assert_eq!(
        lab.link.selection(Viewer::Owner, &choice),
        Ok(drive.as_str())
    );
    let old = format!("old/{drive}");
    assert_eq!(lab.link.selection(Viewer::Owner, &old), Err(CHANGED));
    let other = format!("{revision}/vivint:other");
    assert_eq!(lab.link.selection(Viewer::Owner, &other), Err(MISSING));
    let command = Command::Disconnect { revision };
    assert_eq!(lab.link.manage(Viewer::Member, command).await, Err(OWNER));
    assert_eq!(lab.saved()?.as_deref(), Some("refresh-1"));
    assert!(lab.seen().is_empty());

    let reopened = Connection::new(&lab.root, false);
    assert_eq!(reopened.overview(Viewer::Owner)["phase"], "ready");
    assert_eq!(
        Connection::new(&lab.root, true).overview(Viewer::Owner),
        Value::Null
    );
    lab.close()
}
