use super::{API, OAUTH, SIGNAL, UNAVAILABLE};
use crate::{
    access::Viewer,
    camera::ring::{Command, Connection, Login, random_id},
    fault::{Fault, Result},
};
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::VecDeque, convert::Infallible, fs};
use tokio::io::{DuplexStream, duplex};

struct Exchange {
    host: &'static str,
    route: &'static str,
    status: u16,
    response: Value,
    choice: usize,
}

const STALLED: u16 = 0;

tokio::task_local! {
    static WIRE:RefCell<VecDeque<Exchange>>;
}

pub(super) fn stream(host: &str, choice: usize) -> Result<DuplexStream> {
    let exchange = WIRE
        .try_with(|q| q.borrow_mut().pop_front())
        .ok()
        .flatten()
        .ok_or(UNAVAILABLE)?;
    assert_eq!((exchange.host, exchange.choice), (host, choice));
    let (client, server) = duplex(8192);
    tokio::spawn(async move {
        let respond = service_fn(|req| reply(req, &exchange));
        let _closed = http1::Builder::new()
            .serve_connection(TokioIo::new(server), respond)
            .await;
    });
    Ok(client)
}

async fn reply(
    req: Request<Incoming>,
    step: &Exchange,
) -> std::result::Result<Response<Full<Bytes>>, Infallible> {
    assert_eq!(req.uri().path(), step.route);
    assert_eq!(req.headers()["host"], step.host);
    assert_eq!(req.headers()["hardware_id"].as_bytes().len(), 36);
    assert_eq!(
        req.method(),
        if matches!(
            step.route,
            "/clients_api/ring_devices" | "/device_info/v3/devices"
        ) {
            "GET"
        } else {
            "POST"
        }
    );
    assert_eq!(
        req.headers().contains_key("authorization"),
        step.host != OAUTH
    );
    let verify = req.headers().contains_key("2fa-code");
    let data = req
        .collect()
        .await
        .map_or_else(|_| Bytes::new(), http_body_util::Collected::to_bytes);
    if step.host == OAUTH {
        let fields =
            url::form_urlencoded::parse(&data).collect::<std::collections::BTreeMap<_, _>>();
        if fields
            .get("grant_type")
            .is_some_and(|s| s == "refresh_token")
        {
            assert!(fields.contains_key("refresh_token"));
            assert!(
                !fields.contains_key("password") && !fields.contains_key("username") && !verify
            );
        } else {
            assert!(
                fields
                    .get("username")
                    .is_some_and(|v| v == "camera@example.invalid")
                    && fields.contains_key("password")
            );
            assert_eq!(verify, step.status == 200);
        }
    } else if step.route.ends_with("/session") {
        let body = serde_json::from_slice::<Value>(&data).unwrap_or_default();
        assert_eq!(body["device"]["metadata"]["device_model"], "Argus Home");
    } else {
        assert_eq!(data.len(), 0);
    }
    if step.status == STALLED {
        std::future::pending::<()>().await;
    }
    let mut response = Response::new(Full::new(Bytes::from(step.response.to_string())));
    *response.status_mut() = hyper::StatusCode::from_u16(step.status)
        .unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
    Ok(response)
}

fn authorize(status: u16) -> Result<Exchange> {
    let response = if status == 200 {
        json!({"access_token":random_id()?,"refresh_token":random_id()?,"expires_in":3600})
    } else {
        json!({"error":"invalid_grant"})
    };
    Ok(Exchange {
        host: OAUTH,
        route: "/oauth/token",
        status,
        response,
        choice: 0,
    })
}

fn register() -> Exchange {
    Exchange {
        host: API,
        route: "/clients_api/session",
        status: 201,
        response: json!({}),
        choice: 0,
    }
}

fn devices() -> Exchange {
    Exchange {
        host: API,
        route: "/clients_api/ring_devices",
        status: 200,
        response: json!({"authorized_doorbots":[{"id":123_456,"description":"Porch"}]}),
        choice: 0,
    }
}

async fn connect(link: &Connection, remember: bool) -> Result<Value> {
    let password = random_id()?;
    let command = |revision: String, code: String| Command::Connect {
        revision,
        login: Login {
            email: "camera@example.invalid".to_owned(),
            password: password.clone(),
            code,
            answer: String::new(),
            country: String::new(),
            remember,
        },
    };
    let status = link.overview(Viewer::Owner);
    let first = link
        .manage(
            Viewer::Owner,
            command(
                status["revision"].as_str().ok_or(UNAVAILABLE)?.to_owned(),
                String::new(),
            ),
        )
        .await?;
    assert_eq!(first["verify"], true);
    assert_eq!(link.overview(Viewer::Owner)["phase"], "off");
    assert!(link.vault.load()?.is_none());
    let revision = first["revision"].as_str().ok_or(UNAVAILABLE)?.to_owned();
    let result = link
        .manage(Viewer::Owner, command(revision, "0".repeat(6)))
        .await?;
    let public = result.to_string();
    assert!(
        !public.contains(&password)
            && !public.contains("camera@example.invalid")
            && !public.contains("refresh_token")
    );
    assert_eq!(result["cameras"][0]["name"], "Porch");
    assert_eq!(result["status"]["remembered"], remember);
    Ok(result)
}

fn ticket(status: u16, value: &str, choice: usize) -> Exchange {
    Exchange {
        host: SIGNAL,
        route: "/api/v1/clap/ticket/request/signalsocket",
        status,
        response: json!({"ticket":value}),
        choice,
    }
}

#[tokio::test]
async fn a_stalled_ticket_is_overtaken_without_waiting_for_its_timeout() -> Result<()> {
    let wire = VecDeque::from([ticket(STALLED, "lost", 0), ticket(200, "fresh", 1)]);
    WIRE.scope(RefCell::new(wire), async {
        let hardware = random_id()?;
        let api = super::Api {
            hardware: &hardware,
            access: "synthetic",
        };
        let value = tokio::time::timeout(std::time::Duration::from_secs(4), api.ticket())
            .await
            .map_err(|_| Fault("test_stalled"))??;
        assert_eq!(value.as_str(), "fresh");
        assert!(WIRE.with(|q| q.borrow().is_empty()));
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_refused_ticket_is_reported_without_asking_again() -> Result<()> {
    let wire = VecDeque::from([ticket(401, "", 0), ticket(200, "unused", 1)]);
    WIRE.scope(RefCell::new(wire), async {
        let hardware = random_id()?;
        let api = super::Api {
            hardware: &hardware,
            access: "synthetic",
        };
        assert_eq!(api.ticket().await.err(), Some(Fault("ring_expired")));
        assert_eq!(WIRE.with(|q| q.borrow().len()), 1);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn temporary_login_exposes_one_preview_and_does_not_survive_a_restart() -> Result<()> {
    let wire = VecDeque::from([
        authorize(412)?,
        authorize(200)?,
        register(),
        devices(),
        shared(200, json!({"devices":[]})),
        Exchange {
            host: SIGNAL,
            route: "/api/v1/clap/ticket/request/signalsocket",
            status: 200,
            response: json!({"ticket":random_id()?}),
            choice: 0,
        },
    ]);
    WIRE.scope(RefCell::new(wire), async {
        let root = std::env::temp_dir().join(random_id()?);
        fs::create_dir(&root)?;
        let link = Connection::new(&root, false);
        let result = connect(&link, false).await?;
        let raw = result["cameras"][0]["source"].as_str().ok_or(UNAVAILABLE)?;
        assert!(link.ticket("ring:other").await.is_err());
        let (id, _, _) = link.ticket(raw).await?;
        assert_eq!(id, 123_456);
        assert!(WIRE.with(|q| q.borrow().is_empty()));
        drop(link);
        let next = Connection::new(&root, false);
        assert_eq!(next.overview(Viewer::Owner)["phase"], "off");
        fs::remove_dir(root)?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn saved_access_rotates_after_restart_and_expired_access_can_be_forgotten() -> Result<()> {
    let wire = VecDeque::from([
        authorize(412)?,
        authorize(200)?,
        register(),
        devices(),
        shared(200, json!({"devices":[]})),
        authorize(200)?,
        register(),
        devices(),
        shared(200, json!({"devices":[]})),
        authorize(400)?,
    ]);
    WIRE.scope(RefCell::new(wire), async {
        let root = std::env::temp_dir().join(random_id()?);
        fs::create_dir(&root)?;
        let link = Connection::new(&root, false);
        let first = connect(&link, true).await?;
        let old = link.vault.load()?.ok_or(UNAVAILABLE)?;
        drop(link);
        let restored = Connection::new(&root, false);
        let revision = restored.gate.status.borrow().revision.clone();
        let current = restored
            .manage(Viewer::Owner, Command::Cameras { revision })
            .await?;
        assert_eq!(current["cameras"], first["cameras"]);
        let saved = restored.vault.load()?.ok_or(UNAVAILABLE)?;
        assert!(saved.hardware == old.hardware && saved.refresh != old.refresh);
        drop(restored);
        let later = Connection::new(&root, false);
        let revision = later.gate.status.borrow().revision.clone();
        assert_eq!(
            later
                .manage(
                    Viewer::Owner,
                    Command::Cameras {
                        revision: revision.clone()
                    }
                )
                .await,
            Err(Fault("ring_expired"))
        );
        assert_eq!(later.overview(Viewer::Owner)["phase"], "expired");
        later
            .manage(Viewer::Owner, Command::Disconnect { revision })
            .await?;
        assert!(later.vault.load()?.is_none());
        assert!(WIRE.with(|q| q.borrow().is_empty()));
        fs::remove_dir(root)?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn denied_connection_leaves_no_authorization_or_automatic_retry() -> Result<()> {
    let wire = VecDeque::from([
        authorize(412)?,
        authorize(200)?,
        Exchange {
            host: API,
            route: "/clients_api/session",
            status: 403,
            response: json!({}),
            choice: 0,
        },
    ]);
    WIRE.scope(RefCell::new(wire), async {
        let root = std::env::temp_dir().join(random_id()?);
        fs::create_dir(&root)?;
        let link = Connection::new(&root, false);
        assert_eq!(connect(&link, true).await, Err(Fault("ring_blocked")));
        assert!(WIRE.with(|q| q.borrow().is_empty()));
        assert_eq!(link.overview(Viewer::Owner)["phase"], "off");
        assert!(link.vault.load()?.is_none());
        fs::remove_dir(root)?;
        Ok(())
    })
    .await
}

fn shared(status: u16, response: Value) -> Exchange {
    Exchange {
        host: API,
        route: "/device_info/v3/devices",
        status,
        response,
        choice: 0,
    }
}

fn empty_devices() -> Exchange {
    Exchange {
        response: json!({"doorbots":[],"authorized_doorbots":[],"stickup_cams":[]}),
        ..devices()
    }
}

#[tokio::test]
async fn a_shared_doorbell_can_be_selected_when_the_legacy_list_is_empty() -> Result<()> {
    let wire = VecDeque::from([
        authorize(412)?,
        authorize(200)?,
        register(),
        empty_devices(),
        shared(
            200,
            json!({"devices":[
                {"id":81,"kind":"chime","description":"Hall"},
                {"id":82,"kind":"base_station_v1","description":"Hub"},
                {"id":83,"kind":"lpd_v2","description":"Porch","owned":false},
                {"id":"not-a-camera","kind":"sensor"},
                {"id":84,"kind":"cocoa_camera","description":"Garden","owned":false},
                {"id":"85","kind":"cocoa_doorbell_v4w","description":"Side","owned":false},
                {"id":86,"kind":"lpd_v3","description":"Entry","owned":false},
                {"id":87,"kind":"lpd_v1","description":"Shed","owned":false}
            ]}),
        ),
        Exchange {
            host: SIGNAL,
            route: "/api/v1/clap/ticket/request/signalsocket",
            status: 200,
            response: json!({"ticket":random_id()?}),
            choice: 0,
        },
        empty_devices(),
        shared(200, json!({"devices":[]})),
    ]);
    WIRE.scope(RefCell::new(wire), async {
        let root = std::env::temp_dir().join(random_id()?);
        fs::create_dir(&root)?;
        let link = Connection::new(&root, false);
        let first = connect(&link, false).await?;
        assert_eq!(first["partial"], false);
        let cameras = first["cameras"].as_array().ok_or(UNAVAILABLE)?;
        let names: Vec<_> = cameras.iter().filter_map(|c| c["name"].as_str()).collect();
        assert_eq!(names, ["Porch", "Garden", "Side", "Entry", "Shed"]);
        assert!(
            cameras
                .iter()
                .all(|camera| { camera.as_object().is_some_and(|fields| fields.len() == 2) })
        );
        let raw = cameras[0]["source"].as_str().ok_or(UNAVAILABLE)?;
        let revision = first["status"]["revision"]
            .as_str()
            .ok_or(UNAVAILABLE)?
            .to_owned();
        let selected = format!("{revision}/{raw}");
        assert_eq!(link.selection(Viewer::Owner, &selected)?, raw);
        assert_eq!(
            link.selection(Viewer::Member, &selected),
            Err(Fault("ring_owner"))
        );
        let (id, _, _) = link.ticket(raw).await?;
        assert_eq!(id, 83);
        let next = link
            .manage(Viewer::Owner, Command::Cameras { revision })
            .await?;
        assert_eq!(next["cameras"], json!([]));
        assert_eq!(next["partial"], false);
        assert_eq!(
            link.selection(Viewer::Owner, &selected),
            Err(Fault("ring_missing"))
        );
        assert!(WIRE.with(|q| q.borrow().is_empty()));
        fs::remove_dir(root)?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn mixed_accounts_keep_working_through_shared_lookup_errors() -> Result<()> {
    let wire = VecDeque::from([
        authorize(412)?,
        authorize(200)?,
        register(),
        devices(),
        shared(503, json!({})),
        Exchange {
            response: json!({
                "authorized_doorbots":[{"id":123_456,"description":"Porch"}],
                "stickup_cams":[{"id":104,"description":"Side"}]
            }),
            ..devices()
        },
        shared(
            200,
            json!({"devices":[
                {"id":123_456,"kind":"lpd_v1","description":"Same porch"},
                {"id":104,"kind":"stickup_cam","description":"Duplicate"},
                {"id":"118","kind":"stickup_cam_mini_v2","description":"Back"},
                {"id":106,"kind":"unknown","description":"Unrelated"},
                {"id":0,"kind":"doorbell","description":"Bad id"},
                {"id":108,"kind":{"unexpected":true},"description":5},
                {"id":"bad","kind":"lpd_v1"},
                {"kind":"camera_unrecognized"}
            ]}),
        ),
        empty_devices(),
        shared(200, json!({"unrecognized":[]})),
        Exchange {
            status: 401,
            response: json!({}),
            ..devices()
        },
        shared(200, json!({"devices":[]})),
    ]);
    WIRE.scope(RefCell::new(wire), async {
        let root = std::env::temp_dir().join(random_id()?);
        fs::create_dir(&root)?;
        let link = Connection::new(&root, false);
        let first = connect(&link, false).await?;
        assert_eq!(first["partial"], true);
        let revision = first["status"]["revision"].as_str().ok_or(UNAVAILABLE)?;
        let query = || Command::Cameras {
            revision: revision.to_owned(),
        };
        let merged = link.manage(Viewer::Owner, query()).await?;
        assert_eq!(merged["partial"], false);
        assert_eq!(merged["cameras"].as_array().map(Vec::len), Some(3));
        assert_eq!(merged["cameras"][0], first["cameras"][0]);
        assert_eq!(merged["cameras"][1]["name"], "Side");
        assert_eq!(merged["cameras"][2]["name"], "Back");
        let missing = link.manage(Viewer::Owner, query()).await?;
        assert_eq!(missing["partial"], true);
        assert_eq!(missing["cameras"], json!([]));
        let raw = merged["cameras"][2]["source"].as_str().ok_or(UNAVAILABLE)?;
        assert_eq!(
            link.selection(Viewer::Owner, &format!("{revision}/{raw}")),
            Err(UNAVAILABLE)
        );
        assert_eq!(
            link.manage(Viewer::Owner, query()).await,
            Err(Fault("ring_expired"))
        );
        assert_eq!(link.overview(Viewer::Owner)["phase"], "expired");
        assert!(WIRE.with(|q| q.borrow().is_empty()));
        fs::remove_dir(root)?;
        Ok(())
    })
    .await
}
