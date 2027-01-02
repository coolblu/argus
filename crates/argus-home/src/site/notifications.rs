use super::{
    App, Bytes, ConnectInfo, Fault, Json, Peer, Result, State, Value, json, parse, spawn_blocking,
};
use crate::{
    library::{self, notifications::Device},
    push,
};
use axum::http::{HeaderMap, Method};
use serde::Deserialize;

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Browser {
    endpoint: String,
    keys: Keys,
}

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    auth: String,
    p256dh: String,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Key,
    Subscribe { subscription: Browser },
    Renew { subscription: Browser },
    Remove { subscription: Browser },
}

pub(super) async fn control(
    State(s): State<App>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>> {
    if s.access.laboratory() {
        return Err(Fault("alert_access"));
    }
    let command: Action = parse(&body)?;
    let ip = s
        .access
        .client(peer, &headers, &Method::POST)
        .ok_or(Fault("alert_access"))?;
    let db = s.library.clone();
    let subscription = match &command {
        Action::Key => {
            let key = spawn_blocking(move || db.alert_key()).await??;
            return Ok(Json(json!({"key":key})));
        }
        Action::Subscribe { subscription }
        | Action::Renew { subscription }
        | Action::Remove { subscription } => subscription,
    };
    let record = serde_json::to_string(subscription).map_err(|_| Fault("alert_device"))?;
    push::subscription(&record)?;
    let owner = s.access.subscriber(ip).await.ok_or(Fault("alert_access"))?;
    let mut device = Device {
        record,
        owner,
        peer: ip,
        renewed: library::now(),
    };
    let active = spawn_blocking(move || match command {
        Action::Subscribe { .. } => db.save_alert(&device).map(|()| true),
        Action::Renew { .. } => db.renew_alert(&device),
        Action::Remove { .. } => {
            device.renewed = 0;
            db.remove_alert(&device).map(|()| false)
        }
        Action::Key => Err(Fault("alert_device")),
    })
    .await??;
    Ok(Json(json!({"ok":true,"active":active})))
}
