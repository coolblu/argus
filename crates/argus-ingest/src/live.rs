//! Use the RTP timestamp associated with the sender report, never a nearby picture.
use super::{Source, invalid};
use futures::StreamExt;
use retina::client::{Demuxed, PlayOptions, Session, SessionGroup, SessionOptions, SetupOptions};
use retina::codec::{CodecItem, FrameFormat, VideoFrame};
use std::io;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::unix::WriteHalf;
use tokio::time::timeout;

fn session_error(e: &retina::Error) -> io::Error {
    // Protocol errors can contain the request URL and complete headers.
    if matches!(e.status_code(), Some(401 | 403)) {
        io::Error::new(io::ErrorKind::PermissionDenied, "camera refused stream")
    } else {
        io::Error::other("RTSP session interrupted")
    }
}

pub(super) async fn pull(source: &Source, sink: UnixStream) -> io::Result<()> {
    let group = Arc::new(SessionGroup::default());
    let options = SessionOptions::default()
        .session_group(group.clone())
        .creds(source.credentials.clone());
    let mut socket = tokio::net::UnixStream::from_std(sink)?;
    let (mut reader, sink) = socket.split();
    let mut output = Output::new(sink, source.step);
    let capture = async {
        let mut byte = [0_u8];
        tokio::select! {
            biased;
            _ = reader.read(&mut byte) => Err(io::Error::other("recorder disconnected")),
            result = stream(source, options, &mut output) => result,
        }
    };
    let result = match source.limit {
        Some(limit) => match timeout(limit, capture).await {
            Ok(result) => result,
            Err(_) => output.deadline(),
        },
        None => capture.await,
    };
    drop(socket);
    if !matches!(
        timeout(Duration::from_secs(2), group.await_teardown()).await,
        Ok(Ok(()))
    ) {
        eprintln!("event=teardown_unconfirmed");
    }
    result
}

async fn setup(source: &Source, options: SessionOptions) -> io::Result<Demuxed> {
    let mut session = Session::describe(source.url.clone(), options)
        .await
        .map_err(|e| session_error(&e))?;
    let mut tracks = session
        .streams()
        .iter()
        .enumerate()
        .filter(|(_, t)| t.media() == "video");
    let (id, track) = tracks
        .next()
        .ok_or_else(|| invalid("missing video track"))?;
    if tracks.next().is_some()
        || track.encoding_name() != source.codec
        || track.clock_rate_hz() != 90000
    {
        return Err(invalid("ambiguous or mismatched video profile"));
    }
    session
        .setup(
            id,
            SetupOptions::default().frame_format(FrameFormat::SIMPLE),
        )
        .await
        .map_err(|e| session_error(&e))?;
    session
        .play(PlayOptions::default())
        .await
        .map_err(|e| session_error(&e))?
        .demuxed()
        .map_err(|e| session_error(&e))
}

async fn stream(
    source: &Source,
    options: SessionOptions,
    output: &mut Output<WriteHalf<'_>>,
) -> io::Result<()> {
    let mut media = timeout(Duration::from_secs(15), setup(source, options))
        .await
        .map_err(|_| io::ErrorKind::TimedOut)??;
    let mut pending = Vec::new();
    let mut queued = 0;
    let mut mapping: Option<i64> = None;
    let mut expected = None;
    let step = i64::from(source.step);
    let mut need_key = true;
    let mut deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let Some(item) = tokio::time::timeout_at(deadline, media.next())
            .await
            .map_err(|_| io::ErrorKind::TimedOut)?
        else {
            break;
        };
        match item.map_err(|e| session_error(&e))? {
            CodecItem::Rtcp(packet) => {
                let Some(rtp) = packet.rtp_timestamp() else {
                    continue;
                };
                let report = packet
                    .pkts()
                    .next()
                    .and_then(|p| p.as_sender_report().ok().flatten())
                    .ok_or_else(|| invalid("invalid sender report"))?;
                let absolute = SystemTime::from(report.ntp_timestamp());
                let now = SystemTime::now();
                let skew = absolute
                    .duration_since(now)
                    .unwrap_or_else(|e| e.duration());
                if skew > Duration::from_secs(60) {
                    return Err(invalid("sender clock outside live window"));
                }
                let nanos = absolute
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_nanos();
                let ticks = i64::try_from((nanos * 90000 + 500_000_000) / 1_000_000_000)
                    .map_err(io::Error::other)?;
                let offset = ticks - rtp.timestamp();
                if let Some(prior) = mapping {
                    if offset.abs_diff(prior) > u64::from(source.step) / 2 {
                        return Err(io::Error::other("sender clock changed"));
                    }
                    continue;
                }
                mapping = Some(offset);
                for frame in pending.drain(..) {
                    output.write(&frame, offset).await?;
                }
            }
            CodecItem::VideoFrame(frame) => {
                let stamp = frame.timestamp().timestamp();
                if frame.data().is_empty() || frame.data().len() > 4 << 20 {
                    return Err(invalid("invalid picture size"));
                }
                if let Some(next) = expected {
                    if stamp < next || (stamp - next) % step != 0 {
                        return Err(invalid("unsupported video cadence"));
                    }
                    if stamp != next || frame.loss() > 0 {
                        eprintln!("event=picture_gap missing_packets={}", frame.loss());
                        need_key = true;
                    }
                }
                expected = Some(stamp + step);
                if need_key && !frame.is_random_access_point() {
                    continue;
                }
                need_key = false;
                if let Some(offset) = mapping {
                    output.write(&frame, offset).await?;
                    deadline = tokio::time::Instant::now() + Duration::from_secs(12);
                } else {
                    queued += frame.data().len();
                    if queued > 16 << 20 {
                        return Err(invalid("no clock within startup buffer"));
                    }
                    pending.push(frame);
                }
            }
            _ => {}
        }
    }
    if matches!(output.progress, Progress::Waiting) {
        return Err(io::Error::other("no timed video"));
    }
    Ok(())
}

struct Output<W> {
    sink: W,
    step: u32,
    progress: Progress,
}

enum Progress {
    Waiting,
    Writing,
    Complete { origin: u64 },
}

impl<W: AsyncWrite + Unpin> Output<W> {
    fn new(sink: W, step: u32) -> Self {
        Self {
            sink,
            step,
            progress: Progress::Waiting,
        }
    }

    fn deadline(&self) -> io::Result<()> {
        let reason = match self.progress {
            Progress::Waiting => "no timed video before deadline",
            Progress::Writing => "session deadline interrupted picture delivery",
            Progress::Complete { .. } => return Ok(()),
        };
        Err(io::Error::new(io::ErrorKind::TimedOut, reason))
    }

    async fn write(&mut self, frame: &VideoFrame, offset: i64) -> io::Result<()> {
        let time =
            u64::try_from(frame.timestamp().timestamp() + offset).map_err(io::Error::other)?;
        timeout(Duration::from_secs(3), self.picture(time, frame.data())).await?
    }

    async fn picture(&mut self, time: u64, data: &[u8]) -> io::Result<()> {
        // The session deadline can cancel any await, including a short write.
        let prior = std::mem::replace(&mut self.progress, Progress::Writing);
        let base = if let Progress::Complete { origin } = prior {
            origin
        } else {
            let ms = time / 90;
            let mut header = [0_u8; 20];
            header[..8].copy_from_slice(b"ARGUS01\n");
            header[8..16].copy_from_slice(&ms.to_le_bytes());
            header[16..].copy_from_slice(&self.step.to_le_bytes());
            self.sink.write_all(&header).await?;
            ms * 90
        };
        let pts = time - base;
        let size = u32::try_from(data.len()).map_err(io::Error::other)?;
        let mut record = [0_u8; 12];
        record[..8].copy_from_slice(&pts.to_le_bytes());
        record[8..].copy_from_slice(&size.to_le_bytes());
        let mut remaining = &mut [io::IoSlice::new(&record), io::IoSlice::new(data)][..];
        while !remaining.is_empty() {
            let n = self.sink.write_vectored(remaining).await?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            io::IoSlice::advance_slices(&mut remaining, n);
        }
        self.progress = Progress::Complete { origin: base };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test(start_paused = true)]
    async fn short_writes_resume_inside_the_header_and_payload() -> io::Result<()> {
        let (sink, mut reader) = duplex(5);
        let mut output = Output::new(sink, 3003);
        let mut bytes = [0; 41];
        timeout(Duration::from_secs(1), async {
            tokio::try_join!(
                output.picture(94, b"123456789"),
                reader.read_exact(&mut bytes)
            )
        })
        .await??;
        output.deadline()?;
        assert_eq!(&bytes[20..28], &4_u64.to_le_bytes());
        assert_eq!(&bytes[28..32], &9_u32.to_le_bytes());
        assert_eq!(&bytes[32..], b"123456789");
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn session_deadline_during_a_blocked_picture_is_not_success() -> io::Result<()> {
        let (sink, mut reader) = duplex(36);
        let mut output = Output::new(sink, 9000);
        output.picture(90_005, b"abcd").await?;
        output.deadline()?;
        let mut first = [0; 36];
        assert_eq!(reader.read(&mut first).await?, first.len());
        assert_eq!(&first[..8], b"ARGUS01\n");
        assert_eq!(&first[8..16], &1000_u64.to_le_bytes());
        assert_eq!(&first[16..20], &9000_u32.to_le_bytes());
        assert_eq!(&first[20..28], &5_u64.to_le_bytes());
        assert_eq!(&first[28..32], &4_u32.to_le_bytes());
        assert_eq!(&first[32..], b"abcd");

        assert!(
            timeout(Duration::from_secs(1), output.picture(99_005, &[7; 25]))
                .await
                .is_err()
        );
        assert!(matches!(output.deadline(), Err(e) if e.kind() == io::ErrorKind::TimedOut));
        let mut partial = [0; 36];
        assert_eq!(reader.read(&mut partial).await?, partial.len());
        assert_eq!(&partial[..8], &9005_u64.to_le_bytes());
        assert_eq!(&partial[8..12], &25_u32.to_le_bytes());
        assert_eq!(&partial[12..], &[7; 24]);
        Ok(())
    }
}
