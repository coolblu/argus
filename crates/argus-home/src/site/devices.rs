use super::{App, Bytes, Id, Json, Result, State, StatusCode, parse};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    revision: i64,
}

pub(super) async fn list(State(s): State<App>) -> Result<Json<Value>> {
    Ok(Json(json!({"devices":s.library.devices()?})))
}

pub(super) async fn add(State(s): State<App>, body: Bytes) -> Result<Json<Value>> {
    let id = s.library.register(&parse(&body)?)?;
    Ok(Json(json!({"id":id})))
}

pub(super) async fn edit(State(s): State<App>, Id(id): Id<i64>, body: Bytes) -> Result<StatusCode> {
    s.library.edit_device(id, &parse(&body)?)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove(
    State(s): State<App>,
    Id(id): Id<i64>,
    body: Bytes,
) -> Result<StatusCode> {
    s.library
        .remove_device(id, parse::<Version>(&body)?.revision)?;
    Ok(StatusCode::NO_CONTENT)
}
