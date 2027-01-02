//! One HTTPS request on a connection of its own.
use axum::body::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{HeaderMap, Request, StatusCode, client::conn::http1};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use zeroize::Zeroizing;

pub(super) struct Reply {
    pub(super) code: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) body: Zeroizing<Vec<u8>>,
}

/// The reply, or nothing if the connection fails or the body passes `limit`.
pub(super) async fn exchange<S>(
    stream: S,
    request: Request<Full<Bytes>>,
    limit: usize,
) -> Option<Reply>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(64 * 1024)
        .handshake(TokioIo::new(stream))
        .await
        .ok()?;
    let receive = async {
        let (head, body) = sender.send_request(request).await.ok()?.into_parts();
        let body = Limited::new(body, limit).collect().await.ok()?.to_bytes();
        Some(Reply {
            code: head.status,
            headers: head.headers,
            body: Zeroizing::new(body.to_vec()),
        })
    };
    tokio::pin!(receive);
    tokio::select! {
        biased;
        result=&mut receive=>result,
        end=connection=>{
            end.ok()?;
            receive.await
        }
    }
}
