//! Vivint camera updates, after the transport has scoped them to a panel.
use crate::{invalid, json};
use serde_json::Value;
use std::io;

/// A reason to query camera history. Never proof of a recording.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Notice {
    /// A motion or visitor notification.
    Motion,
    /// A doorbell press.
    Ding,
    /// A new thumbnail, which may precede the clip.
    Thumbnail,
    /// A video-ready hint. The actual recording can still be unavailable.
    Video,
}

fn active(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        _ => false,
    }
}

/// Classify a single device update, excluding unrelated updates and other cameras.
///
/// # Errors
/// Rejects malformed input or an update without a numeric device ID.
pub fn notice(camera: u64, bytes: &[u8]) -> io::Result<Option<Notice>> {
    let update = json(bytes)?;
    let fields = update
        .as_object()
        .ok_or_else(|| invalid("expected camera update"))?;
    if fields
        .get("_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("missing camera identity"))?
        != camera
    {
        return Ok(None);
    }
    let has = |key| fields.contains_key(key);
    Ok(if active(fields.get("ctd")) {
        Some(Notice::Thumbnail)
    } else if active(fields.get("dng")) {
        Some(Notice::Ding)
    } else if fields.len() == 2 && has("t") {
        Some(Notice::Video)
    } else if active(fields.get("vdt"))
        || (fields.len() == 3 && ((has("act") && has("s")) || (has("deter_on_duty") && has("t"))))
    {
        Some(Notice::Motion)
    } else {
        None
    })
}
