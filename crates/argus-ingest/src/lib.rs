//! Camera events and completed transfers from an authorized session.
//! A notification can prompt a history refresh. Only the recorder verifies video.

mod history;
pub mod homebase3;
pub mod vivint;

pub use history::{Camera, Inbox, Merge, Pending};

use std::io;

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn json(bytes: &[u8]) -> io::Result<serde_json::Value> {
    // Vendor messages may contain names, thumbnails and private media URLs.
    serde_json::from_slice(bytes).map_err(|_| invalid("invalid camera JSON"))
}
