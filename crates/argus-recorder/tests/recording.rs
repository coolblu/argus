//! End-to-end capture tests using the public CLI and real media tools.
#![cfg(feature = "ffmpeg")]

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const RECORDER: &str = env!("CARGO_BIN_EXE_argus-recorder");

fn scratch(name: &str) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("argus-{name}-{}", std::process::id()));
    fs::create_dir(&path)?;
    Ok(path)
}

fn success(output: Output) -> Vec<u8> {
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

fn raw_frames(input: &[&str], dir: &Path) -> io::Result<Vec<u8>> {
    Ok(success(
        Command::new("ffmpeg")
            .current_dir(dir)
            .args(["-v", "error", "-xerror"])
            .args(input)
            .args([
                "-fps_mode",
                "passthrough",
                "-threads",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()?,
    ))
}

#[test]
fn reconnect_preserves_the_original_pictures_and_reports_only_the_outage() -> io::Result<()> {
    const BYTES: usize = 640 * 360 * 3 / 2;
    let root = scratch("reconnect")?;
    let dir = root.join("recordings");
    let report = success(Command::new(RECORDER).arg("demo").arg(&dir).output()?);
    assert_eq!(
        String::from_utf8_lossy(&report).lines().collect::<Vec<_>>(),
        [
            "recorded 0-2000.mp4",
            "recorded 3000-5000.mp4",
            "unknown 2000..3000 ms",
            "verified 2 clips"
        ]
    );
    assert_eq!(fs::read_dir(&dir)?.count(), 2);

    // Generate an uninterrupted reference independently of the encoder and
    // reconnect logic. A resumed pattern starting at frame zero must fail.
    let reference = raw_frames(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=10:duration=5",
        ],
        &dir,
    )?;
    assert_eq!(reference.len(), 50 * BYTES);
    for (file, offset) in [("0-2000.mp4", 0), ("3000-5000.mp4", 30)] {
        let playback = raw_frames(&["-i", file], &dir)?;
        assert_eq!(playback.len(), 20 * BYTES);
        for (i, picture) in playback.as_chunks::<BYTES>().0.iter().enumerate() {
            let start = (offset + i) * BYTES;
            let difference: usize = picture
                .iter()
                .zip(&reference[start..start + BYTES])
                .map(|(a, b)| usize::from(a.abs_diff(*b)))
                .sum();
            // Allow lossy H.264 rounding of less than two levels per sample on average.
            assert!(
                difference < 2 * BYTES,
                "wrong picture in {file} at frame {i}"
            );
        }
    }

    let clip = dir.join("0-2000.mp4");
    let file = fs::OpenOptions::new().write(true).open(clip)?;
    file.set_len(file.metadata()?.len() / 2)?;
    let damaged = Command::new(RECORDER)
        .arg("verify")
        .arg(&dir)
        .args(["500", "4500"])
        .output()?;
    assert!(!damaged.status.success());
    assert_eq!(damaged.stdout, b"unknown 500..3000 ms\n");
    fs::remove_dir_all(root)
}

fn stream(dir: &Path, filter: &str) -> io::Result<()> {
    success(
        Command::new("ffmpeg")
            .current_dir(dir)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=10:duration=2",
            ])
            .args([
                "-vf",
                filter,
                "-fps_mode",
                "passthrough",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-bf",
                "0",
            ])
            .args([
                "-output_ts_offset",
                "0.7",
                "-mpegts_copyts",
                "1",
                "-y",
                "source.ts",
            ])
            .output()?,
    );
    Ok(())
}

fn record(dir: &Path) -> io::Result<Output> {
    Command::new(RECORDER)
        .arg("record")
        .arg(dir)
        .stdin(fs::File::open(dir.join("source.ts"))?)
        .output()
}

#[test]
fn closed_output_after_publication_keeps_video_and_cleans_staging() -> io::Result<()> {
    let dir = scratch("closed-output")?;
    stream(&dir, "null")?;
    let mut child = Command::new(RECORDER)
        .arg("record")
        .arg(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    drop(child.stdout.take());
    child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing input"))?
        .write_all(&fs::read(dir.join("source.ts"))?)?;
    let result = child.wait_with_output()?;
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("BrokenPipe"));
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    assert!(raw_frames(&["-i", "source.ts"], &dir)? == raw_frames(&["-i", "700-2700.mp4"], &dir)?);
    fs::remove_dir_all(dir)
}

#[test]
fn missing_frame_is_rejected_and_a_retry_cannot_replace_recorded_evidence() -> io::Result<()> {
    let dir = scratch("retry")?;
    stream(&dir, r"select=not(eq(n\,4))")?;
    let broken = record(&dir)?;
    assert!(!broken.status.success());
    assert_eq!(fs::read_dir(&dir)?.count(), 1);

    stream(&dir, "null")?;
    let ts = dir.join("source.ts");
    let tail = fs::read(&ts)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&ts)?
        .write_all(&tail[..20])?;
    assert!(
        !record(&dir)?.status.success(),
        "accepted a partial final packet"
    );
    assert_eq!(fs::read_dir(&dir)?.count(), 1);
    fs::write(ts, tail)?;
    success(record(&dir)?);
    let path = dir.join("700-2700.mp4");
    let saved = fs::read(&path)?;
    assert!(raw_frames(&["-i", "source.ts"], &dir)? == raw_frames(&["-i", "700-2700.mp4"], &dir)?);

    stream(&dir, "negate")?;
    assert!(!record(&dir)?.status.success());
    assert!(fs::read(path)? == saved);
    fs::remove_dir_all(dir)
}

#[test]
fn killed_recorder_leaves_no_coverage_and_a_new_process_can_resume() -> io::Result<()> {
    let dir = scratch("crash")?;
    stream(&dir, "null")?;
    success(record(&dir)?);
    stream(&dir, "setpts=PTS+30")?;
    let mut child = Command::new(RECORDER)
        .arg("record")
        .arg(&dir)
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing stdin"))?;
    // Keep the input open so the recorder cannot finalize before termination.
    input.write_all(&fs::read(dir.join("source.ts"))?)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut writing = false;
    while std::time::Instant::now() < deadline {
        for entry in fs::read_dir(&dir)? {
            let partial = entry?.path().join("stream.part");
            if partial.metadata().is_ok_and(|m| m.len() > 1024) {
                writing = true;
                break;
            }
        }
        if writing || child.try_wait()?.is_some() {
            break;
        }
        std::thread::yield_now();
    }
    child.kill()?;
    assert!(!child.wait()?.success());
    drop(input);
    assert!(writing, "recorder never began writing video");
    let verify = || {
        Command::new(RECORDER)
            .arg("verify")
            .arg(&dir)
            .args(["700", "5700"])
            .output()
    };
    assert_eq!(
        success(verify()?),
        b"unknown 2700..5700 ms\nverified 1 clips\n"
    );
    success(record(&dir)?);
    assert_eq!(
        success(verify()?),
        b"unknown 2700..3700 ms\nverified 2 clips\n"
    );
    fs::remove_dir_all(dir)
}

#[cfg(unix)]
mod watch;
