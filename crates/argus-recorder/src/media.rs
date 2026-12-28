use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::ops::Range;
use std::path::Path;
use std::process::{self, Command, Stdio};
use std::time::{Duration, SystemTime};

pub(super) fn ffmpeg() -> Command {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-v", "error", "-xerror"]);
    cmd
}

pub(super) fn filename(clip: &Range<Duration>) -> String {
    format!("{}-{}.mp4", clip.start.as_millis(), clip.end.as_millis())
}

pub(super) fn hour(clip: &Range<Duration>) -> String {
    format!("hour-{:06}", clip.start.as_secs() / 3600)
}

pub(super) fn record(dir: &Path, input: impl Read) -> io::Result<()> {
    publish(dir, |staging| {
        remux(input, staging)?;
        Ok(None)
    })
}

#[cfg(target_os = "linux")]
pub(super) fn check_clip() -> io::Result<()> {
    let bounds = crate::mux::read_clip(crate::mux::Export::Inspect)?.bounds()?;
    writeln!(
        io::stdout().lock(),
        "packet_duration_ms={}",
        bounds.end.as_millis()
    )
}

#[cfg(target_os = "linux")]
pub(super) fn import_clip(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    // Export time, event time and the first picture can all differ. Keep
    // each import on a private relative clock, never a live camera's clock.
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    publish(&dir.canonicalize()?, |staging| {
        crate::mux::read_clip(crate::mux::Export::File(&staging.join(crate::mux::CLIP))).map(Some)
    })
}

fn publish(
    dir: &Path,
    capture: impl FnOnce(&Path) -> io::Result<Option<FrameClock>>,
) -> io::Result<()> {
    // A crash can leave staging files. Only a fully decoded, closed MP4 gets
    // a public name. A hard link also refuses to replace existing evidence.
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let staging = dir.join(format!(".capture-{}-{nonce}", process::id()));
    fs::create_dir(&staging)?;
    let partial = staging.join(crate::mux::CLIP);
    let result = (|| {
        let declared = capture(&staging)?;
        let decoded = decode_frames(&partial)?;
        if declared.is_some_and(|clock| clock != decoded) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "playback differs from exported timing",
            ));
        }
        let clip = decoded.bounds()?;
        let name = filename(&clip);
        fs::hard_link(&partial, dir.join(&name))?;
        writeln!(io::stdout().lock(), "recorded {name}")
    })();
    let cleanup = fs::remove_dir_all(staging);
    result.and(cleanup)
}

fn remux(mut input: impl Read, staging: &Path) -> io::Result<()> {
    let mut mux = Command::new(std::env::current_exe()?)
        .current_dir(staging)
        .args(["mux-worker90k", "clip"])
        .stdin(Stdio::piped())
        .spawn()?;
    let copied = {
        let mut pipe = mux
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing mux pipe"))?;
        io::copy(&mut input, &mut pipe)
    };
    let status = mux.wait()?;
    // FFmpeg can silently discard a partial packet after the last complete picture.
    if !copied?.is_multiple_of(188) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "incomplete MPEG-TS packet",
        ));
    }
    if !status.success() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("remux failed: {status}"),
        ));
    }
    Ok(())
}

pub(super) fn decode(path: &Path) -> io::Result<Range<Duration>> {
    decode_frames(path)?.bounds()
}

fn decode_frames(path: &Path) -> io::Result<FrameClock> {
    // wrapped_avframe hands the decoded frame to framecrc by reference.
    // Only timing is consumed here. The independent playback benchmark
    // checks raw pixels. Never stream-copy or fill missing frames here.
    let mut decoder = ffmpeg()
        .args(["-protocol_whitelist", "file", "-filter_threads", "1"])
        .args([
            "-threads",
            "1",
            "-err_detect",
            "crccheck+explode",
            "-copyts",
            "-f",
            "mov",
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1:90000",
        ])
        .args([
            "-c:v",
            "wrapped_avframe",
            "-threads",
            "1",
            "-f",
            "framecrc",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    let frames = decoder
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing decoder pipe"))?;
    let mut reader = BufReader::new(frames);
    let clip = frame_bounds(&mut reader);
    let drained = io::copy(&mut reader, &mut io::sink());
    drop(reader);
    let status = decoder.wait()?;
    let bounds = clip?;
    drained?;
    if !status.success() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("decode failed: {status}"),
        ));
    }
    Ok(bounds)
}

fn frame_bounds(frames: impl BufRead) -> io::Result<FrameClock> {
    let mut clock = FrameClock::default();
    for line in frames.lines() {
        let line = line?;
        if line.starts_with('#') {
            continue;
        }
        // framecrc columns start with stream index, DTS, PTS and duration.
        let mut fields = line.split(',').skip(2);
        let mut tick = || {
            fields
                .next()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "invalid frame timing"))
        };
        clock.observe(tick()?, tick()?)?;
    }
    Ok(clock)
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct FrameClock {
    frame_ticks: Option<u64>,
    first: Option<u64>,
    end: u64,
}

pub(super) fn supported_step(duration: u64) -> bool {
    matches!(duration, 9000 | 6006 | 6000 | 3600 | 3003 | 3000)
}

impl FrameClock {
    pub(super) fn observe(&mut self, pts: u64, duration: u64) -> io::Result<()> {
        // Require an exact supported cadence. A lengthened sample may
        // conceal lost pictures, even if the next timestamp is contiguous.
        if !supported_step(duration)
            || *self.frame_ticks.get_or_insert(duration) != duration
            || (self.first.is_some() && pts != self.end)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected contiguous fixed-rate video",
            ));
        }
        self.first.get_or_insert(pts);
        self.end = pts
            .checked_add(duration)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "timestamp overflow"))?;
        Ok(())
    }

    pub(super) fn ticks(self) -> io::Result<Range<u64>> {
        let start = self
            .first
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "no decoded frames"))?;
        Ok(start..self.end)
    }

    fn bounds(self) -> io::Result<Range<Duration>> {
        const TICKS_PER_MS: u64 = 90;
        // Only the fragmented archive checks the declared sample timing
        // alongside the decoder. Keep standalone clips at integer fps.
        if self
            .frame_ticks
            .is_some_and(|d| !90_000_u64.is_multiple_of(d))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected contiguous fixed-rate video",
            ));
        }
        let Range { start, end } = self.ticks()?;
        if !start.is_multiple_of(TICKS_PER_MS) || !end.is_multiple_of(TICKS_PER_MS) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "non-millisecond clip boundary",
            ));
        }
        Ok(Duration::from_millis(start / TICKS_PER_MS)..Duration::from_millis(end / TICKS_PER_MS))
    }
}
