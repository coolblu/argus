use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fault(pub(super) &'static str);

pub(super) type Result<T> = std::result::Result<T, Fault>;

impl From<std::io::Error> for Fault {
    fn from(_: std::io::Error) -> Self {
        Self("storage")
    }
}

impl From<rusqlite::Error> for Fault {
    fn from(_: rusqlite::Error) -> Self {
        Self("storage")
    }
}

impl From<std::num::TryFromIntError> for Fault {
    fn from(_: std::num::TryFromIntError) -> Self {
        Self("size")
    }
}

impl From<tokio::task::JoinError> for Fault {
    fn from(_: tokio::task::JoinError) -> Self {
        Self("interrupted")
    }
}

impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        let code = match self.0 {
            "missing" => StatusCode::NOT_FOUND,
            "drive_owner" | "ring_owner" | "vivint_owner" | "eufy_owner" => StatusCode::FORBIDDEN,
            "ring_changed" | "vivint_changed" | "eufy_changed" | "busy" | "connected"
            | "has_clips" | "duplicate" | "recording" | "changed" | "device_changed"
            | "drive_changed" | "drive_swapped" | "drive_review" | "drive_not_empty"
            | "drive_name" | "drive_limit" | "drive_existing" | "cooldown" => StatusCode::CONFLICT,
            "storage" | "capacity" | "cleanup" | "drive_paused" | "drive_offline"
            | "drive_read_only" | "drive_write" | "drive_space" | "drive_connect" => {
                StatusCode::INSUFFICIENT_STORAGE
            }
            "interrupted" | "reader" | "drive_helper" | "drive_format_unknown" => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            "size" => StatusCode::PAYLOAD_TOO_LARGE,
            "range" => StatusCode::RANGE_NOT_SATISFIABLE,
            _ => StatusCode::UNPROCESSABLE_ENTITY,
        };
        let mut response = (code, Json(json!({"error":self.0}))).into_response();
        response.extensions_mut().insert(self);
        response
    }
}
