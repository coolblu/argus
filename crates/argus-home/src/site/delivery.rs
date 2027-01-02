use super::{App, Fault, Id, IntoResponse, Response, Result, State, StatusCode};
use axum::{
    body::Body,
    http::{HeaderMap, Method, header},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

macro_rules! asset {
    ($name:ident, $file:literal, $mime:literal) => {
        pub(super) async fn $name() -> impl IntoResponse {
            let bytes: &'static [u8] = include_bytes!(concat!("../../../../web/", $file));
            ([(header::CONTENT_TYPE, $mime)], bytes)
        }
    };
}

pub(super) async fn page() -> impl IntoResponse {
    static PAGE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        include_str!("../../../../web/home/index.html").replace(
            "<template id=\"illustrations\"></template>",
            include_str!("../../../../web/home/art.svg"),
        )
    });
    axum::response::Html(PAGE.as_str())
}

asset!(style, "home/home.css", "text/css; charset=utf-8");
asset!(
    appearance,
    "home/appearance.js",
    "text/javascript; charset=utf-8"
);
asset!(script, "home/home.js", "text/javascript; charset=utf-8");
asset!(
    timeline,
    "home/timeline.js",
    "text/javascript; charset=utf-8"
);
asset!(alerts, "home/alerts.js", "text/javascript; charset=utf-8");
asset!(live, "home/live.js", "text/javascript; charset=utf-8");
asset!(talk, "home/talk.js", "text/javascript; charset=utf-8");
asset!(pcm, "home/pcm.js", "text/javascript; charset=utf-8");
asset!(health, "home/health.js", "text/javascript; charset=utf-8");
asset!(
    equipment,
    "home/devices.js",
    "text/javascript; charset=utf-8"
);
asset!(text, "home/text.js", "text/javascript; charset=utf-8");
asset!(flow, "home/flow.js", "text/javascript; charset=utf-8");
asset!(zip, "home/zip.js", "text/javascript; charset=utf-8");
asset!(icon, "icon.svg", "image/svg+xml");
asset!(touch, "touch.png", "image/png");
asset!(small_icon, "home/app-192.png", "image/png");
asset!(big_icon, "home/app-512.png", "image/png");
asset!(
    manifest,
    "home/manifest.webmanifest",
    "application/manifest+json"
);
asset!(worker, "home/sw.js", "text/javascript; charset=utf-8");

fn bounds(value: &str, len: u64) -> Option<(u64, u64)> {
    let (lo, hi) = value.strip_prefix("bytes=")?.split_once('-')?;
    if lo.is_empty() {
        let n = hi.parse::<u64>().ok()?;
        return (n != 0 && len != 0).then_some((len.saturating_sub(n), len));
    }
    let start = lo.parse::<u64>().ok()?;
    let until = if hi.is_empty() {
        len
    } else {
        hi.parse::<u64>().ok()?.saturating_add(1).min(len)
    };
    (start < until).then_some((start, until))
}

pub(super) async fn poster(State(s): State<App>, Id(id): Id<i64>) -> Result<Response> {
    let db = s.library.clone();
    let bytes = tokio::task::spawn_blocking(move || db.poster(id)).await??;
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
}

pub(super) async fn media(
    State(s): State<App>,
    Id(id): Id<i64>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response> {
    let (clip, file) = s.library.open_file(id, false)?;
    let mut input = tokio::fs::File::from_std(file);
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename=\"argus-{id}.mp4\""),
        );
    let size = clip.bytes;
    let (start, until) = if let Some(range) = headers.get(header::RANGE) {
        let Some((a, b)) = range.to_str().ok().and_then(|s| bounds(s, size)) else {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response());
        };
        response = response
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {a}-{}/{size}", b - 1));
        (a, b)
    } else {
        (0, size)
    };
    let length = until - start;
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        input.seek(std::io::SeekFrom::Start(start)).await?;
        Body::from_stream(ReaderStream::with_capacity(input.take(length), 65536))
    };
    response
        .header(header::CONTENT_LENGTH, length)
        .body(body)
        .map_err(|_| Fault("range"))
}

#[cfg(test)]
mod tests {
    use super::bounds;
    #[test]
    fn ranges_are_inclusive_but_stop_at_the_end_of_the_recording() {
        assert_eq!(bounds("bytes=0-1", 18), Some((0, 2)));
        assert_eq!(bounds("bytes=15-", 18), Some((15, 18)));
        assert_eq!(bounds("bytes=-4", 18), Some((14, 18)));
        assert_eq!(bounds("bytes=15-999", 18), Some((15, 18)));
        for invalid in [
            "bytes=18-",
            "bytes=5-3",
            "bytes=-0",
            "bytes=1-2,4-5",
            "bytes=-",
            "items=3-6",
        ] {
            assert_eq!(bounds(invalid, 18), None);
        }
    }
}
