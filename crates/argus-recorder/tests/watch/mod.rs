//! Real source and recorder processes. Socket readiness and child output
//! synchronize the test, including the interruption before EOF.
use super::{RECORDER, raw_frames, scratch, success};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        // A failed assertion must not leave a supervisor reconnecting forever.
        if let Ok(None) = self.0.try_wait()
            && let Err(e) = self.0.kill().and_then(|()| self.0.wait())
        {
            eprintln!("worker cleanup failed: {e}");
        }
    }
}

fn start(dir: &Path, options: &[&str]) -> io::Result<(Worker, UnixListener)> {
    let socket = dir.join("s");
    let listener = UnixListener::bind(&socket)?;
    let worker = Command::new(RECORDER)
        .arg("watch")
        .arg(dir)
        .arg(&socket)
        .args(options)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    Ok((Worker(worker), listener))
}

fn readable(fd: &impl AsFd) -> io::Result<()> {
    let timeout = Timespec {
        tv_sec: 20,
        tv_nsec: 0,
    };
    if poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&timeout))? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "worker did not progress",
        ));
    }
    Ok(())
}

fn connect(socket: &UnixListener) -> io::Result<UnixStream> {
    readable(socket)?;
    let (stream, _) = socket.accept()?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    Ok(stream)
}

fn video(start: &str) -> io::Result<Vec<u8>> {
    video_for(start, 8)
}

fn video_for(start: &str, seconds: u32) -> io::Result<Vec<u8>> {
    Ok(success(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=size=160x90:rate=10:duration={seconds}"),
                "-threads",
                "1",
                "-c:v",
                "libx264",
                "-g",
                "20",
                "-bf",
                "0",
                "-output_ts_offset",
                start,
                "-mpegts_copyts",
                "1",
                "-f",
                "mpegts",
                "pipe:1",
            ])
            .output()?,
    ))
}

fn coverage(dir: &Path, start: &str, end: &str) -> io::Result<String> {
    let output = Command::new(RECORDER)
        .arg("coverage")
        .arg(dir)
        .args([start, end])
        .env("PATH", "")
        .output()?;
    String::from_utf8(success(output)).map_err(io::Error::other)
}

#[test]
fn closed_segments_are_searchable_while_live_and_reconnect_keeps_the_gap() -> io::Result<()> {
    let first = video("0")?;
    let second = video("10")?;
    let dir = scratch("continuous")?;
    let (mut worker, socket) = start(&dir, &["--queue", "1"])?;
    let mut stream = connect(&socket)?;
    stream.write_all(&first)?;
    let stdout = worker
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no stdout"))?;
    readable(&stdout)?;
    let mut lines = BufReader::new(stdout);
    let mut verified = String::new();
    lines.read_line(&mut verified)?;
    assert_eq!(verified, "verified hour-000000/0-2000.mp4\n");
    assert_eq!(
        coverage(&dir, "500", "1500")?,
        "clip hour-000000/0-2000.mp4\n"
    );
    assert!(
        !Command::new(RECORDER)
            .arg("recover")
            .arg(&dir)
            .output()?
            .status
            .success()
    );
    drop(stream);
    connect(&socket)?.write_all(&second)?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert_eq!(
        coverage(&dir, "7500", "10500")?,
        "clip hour-000000/6000-8000.mp4\nclip hour-000000/10000-12000.mp4\nunknown 8000..10000 ms\n"
    );
    let frames = raw_frames(&["-i", "hour-000000/10000-12000.mp4"], &dir)?;
    assert_eq!(frames.len(), 160 * 90 * 3 / 2 * 20);
    fs::write(dir.join("hour-000000/10000-12000.mp4"), b"truncated")?;
    fs::remove_file(dir.join("hour-000000/6000-8000.mp4"))?;
    assert_eq!(coverage(&dir, "7500", "10500")?, "unknown 7500..10500 ms\n");
    fs::remove_dir_all(dir)
}

#[test]
fn idle_and_broken_connections_are_retried_without_coverage() -> io::Result<()> {
    let valid = video("4")?;
    let dir = scratch("retry-watch")?;
    let (mut worker, socket) = start(&dir, &["--idle-ms", "500"])?;
    let _stalled = connect(&socket)?;
    connect(&socket)?.write_all(&valid[..200])?;
    connect(&socket)?.write_all(&valid)?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert_eq!(
        coverage(&dir, "0", "5000")?,
        "clip hour-000000/4000-6000.mp4\nunknown 0..4000 ms\n"
    );
    fs::remove_dir_all(dir)
}

#[test]
fn idle_source_flushes_the_last_playable_gop_before_retry() -> io::Result<()> {
    let input = video("0")?;
    let dir = scratch("idle-tail")?;
    fs::write(dir.join("reference.ts"), &input)?;
    let (mut worker, socket) = start(&dir, &["--idle-ms", "500"])?;
    let mut stalled = connect(&socket)?;
    stalled.write_all(&input)?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert_eq!(
        coverage(&dir, "6000", "9000")?,
        "clip hour-000000/6000-8000.mp4\nunknown 8000..9000 ms\n"
    );
    let original = raw_frames(&["-i", "reference.ts", "-ss", "6"], &dir)?;
    assert_eq!(original.len(), 160 * 90 * 3 / 2 * 20);
    assert!(raw_frames(&["-i", "hour-000000/6000-8000.mp4"], &dir)? == original);
    fs::remove_dir_all(dir)
}

#[test]
fn partial_packet_after_a_burst_does_not_discard_complete_video() -> io::Result<()> {
    let input = video("0")?;
    check_prefix(&input, &input[..20], "partial transport packet")
}

#[test]
fn loss_of_transport_sync_still_drains_the_valid_prefix() -> io::Result<()> {
    check_prefix(&video("0")?, &[0; 188], "lost MPEG-TS sync")
}

fn check_prefix(input: &[u8], tail: &[u8], diagnostic: &str) -> io::Result<()> {
    let dir = scratch(&format!("damaged-tail-{}", tail.len()))?;
    fs::write(dir.join("complete.ts"), input)?;
    let (mut worker, socket) = start(&dir, &[])?;
    connect(&socket)?.write_all(&[input, tail].concat())?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    let log = worker
        .0
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr"))?;
    assert!(io::read_to_string(log)?.contains(diagnostic));
    assert_eq!(
        coverage(&dir, "0", "9000")?,
        "clip hour-000000/0-2000.mp4\nclip hour-000000/2000-4000.mp4\n\
         clip hour-000000/4000-6000.mp4\nclip hour-000000/6000-8000.mp4\nunknown 8000..9000 ms\n"
    );
    let mut playback = Vec::new();
    for name in ["0-2000", "2000-4000", "4000-6000", "6000-8000"] {
        playback.extend(raw_frames(
            &["-i", &format!("hour-000000/{name}.mp4")],
            &dir,
        )?);
    }
    assert!(playback == raw_frames(&["-i", "complete.ts"], &dir)?);
    fs::remove_dir_all(dir)
}

#[test]
fn longer_segments_keep_a_short_tail_across_the_hour_boundary() -> io::Result<()> {
    let input = video("3596")?;
    let dir = scratch("hour")?;
    fs::write(dir.join("input.ts"), &input)?;
    let (mut worker, socket) = start(&dir, &["--segment-seconds", "6"])?;
    connect(&socket)?.write_all(&input)?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    let first = "hour-000000/3596000-3602000.mp4";
    let last = "hour-000001/3602000-3604000.mp4";
    assert_eq!(
        coverage(&dir, "3601000", "3605000")?,
        format!("clip {first}\nclip {last}\nunknown 3604000..3605000 ms\n")
    );
    let mut playback = raw_frames(&["-i", first], &dir)?;
    playback.extend(raw_frames(&["-i", last], &dir)?);
    assert_eq!(playback.len(), 160 * 90 * 3 / 2 * 80);
    assert!(playback == raw_frames(&["-i", "input.ts"], &dir)?);
    let scrub = || {
        Command::new(RECORDER)
            .arg("verify")
            .arg(&dir)
            .args(["3596000", "3604000"])
            .output()
    };
    assert_eq!(success(scrub()?), b"verified 2 clips\n");
    fs::write(dir.join(last), b"corrupt")?;
    let damaged = scrub()?;
    assert!(!damaged.status.success());
    assert_eq!(damaged.stdout, b"unknown 3602000..3604000 ms\n");
    fs::remove_dir_all(dir)
}

#[test]
fn kill_with_a_blocked_index_recovers_the_backlog_without_false_coverage() -> io::Result<()> {
    let input = video("0")?;
    let dir = scratch("blocked-index")?;
    let (mut worker, socket) = start(&dir, &["--queue", "1"])?;
    let mut stream = connect(&socket)?;
    // A second SQLite writer blocks publication after the hard link. Readers
    // can still inspect the last committed state while the queue fills.
    let db = rusqlite::Connection::open(dir.join("coverage.sqlite")).map_err(io::Error::other)?;
    db.execute_batch("BEGIN IMMEDIATE")
        .map_err(io::Error::other)?;
    stream.write_all(&input)?;
    drop(stream);
    let deadline = Instant::now() + Duration::from_secs(4);
    let stage = dir.join(".capture-watch");
    loop {
        let mut ready = 0;
        for entry in fs::read_dir(&stage)? {
            if entry?.path().extension().is_some_and(|ext| ext == "ready") {
                ready += 1;
            }
        }
        if ready >= 3 && dir.join("hour-000000/0-2000.mp4").is_file() {
            break;
        }
        assert!(Instant::now() < deadline, "no blocked publication");
        std::thread::yield_now();
    }
    assert_eq!(coverage(&dir, "0", "6000")?, "unknown 0..6000 ms\n");
    worker.0.kill()?;
    assert!(!worker.0.wait()?.success());
    let log = io::read_to_string(
        worker
            .0
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("no stderr"))?,
    )?;
    assert!(log.contains("verification queue full"), "{log}");
    db.execute_batch("ROLLBACK").map_err(io::Error::other)?;
    drop(db);
    success(Command::new(RECORDER).arg("recover").arg(&dir).output()?);
    assert_eq!(
        coverage(&dir, "0", "6000")?,
        "clip hour-000000/0-2000.mp4\nclip hour-000000/2000-4000.mp4\nclip hour-000000/4000-6000.mp4\n"
    );
    fs::remove_dir_all(dir)
}

#[test]
fn intact_packet_timing_cannot_certify_a_damaged_picture() -> io::Result<()> {
    let dir = scratch("bitstream")?;
    let stage = dir.join(".capture-watch");
    fs::create_dir(&stage)?;
    fs::write(dir.join("input.ts"), video("0")?)?;
    let clip = stage.join("damaged.ready");
    success(
        Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(dir.join("input.ts"))
            .args(["-t", "2", "-c:v", "copy", "-f", "mp4"])
            .arg(&clip)
            .output()?,
    );
    damage_picture(&clip, 10, 20)?;
    success(Command::new(RECORDER).arg("recover").arg(&dir).output()?);
    assert!(stage.join("damaged.rejected").is_file());
    assert_eq!(coverage(&dir, "0", "2000")?, "unknown 0..2000 ms\n");
    fs::remove_dir_all(dir)
}

#[test]
fn recovery_without_the_archive_must_not_create_a_clip_database() -> io::Result<()> {
    let dir = scratch("orphaned-stage")?;
    let stage = dir.join(".capture-watch");
    fs::create_dir(&stage)?;
    let pending = stage.join("7.pending");
    fs::write(&pending, b"partial restore")?;
    let result = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("missing archive"));
    assert!(!dir.join("coverage.sqlite").try_exists()?);
    assert_eq!(fs::read(pending)?, b"partial restore");
    fs::remove_dir_all(dir)
}

#[test]
fn recovery_indexes_only_confirmed_closures_and_handles_a_preexisting_link() -> io::Result<()> {
    let dir = scratch("resume-index")?;
    let stage = dir.join(".capture-watch");
    fs::create_dir(&stage)?;
    let source = dir.join("source.ts");
    fs::write(&source, video("3")?)?;
    success(
        Command::new(RECORDER)
            .arg("record")
            .arg(&dir)
            .stdin(fs::File::open(&source)?)
            .output()?,
    );
    let clip = dir.join("3000-11000.mp4");
    fs::hard_link(&clip, stage.join("before-commit.ready"))?;
    fs::copy(&clip, stage.join("unconfirmed.part"))?;
    fs::write(stage.join("damaged.ready"), b"broken")?;
    for _ in 0..2 {
        success(Command::new(RECORDER).arg("recover").arg(&dir).output()?);
        assert_eq!(
            coverage(&dir, "0", "12000")?,
            "clip 3000-11000.mp4\nunknown 0..3000 ms\nunknown 11000..12000 ms\n"
        );
    }
    assert!(stage.join("damaged.rejected").is_file());
    assert!(stage.join("unconfirmed.part").is_file());
    assert!(!stage.join("before-commit.ready").exists());
    fs::remove_dir_all(dir)
}

#[test]
fn storage_reserve_pauses_capture_without_deleting_existing_evidence() -> io::Result<()> {
    let dir = scratch("reserve")?;
    let prior = dir.join("prior.mp4");
    fs::write(&prior, b"previous")?;
    let (mut worker, socket) = start(&dir, &["--reserve-mib", "1099511627776"])?;
    let stderr = worker
        .0
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("no stderr"))?;
    readable(&stderr)?;
    let mut lines = BufReader::new(stderr);
    let mut log = String::new();
    for _ in 0..3 {
        lines.read_line(&mut log)?;
        if log.contains("storage pressure") {
            break;
        }
    }
    assert!(log.contains("storage pressure"), "{log}");
    socket.set_nonblocking(true)?;
    assert!(matches!(socket.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert_eq!(fs::read(prior)?, b"previous");
    fs::remove_dir_all(dir)
}

#[cfg(all(target_os = "linux", feature = "archive"))]
mod archive;

#[cfg(all(target_os = "linux", feature = "archive"))]
mod service;

fn damage_picture(clip: &Path, index: usize, count: usize) -> io::Result<()> {
    // Keep the MP4 sample tables and NAL length intact. Destroy the payload
    // of one predicted frame, leaving all packet timestamps in place.
    let packets = |path: &Path| -> io::Result<Vec<u8>> {
        Ok(success(
            Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "packet=pts_time,size,pos",
                    "-of",
                    "csv=p=0",
                ])
                .arg(path)
                .output()?,
        ))
    };
    let before = String::from_utf8(packets(clip)?).map_err(io::Error::other)?;
    assert_eq!(before.lines().count(), count);
    let packet = before
        .lines()
        .nth(index)
        .ok_or_else(|| io::Error::other("no middle packet"))?;
    let fields = packet.split(',').collect::<Vec<_>>();
    let [_, size, offset] = fields.as_slice() else {
        return Err(io::Error::other("unexpected packet fields"));
    };
    let size: usize = size.parse().map_err(io::Error::other)?;
    let offset: usize = offset.parse().map_err(io::Error::other)?;
    assert!(size > 10);
    let mut bytes = fs::read(clip)?;
    let sample = &mut bytes[offset..offset + size];
    // The TS muxer adds an access unit delimiter. Preserve it and the
    // following length so this fault reaches the slice decoder.
    let slice = if sample[4] & 31 == 9 {
        assert_eq!(sample[..4], 2_u32.to_be_bytes());
        &mut sample[6..]
    } else {
        sample
    };
    assert_eq!(slice[4] & 31, 1);
    slice[5..].fill(0);
    fs::write(clip, bytes)?;
    assert_eq!(packets(clip)?, before.as_bytes());
    Ok(())
}
