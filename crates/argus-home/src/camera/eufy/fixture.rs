use super::{
    super::account::{Command, Login, Phase, random_id},
    CHANGED, Connection, EXPIRED, Fault, Region, Result, UNAVAILABLE, cameras,
    cipher::{APP_KEY, Half, account_tag, open, seal, sign, signed},
    provider::FRONT,
};
use crate::access::Viewer;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
use tokio::io::{DuplexStream, duplex};

const EMAIL: &str = "/passport/validate_email";
const LOGIN: &str = "/passport/login";
const PICTURE: &str = "/passport/generate/captcha";
const MESSAGE: &str = "/app/sendmsg/verify_code";
const HOMES: &str = "/app/house/get_house_list";
const DEVICES: &str = "/app/house/get_devs_list";
const KEYS: &str = "/openapi/oauth/key/exchange";

struct Step {
    path: &'static str,
    status: u16,
    code: i64,
    message: &'static str,
    data: Value,
    forged: bool,
}

/// What Argus sent, as eufy would read it.
#[derive(Debug)]
struct Seen {
    host: String,
    path: String,
    device: String,
    token: String,
    account: String,
    body: Value,
}

/// A pretend eufy that holds its own half of every key.
#[derive(Default)]
struct Script {
    domain: Option<&'static str>,
    keys: HashMap<String, String>,
    steps: VecDeque<Step>,
    seen: Vec<Seen>,
}

#[derive(Clone, Default)]
pub(super) struct Cloud(Arc<Mutex<Script>>);

impl Cloud {
    fn script(&self) -> MutexGuard<'_, Script> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn open(&self, host: &'static str) -> DuplexStream {
        let (client, server) = duplex(8192);
        let cloud = self.clone();
        tokio::spawn(async move {
            let respond = service_fn(|req| cloud.reply(host, req));
            let _closed = http1::Builder::new()
                .serve_connection(TokioIo::new(server), respond)
                .await;
        });
        client
    }

    async fn reply(
        &self,
        host: &str,
        req: Request<Incoming>,
    ) -> std::result::Result<Response<Full<Bytes>>, Infallible> {
        let (head, body) = req.into_parts();
        let body = body
            .collect()
            .await
            .map_or_else(|_| Bytes::new(), http_body_util::Collected::to_bytes);
        let text = |name: &str| {
            let value = head.headers.get(name).and_then(|v| v.to_str().ok());
            value.unwrap_or_default().to_owned()
        };
        let body = String::from_utf8_lossy(&body).into_owned();
        let (status, answer) = self
            .answer(host, head.uri.path(), &text, &body)
            .unwrap_or((500, json!({"code":1,"msg":"the test server refused this"})));
        let mut response = Response::new(Full::new(Bytes::from(answer.to_string())));
        *response.status_mut() =
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Ok(response)
    }

    fn answer(
        &self,
        host: &str,
        path: &str,
        header: &dyn Fn(&str) -> String,
        body: &str,
    ) -> Result<(u16, Value)> {
        let mut script = self.script();
        let parse = |data: &[u8]| serde_json::from_slice::<Value>(data).map_err(|_| UNAVAILABLE);
        let ident = header("x-key-ident");
        let (now, once) = (header("x-request-ts"), header("x-request-once"));
        let signature = header("x-signature");
        let mut seen = Seen {
            host: host.to_owned(),
            path: path.to_owned(),
            device: header("openudid"),
            token: header("x-auth-token"),
            account: header("gtoken"),
            body: Value::Null,
        };
        if host == FRONT {
            seen.body = parse(body.as_bytes())?;
            script.seen.push(seen);
            let domain = script.domain.unwrap_or(FRONT);
            return Ok((200, json!({"code":0,"data":{"domain":domain}})));
        }
        if path == KEYS {
            let offer = parse(body.as_bytes())?;
            let offer = offer["client_public_key"].as_str().ok_or(UNAVAILABLE)?;
            if !signed(APP_KEY, &[&now, &once, offer], &signature) {
                return Err(UNAVAILABLE);
            }
            let half = Half::new()?;
            let peer = open(APP_KEY, offer)?;
            let peer = std::str::from_utf8(&peer).map_err(|_| UNAVAILABLE)?;
            script.keys.insert(ident, half.share(peer)?.to_string());
            script.seen.push(seen);
            let public = seal(APP_KEY, half.public.as_bytes())?;
            return Ok((200, json!({"code":0,"data":{"server_public_key":public}})));
        }
        let key = script.keys.get(&ident).cloned().ok_or(UNAVAILABLE)?;
        if !signed(&key, &[&now, &once, body], &signature) {
            return Err(UNAVAILABLE);
        }
        seen.body = parse(&open(&key, body)?)?;
        script.seen.push(seen);
        let step = script.steps.pop_front().ok_or(UNAVAILABLE)?;
        if step.path != path {
            return Err(UNAVAILABLE);
        }
        let data = seal(&key, step.data.to_string().as_bytes())?;
        let signature = if step.forged {
            sign(APP_KEY, &[&now, &once, &data])
        } else {
            sign(&key, &[&now, &once, &data])
        };
        Ok((
            step.status,
            json!({"code":step.code,"msg":step.message,"data":data,"signature":signature}),
        ))
    }
}

fn ok(path: &'static str, data: Value) -> Step {
    Step {
        path,
        status: 200,
        code: 0,
        message: "success!",
        data,
        forged: false,
    }
}

fn refuse(path: &'static str, status: u16, code: i64, message: &'static str) -> Step {
    Step {
        status,
        code,
        message,
        ..ok(path, Value::Null)
    }
}

fn email() -> Step {
    ok(EMAIL, json!({"enc_text":"raw"}))
}

fn grant(token: &str, pending: &str) -> Step {
    let info = json!({"info":pending});
    ok(
        LOGIN,
        json!({"user_id":"user-7","ap_cloud_user_id":"cloud-7","auth_token":token,"fa_info":info}),
    )
}

fn picture(id: &str) -> Step {
    ok(
        PICTURE,
        json!({"captcha_id":id,"item":"data:image/png;base64,aGVsbG8="}),
    )
}

fn drive() -> Value {
    json!({
        "device_sn":"T8170-PRIVATE-1","device_name":"Driveway","device_model":"T8170",
        "device_type":88,"category":"eufy_security","station_sn":"T8170-PRIVATE-1",
        "p2p_did":"PEER-PRIVATE","ip_addr":"192.168.77.30",
        "params":[{"param_type":1101,"param_value":"81"}]
    })
}

fn side() -> Value {
    json!({
        "device_sn":"T8160-PRIVATE-2","device_name":"Side yard","device_model":"T8160",
        "device_type":19,"category":"eufy_security","parent_sn":"T8030-PRIVATE-3","params":[]
    })
}

fn base() -> Value {
    json!({
        "device_sn":"T8030-PRIVATE-3","device_name":"Hallway base","device_model":"T8030",
        "device_type":18,"category":"eufy_security"
    })
}

fn inventory() -> [Step; 3] {
    [
        ok(HOMES, json!({"house_infos":[{"house_id":"home-1"}]})),
        ok(DEVICES, json!({"devices":[drive(), base()]})),
        ok(DEVICES, json!({"devices":[base(), side(), drive()]})),
    ]
}

struct Lab {
    link: Arc<Connection>,
    root: PathBuf,
}

#[derive(Clone, Copy, Default)]
struct Entry {
    code: &'static str,
    answer: &'static str,
    remember: bool,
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

    fn queue(&self, steps: impl IntoIterator<Item = Step>) {
        self.link.web.cloud.script().steps.extend(steps);
    }

    fn seen(&self) -> Vec<Seen> {
        let mut script = self.link.web.cloud.script();
        assert!(script.steps.is_empty(), "Argus skipped an expected step");
        std::mem::take(&mut script.seen)
    }

    fn phase(&self) -> Phase {
        self.link.gate.status.borrow().phase
    }

    fn revision(&self) -> String {
        self.link.gate.status.borrow().revision.clone()
    }

    async fn connect(&self, entry: Entry) -> Result<Value> {
        let login = Login {
            email: "camera@example.invalid".to_owned(),
            password: "synthetic secret".to_owned(),
            code: entry.code.to_owned(),
            answer: entry.answer.to_owned(),
            country: "US".to_owned(),
            remember: entry.remember,
        };
        let revision = self.revision();
        self.link
            .manage(Viewer::Owner, Command::Connect { revision, login })
            .await
    }

    async fn cameras(&self) -> Result<Value> {
        let revision = self.revision();
        self.link
            .manage(Viewer::Owner, Command::Cameras { revision })
            .await
    }

    /// Signed in with a remembered account and its cameras listed.
    async fn linked() -> Result<Self> {
        let lab = Self::open()?;
        lab.queue([email(), grant("token-1", "")]);
        lab.queue(inventory());
        let entry = Entry {
            remember: true,
            ..Entry::default()
        };
        lab.connect(entry).await?;
        lab.seen();
        Ok(lab)
    }

    fn saved(&self) -> Result<Option<(String, String)>> {
        let saved = self.link.vault.load()?;
        Ok(saved.map(|s| (s.token.clone(), s.key.clone())))
    }

    fn close(self) -> Result<()> {
        Ok(fs::remove_dir_all(self.root)?)
    }
}

#[tokio::test]
async fn a_picture_then_an_emailed_code_lists_the_real_cameras() -> Result<()> {
    let lab = Lab::open()?;
    lab.queue([
        email(),
        refuse(LOGIN, 200, 100_032, "captcha"),
        picture("one"),
    ]);
    let asked = lab.connect(Entry::default()).await?;
    assert_eq!(asked["picture"], "aGVsbG8=");
    assert_eq!(asked["again"], false);

    lab.queue([
        email(),
        refuse(LOGIN, 200, 100_033, "wrong"),
        picture("two"),
    ]);
    let wrong = Entry {
        answer: "ab1c",
        ..Entry::default()
    };
    assert_eq!(lab.connect(wrong).await?["again"], true);

    lab.queue([
        email(),
        grant("limited", "ca***@example.invalid"),
        ok(MESSAGE, json!({})),
    ]);
    let right = Entry {
        answer: "Xy9z",
        ..Entry::default()
    };
    assert_eq!(lab.connect(right).await?["verify"], true);
    assert_eq!(lab.phase(), Phase::Off);
    assert_eq!(lab.saved()?, None, "Half a sign-in was kept");

    lab.queue([email(), refuse(LOGIN, 200, 26050, "wrong code")]);
    let mistyped = Entry {
        code: "111111",
        remember: true,
        ..Entry::default()
    };
    assert_eq!(lab.connect(mistyped).await, Err(Fault("eufy_login")));
    lab.queue([email(), grant("token-1", "ca***@example.invalid")]);
    lab.queue(inventory());
    let code = Entry {
        code: "222222",
        ..mistyped
    };
    let result = lab.connect(code).await?;
    assert_eq!(
        result["cameras"],
        json!([
            {"name":"Driveway","model":"T8170","kind":"camera","battery":true,"hub":null},
            {"name":"Side yard","model":"T8160","kind":"camera","battery":false,"hub":"Hallway base"},
        ])
    );
    assert_eq!(result["partial"], false);
    assert_eq!(result["status"]["phase"], "ready");
    let public = result.to_string();
    for private in ["PRIVATE", "192.168", "token-1", "user-7", "synthetic"] {
        assert!(!public.contains(private), "{private} reached the browser");
    }

    let seen = lab.seen();
    let logins = seen.iter().filter(|s| s.path == LOGIN).collect::<Vec<_>>();
    assert_eq!(logins[1].body["captcha_id"], "one");
    assert_eq!(logins[2].body["captcha_id"], "two");
    assert_eq!(logins[2].body["answer"], "Xy9z");
    assert_eq!(logins[4].body["verify_code"], "222222");
    assert!(logins[2].token.is_empty() && logins[4].token == "limited");
    assert!(
        seen.iter()
            .all(|s| !s.body.to_string().contains("synthetic secret"))
    );
    let sent = seen.iter().find(|s| s.path == MESSAGE).ok_or(UNAVAILABLE)?;
    assert_eq!(sent.host, "app-push-us-pr.eufy.com");
    assert_eq!(
        (&sent.body["biz_type"], &sent.body["message_type"]),
        (&json!(1004), &json!(2))
    );
    // The key made after signing in belongs to this user.
    let keys = seen.iter().filter(|s| s.path == KEYS);
    assert_eq!(
        keys.map(|s| s.token.as_str()).collect::<Vec<_>>(),
        ["", "token-1"]
    );
    let listed = seen
        .iter()
        .filter(|s| s.path == DEVICES)
        .collect::<Vec<_>>();
    assert_eq!(listed[0].account, account_tag("user-7"));
    assert_eq!(listed[1].body, json!({"house_id":"home-1"}));
    assert!(
        seen.iter()
            .all(|s| s.device.len() == 16 && s.device == seen[0].device)
    );
    lab.close()
}

#[tokio::test]
async fn refusals_say_what_to_do_next() -> Result<()> {
    for (code, expected) in [
        (26108, "eufy_login"),
        (100_028, "eufy_wait"),
        (26502, "eufy_country"),
        (999, "eufy_unavailable"),
    ] {
        let lab = Lab::open()?;
        lab.queue([email(), refuse(LOGIN, 200, code, "no")]);
        assert_eq!(lab.connect(Entry::default()).await, Err(Fault(expected)));
        lab.seen();
        assert_eq!((lab.phase(), lab.saved()?), (Phase::Off, None));
        lab.close()?;
    }
    let lab = Lab::open()?;
    let early = Entry {
        code: "123456",
        ..Entry::default()
    };
    assert_eq!(lab.connect(early).await, Err(CHANGED));
    lab.link.web.cloud.script().domain = Some("mega-elsewhere.example.invalid");
    assert_eq!(
        lab.connect(Entry::default()).await,
        Err(Fault("eufy_country"))
    );
    for _ in 2..super::ATTEMPTS {
        assert_eq!(lab.connect(early).await, Err(CHANGED));
    }
    assert_eq!(lab.connect(early).await, Err(Fault("eufy_wait")));
    lab.close()
}

#[tokio::test]
async fn an_account_in_europe_stays_there_and_hashed_passwords_are_used_when_asked() -> Result<()> {
    let lab = Lab::open()?;
    lab.link.web.cloud.script().domain = Some("mega-eu-pr.eufy.com");
    lab.queue([ok(EMAIL, json!({"enc_text":"sha2"})), grant("token-1", "")]);
    lab.queue(inventory());
    lab.connect(Entry::default()).await?;
    assert_eq!(lab.saved()?, None, "Access was kept without permission");
    let seen = lab.seen();
    assert!(
        seen[1..]
            .iter()
            .all(|s| s.host.ends_with("-eu-pr.eufy.com"))
    );
    let state = lab.link.state.lock().await;
    let account = state.account.as_ref().ok_or(EXPIRED)?;
    assert_eq!(account.session.region, Region::Eu);
    let login = seen.iter().find(|s| s.path == LOGIN).ok_or(UNAVAILABLE)?;
    // 64 letters of SHA-256 and one block of padding, in base64.
    assert_eq!(login.body["password"].as_str().map(str::len), Some(108));
    drop(state);
    lab.close()
}

#[tokio::test]
async fn a_list_that_fails_after_signing_in_can_be_asked_again() -> Result<()> {
    let lab = Lab::open()?;
    lab.queue([
        email(),
        grant("token-1", ""),
        refuse(HOMES, 200, 5000, "busy"),
        refuse(DEVICES, 200, 5000, "busy"),
    ]);
    let first = lab.connect(Entry::default()).await?;
    assert_eq!(first["status"]["phase"], "ready");
    assert_eq!(
        (&first["cameras"], &first["partial"]),
        (&json!([]), &json!(true))
    );

    let [homes, all, _] = inventory();
    lab.queue([homes, all, refuse(DEVICES, 200, 5000, "busy")]);
    let part = lab.cameras().await?;
    assert_eq!(part["cameras"].as_array().map(Vec::len), Some(1));
    assert_eq!(part["partial"], true);
    lab.queue(inventory());
    assert_eq!(lab.cameras().await?["partial"], false);

    let [homes, all, last] = inventory();
    let forged = Step {
        forged: true,
        ..all
    };
    lab.queue([homes, forged, last]);
    assert_eq!(
        lab.cameras().await?["partial"],
        true,
        "Accepted a forged reply"
    );
    lab.close()
}

#[tokio::test]
async fn a_forgotten_key_is_replaced_once_and_saved() -> Result<()> {
    let lab = Lab::linked().await?;
    let before = lab.saved()?.ok_or(EXPIRED)?;
    lab.queue([refuse(HOMES, 463, 4404, "get identity error")]);
    lab.queue(inventory());
    lab.cameras().await?;
    let after = lab.saved()?.ok_or(EXPIRED)?;
    assert_eq!(before.0, after.0);
    assert_ne!(before.1, after.1);
    let keys = lab.seen().into_iter().filter(|s| s.path == KEYS);
    assert_eq!(keys.map(|s| s.token).collect::<Vec<_>>(), ["token-1"]);

    let reopened = Connection::new(&lab.root, false);
    assert_eq!(reopened.overview(Viewer::Owner)["phase"], "ready");
    let gone = || refuse(HOMES, 463, 4404, "get identity error");
    lab.queue([gone(), gone()]);
    assert_eq!(lab.cameras().await, Err(EXPIRED));
    assert_eq!(lab.phase(), Phase::Expired);
    lab.close()
}

#[tokio::test]
async fn only_a_finished_sign_in_asks_for_another() -> Result<()> {
    let lab = Lab::linked().await?;
    let busy = |path| refuse(path, 401, 5001, "too many requests");
    lab.queue([busy(HOMES), busy(DEVICES)]);
    assert_eq!(lab.cameras().await, Err(UNAVAILABLE));
    assert_eq!(lab.phase(), Phase::Ready);
    lab.queue([refuse(HOMES, 401, 26084, "kicked out")]);
    assert_eq!(lab.cameras().await, Err(EXPIRED));
    assert_eq!(lab.phase(), Phase::Expired);
    lab.seen();
    assert_eq!(lab.cameras().await, Err(EXPIRED));
    assert!(
        lab.seen().is_empty(),
        "An expired account kept calling eufy"
    );

    let revision = lab.revision();
    lab.link
        .manage(Viewer::Owner, Command::Disconnect { revision })
        .await?;
    assert_eq!((lab.phase(), lab.saved()?), (Phase::Off, None));
    lab.close()
}

#[tokio::test]
async fn only_the_owner_can_see_or_change_the_account() -> Result<()> {
    let lab = Lab::linked().await?;
    assert_eq!(lab.link.overview(Viewer::Member), Value::Null);
    for command in [
        Command::Cameras {
            revision: lab.revision(),
        },
        Command::Disconnect {
            revision: lab.revision(),
        },
    ] {
        let refused = lab.link.manage(Viewer::Member, command).await;
        assert_eq!(refused, Err(Fault("eufy_owner")));
    }
    let revision = "old".to_owned();
    let stale = Command::Disconnect { revision };
    assert_eq!(lab.link.manage(Viewer::Owner, stale).await, Err(CHANGED));
    assert!(lab.saved()?.is_some() && lab.seen().is_empty());
    let practice = Connection::new(&lab.root, true);
    assert_eq!(practice.overview(Viewer::Owner), Value::Null);
    lab.close()
}

#[test]
fn only_cameras_are_listed_with_how_each_one_connects() {
    let mut outdoors = side();
    outdoors["params"] = json!([{"param_type":6271,"param_value":"1"}]);
    let found = cameras(&[outdoors, base()]);
    assert_eq!(found[0].hub, None);
    let orphan = cameras(&[side()]);
    assert_eq!(orphan[0].hub.as_deref(), Some("HomeBase"));

    let device =
        |kind: u64, category: &str| json!({"device_sn":"S","device_type":kind,"category":category});
    for other in [
        device(18, "eufy_security"),
        device(10, "eufy_security"),
        device(54, "eufy_security"),
        device(1, "eufy_home"),
        device(1, ""),
        json!({"device_sn":"S","category":"eufy_security"}),
        json!({"device_type":1,"category":"eufy_security"}),
    ] {
        assert_eq!(cameras(std::slice::from_ref(&other)), [], "{other}");
    }
    let found = cameras(&[device(94, "eufy_security")]);
    assert_eq!(
        (found[0].name.as_str(), found[0].kind),
        ("eufy 1", "doorbell")
    );
    assert_eq!(found[0].model, None);
}
