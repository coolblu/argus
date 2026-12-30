mod durations;
mod links;
mod schema;
mod ticks;

use super::{RECORDER, connect, coverage, raw_frames, readable, scratch, start, success, video};
use rustix::process::{Pid, Signal, kill_process};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn ranges(report: &str) -> Vec<String> {
    ranges_for(report, "fragment")
}

fn ranges_for(report: &str, tag: &str) -> Vec<String> {
    report
        .lines()
        .map(|row| {
            if row.starts_with("unknown ") {
                return row.to_owned();
            }
            let fields = row.split_whitespace().collect::<Vec<_>>();
            assert_eq!(fields.len(), 7);
            assert_eq!(fields[0], tag);
            format!("{}-{}", fields[5], fields[6])
        })
        .collect()
}

fn recover(dir: &Path) -> io::Result<()> {
    success(Command::new(RECORDER).arg("recover").arg(dir).output()?);
    Ok(())
}

#[cfg(feature = "codec-shadow")]
fn shadow_export(dir: &Path, start: usize) -> io::Result<std::process::Output> {
    Command::new(RECORDER)
        .arg("shadow-export")
        .arg(dir)
        .arg((start * 90_000).to_string())
        .arg(((start + 2) * 90_000).to_string())
        .output()
}

#[cfg(feature = "codec-shadow")]
fn reject_shadow(dir: &Path, start: usize) -> io::Result<()> {
    let result = shadow_export(dir, start)?;
    assert!(!result.status.success() && result.stdout.is_empty());
    Ok(())
}

#[cfg(feature = "native-fragment")]
fn check_native(dir: &Path, start: usize, expected: &[u8]) -> io::Result<()> {
    let input = dir.join("extract.bin");
    let run = |mode: &str| Command::new(RECORDER).arg(mode).arg(&input).output();
    let result = run("native-decode")?;
    let summary = format!(
        "frames=20 width=160 height=90 start90={} end90={}",
        start * 90_000,
        (start + 2) * 90_000
    );
    assert_eq!(String::from_utf8_lossy(&result.stderr).trim(), summary);
    assert!(success(result) == expected);
    assert_eq!(success(run("native-check")?), [] as [u8; 0]);
    let mut file = fs::read(&input)?;
    let trun = file
        .windows(4)
        .position(|w| w == b"trun")
        .ok_or_else(|| io::Error::other("missing trun"))?;
    assert_eq!(&file[trun + 4..trun + 8], &[0, 0, 2, 5]);
    let size = |i: usize| -> io::Result<usize> {
        let pos = trun + 20 + 4 * i;
        Ok(u32::from_be_bytes(file[pos..pos + 4].try_into().map_err(io::Error::other)?) as usize)
    };
    let first = file
        .windows(4)
        .position(|w| w == b"mdat")
        .ok_or_else(|| io::Error::other("missing mdat"))?
        + 4
        + size(0)?;
    let mut swapped = file.clone();
    swapped[first..first + size(1)? + size(2)?].rotate_left(size(1)?);
    swapped[trun + 24..trun + 32].rotate_left(4);
    fs::write(&input, swapped)?;
    let out_of_order = run("native-check")?;
    assert_eq!(out_of_order.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out_of_order.stderr).contains("AVC picture order"));
    let at = file
        .windows(4)
        .position(|w| w == b"tfhd")
        .ok_or_else(|| io::Error::other("missing tfhd"))?
        + 12;
    assert_eq!(&file[at..at + 4], &9000_u32.to_be_bytes());
    file[at..at + 4].copy_from_slice(&6000_u32.to_be_bytes());
    fs::write(&input, &file)?;
    let wrong_rate = run("native-check")?;
    assert_eq!(wrong_rate.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&wrong_rate.stderr).contains("encoded frame rate"));
    file[at..at + 4].copy_from_slice(&9000_u32.to_be_bytes());
    file.pop();
    fs::write(&input, file)?;
    let failed = run("native-check")?;
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(failed.stdout, [] as [u8; 0]);
    Ok(())
}

fn check_rotated_playback(dir: &Path, result: &str) -> io::Result<(std::path::PathBuf, usize)> {
    let mut playback = Vec::new();
    let mut files = std::collections::BTreeSet::new();
    let mut damage = None;
    for (i, line) in result.lines().take(4).enumerate() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        files.insert(fields[1]);
        let path = dir.join(fields[1]);
        let source = fs::read(&path)?;
        let parse = |s: &str| s.parse::<usize>().map_err(io::Error::other);
        let init = parse(fields[2])?;
        let pos = parse(fields[3])?;
        let end = pos + parse(fields[4])?;
        fs::write(
            dir.join("extract.bin"),
            [&source[..init], &source[pos..end]].concat(),
        )?;
        #[cfg(feature = "codec-shadow")]
        {
            let actual = success(shadow_export(dir, i * 2 + 1)?);
            assert!(actual == fs::read(dir.join("extract.bin"))?);
        }
        let frames = raw_frames(&["-i", "extract.bin"], dir)?;
        #[cfg(feature = "native-fragment")]
        check_native(dir, i * 2 + 1, &frames)?;
        playback.extend(frames);
        if i == 1 {
            damage = Some((path, end - 1));
        }
    }
    assert_eq!(files.len(), 2);
    assert_eq!(playback.len(), 80 * 160 * 90 * 3 / 2);
    assert!(raw_frames(&["-i", "reference.ts"], dir)? == playback);
    damage.ok_or_else(|| io::Error::other("no fragment to damage"))
}

#[cfg(feature = "native-fragment")]
fn check_native_verifiers(dir: &Path) -> io::Result<()> {
    #[cfg(feature = "codec-shadow")]
    {
        let check = Command::new(RECORDER)
            .env("ARGUS_SHADOW_VERIFY", "1")
            .arg("verify")
            .arg(dir)
            .args(["1000", "9000"])
            .output()?;
        let log = String::from_utf8_lossy(&check.stderr);
        assert_eq!(log.matches("shadow_frames=20 ").count(), 4, "{log}");
        assert_eq!(log.matches("decoder pid ").count(), 1, "{log}");
        let report = success(check);
        assert_eq!(
            ranges(&String::from_utf8_lossy(&report)),
            ["1000-3000", "3000-5000", "5000-7000", "7000-9000"]
        );
    }
    let check = Command::new(RECORDER)
        .arg("native-verify")
        .arg(dir)
        .args(["--ticks90k", "90000", "810000"])
        .output()?;
    let report = success(check);
    assert_eq!(
        ranges_for(&String::from_utf8_lossy(&report), "fragment90k"),
        [
            "90000-270000",
            "270000-450000",
            "450000-630000",
            "630000-810000"
        ]
    );
    let parallel = Command::new(RECORDER)
        .arg("native-verify")
        .arg(dir)
        .args(["--parallel", "--ticks90k", "90000", "810000"])
        .output()?;
    let log = String::from_utf8_lossy(&parallel.stderr);
    assert_eq!(log.matches("decoder pid ").count(), 2, "{log}");
    assert_eq!(success(parallel), report);
    Ok(())
}

#[test]
fn independent_fragments_survive_rotation_gaps_and_an_isolated_checksum_failure() -> io::Result<()>
{
    let dir = scratch("rotation")?;
    let input = video("1")?;
    let later = video("11")?;
    fs::write(dir.join("reference.ts"), &input)?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "3"])?;
    let mut first = connect(&socket)?;
    first.write_all(&input)?;
    readable(
        worker
            .0
            .stdout
            .as_ref()
            .ok_or_else(|| io::Error::other("missing output"))?,
    )?;
    assert_eq!(ranges(&coverage(&dir, "1500", "2500")?), ["1000-3000"]);
    drop(first);
    connect(&socket)?.write_all(&later)?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    let result = coverage(&dir, "0", "12000")?;
    assert_eq!(
        ranges(&result),
        [
            "1000-3000",
            "3000-5000",
            "5000-7000",
            "7000-9000",
            "11000-13000",
            "unknown 0..1000 ms",
            "unknown 9000..11000 ms"
        ]
    );
    #[cfg(feature = "codec-shadow")]
    reject_shadow(&dir, 9)?;
    #[cfg(feature = "native-fragment")]
    check_native_verifiers(&dir)?;
    let (path, byte) = check_rotated_playback(&dir, &result)?;
    let mut data = fs::read(&path)?;
    data[byte] ^= 1;
    fs::write(path, data)?;
    #[cfg(feature = "codec-shadow")]
    reject_shadow(&dir, 3)?;
    assert_eq!(
        ranges(&coverage(&dir, "1000", "7000")?),
        ["1000-3000", "5000-7000", "unknown 3000..5000 ms"]
    );
    let failed_scrub = || -> io::Result<Vec<String>> {
        let scrub = Command::new(RECORDER)
            .arg("verify")
            .arg(&dir)
            .args(["1000", "7000"])
            .output()?;
        assert!(!scrub.status.success());
        #[cfg(feature = "native-fragment")]
        {
            let native = Command::new(RECORDER)
                .arg("native-verify")
                .arg(&dir)
                .args(["1000", "7000"])
                .output()?;
            assert!(!native.status.success());
            assert_eq!(native.stdout, scrub.stdout);
            let parallel = Command::new(RECORDER)
                .arg("native-verify")
                .arg(&dir)
                .args(["--parallel", "1000", "7000"])
                .output()?;
            assert!(!parallel.status.success());
            assert_eq!(parallel.stdout, scrub.stdout);
        }
        Ok(ranges(&String::from_utf8_lossy(&scrub.stdout)))
    };
    assert_eq!(
        failed_scrub()?,
        ["1000-3000", "5000-7000", "unknown 3000..5000 ms"]
    );
    // A CRC over media bytes cannot detect a wrong time in the index.
    let index =
        rusqlite::Connection::open(dir.join("archive/index.sqlite")).map_err(io::Error::other)?;
    assert_eq!(
        index
            .execute(
                "UPDATE fragments SET end90=3100*90 WHERE start90=1000*90",
                []
            )
            .map_err(io::Error::other)?,
        1
    );
    drop(index);
    assert_eq!(
        ranges(&coverage(&dir, "1000", "7000")?),
        ["1000-3100", "5000-7000", "unknown 3100..5000 ms"]
    );
    assert_eq!(failed_scrub()?, ["5000-7000", "unknown 1000..5000 ms"]);
    fs::remove_dir_all(dir)
}

#[test]
fn kill_before_commit_and_tear_last_fragment_recovers_only_complete_prefix() -> io::Result<()> {
    let dir = scratch("fmp4-crash")?;
    let input = video("0")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    let mut stream = connect(&socket)?;
    let db =
        rusqlite::Connection::open(dir.join("archive/index.sqlite")).map_err(io::Error::other)?;
    db.execute_batch("BEGIN IMMEDIATE")
        .map_err(io::Error::other)?;
    stream.write_all(&input)?;
    drop(stream);
    let _again = connect(&socket)?;
    assert_eq!(coverage(&dir, "0", "8000")?, "unknown 0..8000 ms\n");
    worker.0.kill()?;
    worker.0.wait()?;
    db.execute_batch("ROLLBACK").map_err(io::Error::other)?;
    drop(db);
    let mut pending = fs::read_dir(dir.join(".capture-watch"))?;
    let path = pending
        .next()
        .ok_or_else(|| io::Error::other("missing uncommitted file"))??
        .path();
    assert_eq!(path.extension().and_then(|s| s.to_str()), Some("pending"));
    let file = fs::OpenOptions::new().write(true).open(path)?;
    file.set_len(file.metadata()?.len() - 31)?;
    for _ in 0..2 {
        recover(&dir)?;
        assert_eq!(
            ranges(&coverage(&dir, "0", "8000")?),
            ["0-2000", "2000-4000", "4000-6000", "unknown 6000..8000 ms"]
        );
    }
    fs::remove_dir_all(dir)
}

#[test]
fn dead_decoder_restarts_without_losing_the_next_recording() -> io::Result<()> {
    let dir = scratch("decoder-restart")?;
    let first = video("0")?;
    let later = video("8")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    connect(&socket)?.write_all(&first)?;
    let mut stream = connect(&socket)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while coverage(&dir, "0", "8000")?.contains("unknown") {
        assert!(Instant::now() < deadline, "first stream never committed");
        std::thread::yield_now();
    }
    let stderr = worker
        .0
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr"))?;
    let mut lines = BufReader::new(stderr).lines();
    let pid = loop {
        let line = lines
            .next()
            .ok_or_else(|| io::Error::other("no decoder pid"))??;
        if let Some(value) = line.strip_prefix("decoder pid ") {
            break value.parse().map_err(io::Error::other)?;
        }
    };
    assert_eq!(
        fs::metadata(format!("/proc/{pid}/fd/0"))?.len(),
        0,
        "an idle decoder retained the previous fragment"
    );
    kill_process(
        Pid::from_raw(pid).ok_or_else(|| io::Error::other("child pid"))?,
        Signal::KILL,
    )?;
    stream.write_all(&later)?;
    drop(stream);
    let _again = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    let log = lines.collect::<io::Result<Vec<_>>>()?;
    assert!(
        log.iter().any(|s| s.contains("retrying fragment")),
        "{log:?}"
    );
    assert_eq!(
        ranges(&coverage(&dir, "0", "16000")?),
        [
            "0-2000",
            "2000-4000",
            "4000-6000",
            "6000-8000",
            "8000-10000",
            "10000-12000",
            "12000-14000",
            "14000-16000"
        ]
    );
    fs::remove_dir_all(dir)
}

#[test]
fn timestamp_replay_cannot_duplicate_evidence_or_hide_a_gap()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("timestamp-replay")?;
    let original = video("0")?;
    let later = video("12")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    for input in [&original, &original, &later] {
        connect(&socket)?.write_all(input)?;
    }
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert_eq!(
        ranges(&coverage(&dir, "0", "14000")?),
        [
            "0-2000",
            "2000-4000",
            "4000-6000",
            "6000-8000",
            "12000-14000",
            "unknown 8000..12000 ms"
        ]
    );
    assert_eq!(
        fs::read_dir(dir.join("archive"))?
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "mp4"))
            .count(),
        3
    );
    // A reconnect that repeats identical media must not make the
    // original evidence unavailable for missed-sample review.
    let review = || {
        Command::new(RECORDER)
            .arg("review")
            .arg(&dir)
            .args(["0", "2000"])
            .output()
    };
    let output = success(review()?);
    let pair = output
        .strip_prefix(b"frames 2 160 90\n")
        .ok_or_else(|| io::Error::other("missing repeated pair"))?;
    assert_eq!(pair.len(), 2 * (8 + 160 * 90 * 3 / 2));
    // Fill one page with byte-identical replays. The first conflicting
    // picture will be on page two, after the original and its reconnect.
    let mut db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    let first: u64 = db.query_row("SELECT min(id) FROM fragments", [], |r| r.get(0))?;
    let tx = db.transaction()?;
    for id in 1..=62 {
        fs::hard_link(
            dir.join(format!("archive/{first}.mp4")),
            dir.join(format!("archive/{id}.mp4")),
        )?;
        assert_eq!(
            tx.execute(
                "INSERT INTO fragments SELECT NULL,?,init,pos,len,crc,start90,end90
                 FROM fragments WHERE id=? AND start90=0",
                rusqlite::params![id, first],
            )?,
            1
        );
    }
    tx.commit()?;
    assert!(success(review()?) == output);
    // A persistent scrub can stay idle for hours after the last replay.
    // It must release the encoded fragment even if it skipped the decode.
    let (mut scrub, mut input, mut out) = query_session(&dir, "verify")?;
    writeln!(input, "0 2000")?;
    let reply = session_reply(&mut out)?;
    assert_eq!(
        ranges(reply.strip_suffix("done\n").ok_or("no done")?),
        ["0-2000"]
    );
    let pid = BufReader::new(scrub.0.stderr.take().ok_or("no scrub log")?)
        .lines()
        .next()
        .ok_or("no decoder")??
        .strip_prefix("decoder pid ")
        .ok_or("no decoder pid")?
        .parse::<u32>()?;
    assert_eq!(fs::metadata(format!("/proc/{pid}/fd/0"))?.len(), 0);
    drop(input);
    assert!(scrub.0.wait()?.success());
    // Make a different playable fragment claim that same interval.
    assert_eq!(
        db.execute(
            "UPDATE fragments SET start90=0,end90=2000*90 WHERE start90=12000*90",
            []
        )?,
        1
    );
    let conflict = review()?;
    assert!(!conflict.status.success());
    assert_eq!(conflict.stdout, [] as [u8; 0]);
    assert!(String::from_utf8(conflict.stderr)?.contains("ambiguous review interval"));
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn a_damaged_picture_in_pending_storage_does_not_taint_later_keyframes() -> io::Result<()> {
    let dir = scratch("bad-picture")?;
    let stage = dir.join(".capture-watch");
    fs::create_dir(&stage)?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    fs::write(dir.join("input.ts"), video("0")?)?;
    let path = dir.join("archive/1.mp4");
    success(
        Command::new("ffmpeg")
            .current_dir(&dir)
            .args([
                "-v",
                "error",
                "-i",
                "input.ts",
                "-c",
                "copy",
                "-movflags",
                "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
                "-video_track_timescale",
                "90000",
                "archive/1.mp4",
            ])
            .output()?,
    );
    fs::hard_link(&path, stage.join("1.pending"))?;
    let original = fs::read(&path)?;
    super::damage_picture(&path, 30, 80)?;
    let recovery = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
    let report = String::from_utf8_lossy(&recovery.stderr);
    // libav can return the same error for a failed frame allocation.
    // Confirm it once in a fresh decoder before rejecting this GOP.
    assert_eq!(report.matches("decoder pid ").count(), 2, "{report}");
    assert_eq!(report.matches("retrying fragment").count(), 1, "{report}");
    success(recovery);
    assert_eq!(
        ranges(&coverage(&dir, "0", "8000")?),
        ["0-2000", "4000-6000", "6000-8000", "unknown 2000..4000 ms"]
    );
    assert!(stage.join("1.pending").is_file());
    // A torn next box cannot retire an earlier, unresolved complete group.
    fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(&[0, 0])?;
    recover(&dir)?;
    assert!(stage.join("1.pending").is_file());
    // Restore just the damaged bytes. Only the previously unconfirmed
    // fragment should need decoding or a new commit.
    fs::write(&path, original)?;
    let repaired = success(Command::new(RECORDER).arg("recover").arg(&dir).output()?);
    let repaired = str::from_utf8(&repaired).map_err(io::Error::other)?;
    assert_eq!(repaired.lines().count(), 1);
    assert!(repaired.starts_with("verified archive/1.mp4 ") && repaired.ends_with(" 2000 4000\n"));
    assert!(!stage.join("1.pending").exists());
    assert_eq!(
        ranges(&coverage(&dir, "0", "8000")?),
        ["0-2000", "2000-4000", "4000-6000", "6000-8000"]
    );
    fs::remove_dir_all(dir)
}

#[test]
fn hevc_source_checksum_is_enforced_even_for_fully_decodable_pictures()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("picture-check")?;
    let stage = dir.join(".capture-watch");
    fs::create_dir(&stage)?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let path = dir.join("archive/1.mp4");
    success(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=640x360:r=10:d=4",
                "-c:v",
                "libx265",
                "-threads",
                "1",
                "-preset",
                "veryfast",
                "-x265-params",
                "pools=none:frame-threads=1:log-level=error:open-gop=0:hash=1",
                "-bf",
                "0",
                "-g",
                "20",
                "-sc_threshold",
                "0",
                "-movflags",
                "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
                "-video_track_timescale",
                "90000",
            ])
            .arg(&path)
            .output()?,
    );
    let plain = dir.join("plain");
    fs::create_dir(&plain)?;
    fs::hard_link(&path, plain.join("0-4000.mp4"))?;
    let verify = || {
        Command::new(RECORDER)
            .arg("verify")
            .arg(&plain)
            .args(["0", "4000"])
            .output()
    };
    success(verify()?);
    let decode = || {
        raw_frames(
            &[
                "-threads",
                "1",
                "-err_detect",
                "explode",
                "-i",
                "archive/1.mp4",
            ],
            &dir,
        )
    };
    let reference = decode()?;
    let mut bytes = fs::read(&path)?;
    // HEVC suffix SEI, payload type 132, 49-byte decoded picture hash,
    // type 0 (three 16-byte digests). Leave the coded picture intact.
    let header = [0x50, 0x01, 132, 49, 0];
    let start = bytes
        .windows(header.len())
        .position(|part| part == header)
        .ok_or("missing picture checksum")?
        + header.len();
    bytes[start] ^= 0x40;
    fs::write(&path, &bytes)?;
    assert!(decode()? == reference, "the coded pixels changed");
    fs::hard_link(&path, stage.join("1.pending"))?;
    recover(&dir)?;
    let archived = ranges(&coverage(&dir, "0", "4000")?);
    let standalone = verify()?;
    assert_eq!(archived, ["2000-4000", "unknown 0..2000 ms"]);
    assert!(!standalone.status.success());
    assert!(String::from_utf8(standalone.stdout)?.contains("unknown 0..4000 ms"));
    assert!(fs::read(&path)? == bytes);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn supervisor_killed_mid_stream_preserves_every_acknowledged_fragment() -> io::Result<()> {
    let dir = scratch("archive-sigkill")?;
    let input = video("0")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    let mut stream = connect(&socket)?;
    stream.write_all(&input)?;
    let stdout = worker
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let mut reader = BufReader::new(stdout);
    for start in [0, 2000, 4000] {
        if reader.buffer().is_empty() {
            readable(reader.get_ref())?;
        }
        let mut line = String::new();
        reader.read_line(&mut line)?;
        assert!(
            line.ends_with(&format!(" {start} {}\n", start + 2000)),
            "{line}"
        );
    }
    worker.0.kill()?;
    worker.0.wait()?;
    drop(stream);
    recover(&dir)?;
    let report = success(
        Command::new(RECORDER)
            .arg("verify")
            .arg(&dir)
            .args(["0", "8000"])
            .output()?,
    );
    assert_eq!(
        ranges(&String::from_utf8_lossy(&report)),
        ["0-2000", "2000-4000", "4000-6000", "unknown 6000..8000 ms"]
    );
    fs::remove_dir_all(dir)
}

#[test]
fn recovery_cannot_reacknowledge_changed_but_decodable_footage() -> io::Result<()> {
    let dir = scratch("changed-pending")?;
    let input = video("0")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    let mut stream = connect(&socket)?;
    stream.write_all(&input)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while coverage(&dir, "0", "6000")?.contains("unknown") {
        assert!(Instant::now() < deadline, "stream never committed");
        std::thread::yield_now();
    }
    worker.0.kill()?;
    worker.0.wait()?;
    drop(stream);
    let path = fs::read_dir(dir.join(".capture-watch"))?
        .next()
        .ok_or_else(|| io::Error::other("missing pending archive"))??
        .path();
    // An mfhd sequence number does not affect the encoded pictures.
    let mut data = fs::read(&path)?;
    let second = data
        .windows(4)
        .enumerate()
        .filter(|(_, tag)| *tag == b"mfhd")
        .nth(1)
        .ok_or_else(|| io::Error::other("missing fragment header"))?
        .0;
    data[second + 11] ^= 1;
    fs::write(&path, data)?;
    let recovery = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
    assert!(recovery.status.success());
    assert!(
        recovery.stdout.is_empty(),
        "re-acknowledged existing footage: {:?}",
        String::from_utf8_lossy(&recovery.stdout)
    );
    assert!(String::from_utf8_lossy(&recovery.stderr).contains("changed fragment"));
    assert_eq!(
        ranges(&coverage(&dir, "0", "6000")?),
        ["0-2000", "4000-6000", "unknown 2000..4000 ms"]
    );
    fs::remove_dir_all(dir)
}

#[test]
fn standalone_recording_cannot_be_hidden_in_an_archive() -> io::Result<()> {
    let dir = scratch("mixed-modes")?;
    fs::create_dir(dir.join("archive"))?;
    let source = dir.join("input.ts");
    fs::write(&source, video("0")?)?;
    let out = Command::new(RECORDER)
        .arg("record")
        .arg(&dir)
        .stdin(fs::File::open(source)?)
        .output()?;
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("separate directory"));
    fs::remove_dir_all(dir)
}

#[test]
fn history_lists_only_indexed_time_even_when_media_goes_missing() -> io::Result<()> {
    let dir = scratch("history")?;
    let data = video("1")?;
    let later = video("10")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "2"])?;
    for bytes in [&data, &data, &later] {
        connect(&socket)?.write_all(bytes)?;
    }
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    for file in fs::read_dir(dir.join("archive"))? {
        let path = file?.path();
        if path.extension().is_some_and(|ext| ext == "mp4") {
            fs::remove_file(path)?;
        }
    }
    let history = |start: &str, end: &str| -> io::Result<String> {
        let report = Command::new(RECORDER)
            .arg("history")
            .arg(&dir)
            .args([start, end])
            .env("PATH", "")
            .output()?;
        String::from_utf8(success(report)).map_err(io::Error::other)
    };
    assert_eq!(
        history("1500", "11111")?,
        "indexed 1500..9000 ms\nunknown 9000..10000 ms\nindexed 10000..11111 ms\n"
    );
    assert_eq!(history("9000", "10000")?, "unknown 9000..10000 ms\n");
    assert_eq!(
        history("0", "19000")?,
        "unknown 0..1000 ms\nindexed 1000..9000 ms\nunknown 9000..10000 ms\nindexed 10000..18000 ms\nunknown 18000..19000 ms\n"
    );
    assert_eq!(coverage(&dir, "0", "19000")?, "unknown 0..19000 ms\n");
    fs::remove_dir_all(dir)
}

fn pause(worker: &super::Worker) -> io::Result<Pid> {
    use rustix::process::{WaitOptions, waitpid};

    let pid = Pid::from_child(&worker.0);
    kill_process(pid, Signal::STOP)?;
    assert!(waitpid(Some(pid), WaitOptions::UNTRACED)?.is_some_and(|(_, status)| status.stopped()));
    Ok(pid)
}

fn stop_with_buffered_input(dir: &Path, input: &[u8]) -> io::Result<bool> {
    let (mut worker, socket) = start(dir, &["--archive-fragments", "30"])?;
    let mut stream = connect(&socket)?;
    let pid = pause(&worker)?;
    stream.write_all(input)?;
    kill_process(pid, Signal::TERM)?;
    kill_process(pid, Signal::CONT)?;
    Ok(worker.0.wait()?.success())
}

#[test]
fn shutdown_reports_rejected_transport() -> io::Result<()> {
    let dir = scratch("bad-shutdown")?;
    assert!(!stop_with_buffered_input(&dir, &[0; 188 * 5])?);
    assert_eq!(coverage(&dir, "0", "8000")?, "unknown 0..8000 ms\n");
    fs::remove_dir_all(dir)
}

#[test]
fn unfinished_sized_video_does_not_poison_the_previous_picture() -> io::Result<()> {
    let dir = scratch("sized-tail")?;
    fs::write(dir.join("original.ts"), video("0")?)?;
    let mut remux = Command::new("ffmpeg");
    remux
        .current_dir(&dir)
        .args(["-v", "error", "-copyts", "-i", "original.ts", "-c", "copy"])
        .args(["-mpegts_copyts", "1", "-omit_video_pes_length", "0"]);
    let data = success(remux.args(["-f", "mpegts", "pipe:1"]).output()?);
    // One TS packet of the fourth keyframe arrives before shutdown.
    let pos = data
        .as_chunks::<188>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, p)| p[1..3] == [0x41, 0])
        .nth(60)
        .ok_or_else(|| io::Error::other("no fourth GOP"))?
        .0
        * 188;
    let payload = pos + 5 + usize::from(data[pos + 4]);
    assert_eq!(&data[payload..payload + 4], &[0, 0, 1, 0xe0]);
    assert!(u16::from_be_bytes([data[payload + 4], data[payload + 5]]) > 188);
    assert!(!stop_with_buffered_input(&dir, &data[..pos + 188])?);
    let report = coverage(&dir, "0", "8000")?;
    assert_eq!(
        ranges(&report),
        ["0-2000", "2000-4000", "4000-6000", "unknown 6000..8000 ms"]
    );
    let name = report
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| io::Error::other("no file"))?;
    let original = raw_frames(&["-i", "original.ts", "-frames:v", "60"], &dir)?;
    assert_eq!(original.len(), 60 * 160 * 90 * 3 / 2);
    assert!(raw_frames(&["-i", name], &dir)? == original);
    fs::remove_dir_all(dir)
}

#[test]
fn shutdown_drains_the_transport_bytes_already_queued() -> io::Result<()> {
    let dir = scratch("queued-shutdown")?;
    let input = video("0")?;
    fs::write(dir.join("original.ts"), &input)?;
    assert!(stop_with_buffered_input(&dir, &input)?);
    let report = coverage(&dir, "0", "8000")?;
    assert_eq!(
        ranges(&report),
        ["0-2000", "2000-4000", "4000-6000", "6000-8000"]
    );
    let path = report
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| io::Error::other("no file"))?;
    assert!(raw_frames(&["-i", path], &dir)? == raw_frames(&["-i", "original.ts"], &dir)?);
    fs::remove_dir_all(dir)
}

#[test]
fn paused_scrub_releases_wal_while_recording_continues() -> io::Result<()> {
    let dir = scratch("live-scrub")?;
    let first = super::video_for("0", 140)?;
    let next = video("140")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    connect(&socket)?.write_all(&first)?;
    let mut stream = connect(&socket)?;
    let mut verified = BufReader::new(
        worker
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing output"))?,
    );
    let mut wait_for = |end| -> io::Result<()> {
        if verified.buffer().is_empty() {
            readable(verified.get_ref())?;
        }
        let mut line = String::new();
        verified.read_line(&mut line)?;
        assert!(
            line.ends_with(&format!(" {} {end}\n", end - 2000)),
            "{line}"
        );
        Ok(())
    };
    for i in 1..=70 {
        wait_for(i * 2000)?;
    }
    let mut scrub = super::Worker(
        Command::new(RECORDER)
            .arg("verify")
            .arg(&dir)
            .args(["0", "148000"])
            .stdout(std::process::Stdio::piped())
            .spawn()?,
    );
    let mut output = scrub
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing scrub output"))?;
    readable(&output)?;
    let pid = pause(&scrub)?;
    stream.write_all(&next)?;
    drop(stream);
    for i in 71..=74 {
        wait_for(i * 2000)?;
    }
    let db =
        rusqlite::Connection::open(dir.join("archive/index.sqlite")).map_err(io::Error::other)?;
    db.busy_timeout(Duration::ZERO).map_err(io::Error::other)?;
    let result = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(io::Error::other)?;
    kill_process(pid, Signal::CONT)?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut output, &mut text)?;
    assert!(scrub.0.wait()?.success());
    assert_eq!(result, (0, 0), "paused scrub pinned the live WAL");
    let expected = |n| {
        (0..n)
            .map(|i| format!("{}-{}", i * 2000, (i + 1) * 2000))
            .collect::<Vec<_>>()
    };
    let mut initial = expected(70);
    initial.push("unknown 140000..148000 ms".to_owned());
    assert_eq!(ranges(&text), initial);
    assert_eq!(ranges(&coverage(&dir, "0", "148000")?), expected(74));
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    fs::remove_dir_all(dir)
}

#[test]
fn different_pictures_at_the_same_time_survive_a_page_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("same-time")?;
    let first = super::video_for("0", 128)?;
    let overlap = video("126")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    connect(&socket)?.write_all(&first)?;
    connect(&socket)?.write_all(&overlap)?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    let mut log = String::new();
    std::io::Read::read_to_string(
        &mut worker
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no output"))?,
        &mut log,
    )?;
    assert!(worker.0.wait()?.success());
    assert_eq!(log.lines().count(), 68);
    // Repeat the original after a different recording at the same time.
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    let (src, copy): (u64, u64) = db.query_row(
        "SELECT min(id) FILTER(WHERE start90=126000*90),max(id)+1 FROM fragments",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    fs::hard_link(
        dir.join(format!("archive/{src}.mp4")),
        dir.join(format!("archive/{copy}.mp4")),
    )?;
    assert_eq!(
        db.execute(
            "INSERT INTO fragments SELECT NULL,?,init,pos,len,crc,start90,end90
             FROM fragments WHERE id=? AND start90=126000*90",
            [copy, src],
        )?,
        1
    );
    drop(db);
    let rows = coverage(&dir, "0", "134000")?;
    let mut expected = (0..67)
        .map(|i| format!("{}-{}", 2000 * i, 2000 * (i + 1)))
        .collect::<Vec<_>>();
    expected.insert(64, "126000-128000".into());
    assert_eq!(ranges(&rows), expected);
    #[cfg(feature = "native-fragment")]
    {
        let parallel = Command::new(RECORDER)
            .arg("native-verify")
            .arg(&dir)
            .args(["--parallel", "0", "134000"])
            .output()?;
        assert_eq!(String::from_utf8(success(parallel))?, rows);
    }
    let scrub = Command::new(RECORDER)
        .arg("verify")
        .arg(&dir)
        .args(["126000", "128000"])
        .output()?;
    assert_eq!(
        ranges(&String::from_utf8(success(scrub))?),
        ["126000-128000"; 2]
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}

fn query_session(
    dir: &Path,
    action: &str,
) -> io::Result<(
    super::Worker,
    std::process::ChildStdin,
    BufReader<std::process::ChildStdout>,
)> {
    use std::process::Stdio;
    let mut worker = super::Worker(
        Command::new(RECORDER)
            .arg(action)
            .arg(dir)
            .arg("--stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let input = worker
        .0
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("no stdin"))?;
    let output = worker
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no stdout"))?;
    Ok((worker, input, BufReader::new(output)))
}

fn session_reply(output: &mut BufReader<std::process::ChildStdout>) -> io::Result<String> {
    let mut reply = String::new();
    while !reply.ends_with("done\n") {
        if output.buffer().is_empty() {
            readable(output.get_ref())?;
        }
        if output.read_line(&mut reply)? == 0 {
            break;
        }
    }
    Ok(reply)
}

#[test]
fn media_sessions_recheck_bytes_and_verify_decoded_times() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = scratch("media-session")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "4"])?;
    connect(&socket)?.write_all(&video("1")?)?;
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    for action in ["coverage", "verify"] {
        let (mut child, mut input, mut output) = query_session(&dir, action)?;
        writeln!(input, "1000 3000\n3000 5000")?;
        for expected in ["1000-3000", "3000-5000"] {
            let line = session_reply(&mut output)?;
            assert_eq!(
                ranges(line.strip_suffix("done\n").ok_or("missing done")?),
                [expected]
            );
        }
        if action == "coverage" {
            let id: u64 =
                db.query_row("SELECT id FROM fragments WHERE start90=1000*90", [], |r| {
                    r.get(0)
                })?;
            let path = dir.join(format!("archive/{id}.mp4"));
            let original = fs::read(&path)?;
            let mut bad = original.clone();
            bad[0] ^= 1;
            fs::write(&path, bad)?;
            writeln!(input, "1000 3000")?;
            assert_eq!(session_reply(&mut output)?, "unknown 1000..3000 ms\ndone\n");
            fs::write(path, original)?;
        } else {
            assert_eq!(
                db.execute(
                    "UPDATE fragments SET end90=2999*90 WHERE start90=1000*90",
                    []
                )?,
                1
            );
            writeln!(input, "1000 3000")?;
            assert_eq!(session_reply(&mut output)?, "unknown 1000..3000 ms\n");
        }
        drop(input);
        assert_eq!(child.0.wait()?.success(), action == "coverage");
        let log = BufReader::new(child.0.stderr.take().ok_or("stderr")?)
            .lines()
            .collect::<io::Result<Vec<_>>>()?;
        assert_eq!(
            log.iter().filter(|s| s.starts_with("decoder pid ")).count(),
            usize::from(action == "verify")
        );
    }
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn history_session_sees_new_commits_and_rejects_an_invalid_request() -> io::Result<()> {
    let dir = scratch("session")?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let db =
        rusqlite::Connection::open(dir.join("archive/index.sqlite")).map_err(io::Error::other)?;
    let (mut reader, mut input, mut output) = query_session(&dir, "history")?;
    let mut ask = || -> io::Result<String> {
        writeln!(input, "1500 3000")?;
        session_reply(&mut output)
    };
    assert_eq!(ask()?, "unknown 1500..3000 ms\ndone\n");
    db.execute(
        "INSERT INTO fragments VALUES(NULL,1,800,800,99,0,900*90,2400*90)",
        [],
    )
    .map_err(io::Error::other)?;
    assert_eq!(
        ask()?,
        "indexed 1500..2400 ms\nunknown 2400..3000 ms\ndone\n"
    );
    writeln!(input, "1 1")?;
    drop(input);
    assert!(!reader.0.wait()?.success());
    assert_eq!(output.read_line(&mut String::new())?, 0);
    drop(db);
    fs::remove_dir_all(dir)
}

#[test]
fn history_migrates_and_merges_backfills_without_inventing_coverage()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("history-merge")?;
    fs::create_dir(dir.join("archive"))?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE fragments(id INTEGER, init INTEGER, pos INTEGER, len INTEGER, crc INTEGER,
        start INTEGER, end INTEGER, PRIMARY KEY(id,pos)) WITHOUT ROWID;
        INSERT INTO fragments VALUES (1,1,1,1,0,100,400),(2,1,1,1,0,120,200),
            (3,1,1,1,0,300,500),(4,1,1,1,0,800,900);",
    )?;
    drop(db);
    success(Command::new(RECORDER).arg("migrate").arg(&dir).output()?);
    let mut db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    let history = || -> io::Result<String> {
        let out = Command::new(RECORDER)
            .arg("history")
            .arg(&dir)
            .args(["110", "880"])
            .output()?;
        String::from_utf8(success(out)).map_err(io::Error::other)
    };
    let gap = "indexed 110..500 ms\nunknown 500..800 ms\nindexed 800..880 ms\n";
    assert_eq!(history()?, gap);
    let bridge = "INSERT INTO fragments VALUES(NULL,5,1,1,1,0,500*90,800*90)";
    let tx = db.transaction()?;
    tx.execute(bridge, [])?;
    assert_eq!(history()?, gap);
    tx.rollback()?;
    db.execute(bridge, [])?;
    assert_eq!(history()?, "indexed 110..880 ms\n");
    let spans: i64 = db.query_row("SELECT count(*) FROM history_ranges", [], |row| row.get(0))?;
    assert_eq!(spans, 1);
    db.execute("UPDATE fragments SET start90=610*90 WHERE id=5", [])?;
    assert_eq!(
        history()?,
        "indexed 110..500 ms\nunknown 500..610 ms\nindexed 610..880 ms\n"
    );
    db.execute("DELETE FROM fragments WHERE id=5", [])?;
    recover(&dir)?;
    assert_eq!(history()?, gap);
    db.execute("UPDATE OR REPLACE fragments SET id=4 WHERE id=1", [])?;
    assert_eq!(history()?, "indexed 110..500 ms\nunknown 500..880 ms\n");
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn scheduler_drains_a_stalled_socket_before_replying() -> io::Result<()> {
    use std::io::Read;
    use std::os::unix::{fs::PermissionsExt, net::UnixDatagram};
    use std::process::Stdio;
    let dir = scratch("latest")?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let mut scheduler = super::Worker(
        Command::new(RECORDER)
            .arg("schedule")
            .arg(&dir)
            .arg("1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut output = scheduler
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing scheduler output"))?;
    readable(&output)?;
    let mut ready = [0; 6];
    output.read_exact(&mut ready)?;
    assert_eq!(&ready, b"ready\n");
    let pid = pause(&scheduler)?;
    for n in 1..=3 {
        let tx = UnixDatagram::unbound()?;
        tx.set_nonblocking(true)?;
        let mut packet = vec![n; 86408];
        packet[..8].copy_from_slice(&(u64::from(n) * 2000).to_le_bytes());
        assert_eq!(tx.send_to(&packet, dir.join("0.sock"))?, packet.len());
    }
    let mut credit = scheduler
        .0
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing scheduler input"))?;
    credit.write_all(&[1])?;
    kill_process(pid, Signal::CONT)?;
    readable(&output)?;
    let mut data = vec![0; 86424];
    output.read_exact(&mut data)?;
    assert_eq!(&data[..8], &0_u64.to_le_bytes());
    assert_eq!(&data[8..16], &2_u64.to_le_bytes());
    assert_eq!(&data[16..24], &6000_u64.to_le_bytes());
    assert!(data[24..].iter().all(|&byte| byte == 3));
    drop(credit);
    assert!(scheduler.0.wait()?.success());
    fs::remove_dir_all(dir)
}

#[test]
fn preview_matches_the_first_picture_and_a_full_socket_cannot_block_recording()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixDatagram;
    let dir = scratch("preview")?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let path = dir.join("preview.sock");
    let rx = UnixDatagram::bind(&path)?;
    rx.set_read_timeout(Some(Duration::from_secs(10)))?;
    let data = video("0")?;
    fs::write(dir.join("in.ts"), &data)?;
    let expected = raw_frames(
        &[
            "-i",
            "in.ts",
            "-frames:v",
            "1",
            "-vf",
            "scale=320:180:flags=neighbor",
        ],
        &dir,
    )?;
    let (mut worker, socket) = start(
        &dir,
        &[
            "--archive-fragments",
            "3",
            "--sample-socket",
            path.to_str().ok_or("invalid path")?,
        ],
    )?;
    connect(&socket)?.write_all(&data)?;
    let mut sample = vec![0; 86409];
    for i in 0_u64..4 {
        assert_eq!(rx.recv(&mut sample)?, 86408);
        assert_eq!(&sample[..8], &(i * 2000).to_le_bytes());
        if i == 0 {
            assert_eq!(expected.len(), 86400);
            assert!(expected == sample[8..86408], "preview pixels differ");
        }
    }
    let mut stream = connect(&socket)?;
    let fill = UnixDatagram::unbound()?;
    fill.set_nonblocking(true)?;
    loop {
        match fill.send_to(&[0], &path) {
            Ok(1) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            other => return Err(format!("unexpected datagram result {other:?}").into()),
        }
    }
    stream.write_all(&video("8")?)?;
    drop(stream);
    let _next = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    let stderr = worker.0.stderr.take().ok_or("missing stderr")?;
    assert!(worker.0.wait()?.success());
    let logs = BufReader::new(stderr)
        .lines()
        .collect::<io::Result<Vec<_>>>()?;
    assert!(
        logs.iter().any(|s| s == "analysis sent=4 skipped=4"),
        "{logs:?}"
    );
    let report = success(
        Command::new(RECORDER)
            .arg("verify")
            .arg(&dir)
            .args(["0", "16000"])
            .output()?,
    );
    assert_eq!(
        ranges(&String::from_utf8(report)?),
        [
            "0-2000",
            "2000-4000",
            "4000-6000",
            "6000-8000",
            "8000-10000",
            "10000-12000",
            "12000-14000",
            "14000-16000"
        ]
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn blocked_history_releases_wal_and_returns_a_stable_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("history-reader")?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    db.busy_timeout(Duration::ZERO)?;
    db.execute_batch(
        "WITH RECURSIVE seq(n) AS (
        VALUES(0) UNION ALL SELECT n+1 FROM seq WHERE n<9999
    ) INSERT INTO fragments SELECT NULL,n,1,1,1,0,2*n*90,(2*n+1)*90 FROM seq;",
    )?;
    let mut reader = super::Worker(
        Command::new(RECORDER)
            .arg("history")
            .arg(&dir)
            .args(["0", "20000"])
            .stdout(std::process::Stdio::piped())
            .spawn()?,
    );
    let mut output = reader
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing history output"))?;
    readable(&output)?;
    let pid = pause(&reader)?;
    db.execute(
        "INSERT INTO fragments VALUES(NULL,10000,1,1,1,0,19999*90,20000*90)",
        [],
    )?;
    let result = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })?;
    kill_process(pid, Signal::CONT)?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut output, &mut text)?;
    assert!(reader.0.wait()?.success());
    assert_eq!(result, (0, 0), "paused history pinned the live WAL");
    assert_eq!(text.lines().count(), 20000);
    assert!(text.ends_with("indexed 19998..19999 ms\nunknown 19999..20000 ms\n"));
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn scheduler_rejects_shared_and_symlinked_directories() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = scratch("sample-privacy")?;
    let shared = dir.join("shared");
    fs::create_dir(&shared)?;
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755))?;
    let alias = dir.join("alias");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    symlink(&dir, &alias)?;
    for target in [shared, alias] {
        let output = Command::new(RECORDER)
            .arg("schedule")
            .arg(&target)
            .arg("1")
            .output()?;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("private directory"));
        assert!(!target.join("0.sock").exists());
    }
    fs::remove_dir_all(dir)
}

#[test]
fn empty_reconnect_never_starts_a_failing_muxer() -> io::Result<()> {
    let dir = scratch("empty-reconnect")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "10"])?;
    connect(&socket)?.write_all(&video("0")?)?;
    drop(connect(&socket)?);
    let _idle = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    let mut log = String::new();
    std::io::Read::read_to_string(
        &mut worker
            .0
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("stderr"))?,
        &mut log,
    )?;
    assert!(
        !log.contains("muxer exited") && !log.contains("Error opening input"),
        "{log}"
    );
    assert_eq!(
        ranges(&coverage(&dir, "0", "8000")?),
        ["0-2000", "2000-4000", "4000-6000", "6000-8000"]
    );
    fs::remove_dir_all(dir)
}

#[test]
fn ignored_insert_keeps_the_fragment_pending_until_it_is_indexed()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("ignored-insert")?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    db.execute_batch(
        "CREATE TRIGGER skip BEFORE INSERT ON fragments BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert!(!stop_with_buffered_input(&dir, &super::video_for("0", 2)?)?);
    let retry = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
    assert!(!retry.status.success());
    assert!(
        retry.stdout.is_empty(),
        "acknowledged an uncommitted fragment"
    );
    assert_eq!(coverage(&dir, "0", "2000")?, "unknown 0..2000 ms\n");
    db.execute_batch("DROP TRIGGER skip")?;
    drop(db);
    recover(&dir)?;
    assert_eq!(ranges(&coverage(&dir, "0", "2000")?), ["0-2000"]);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn queries_reject_newer_time_units_even_between_requests() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = scratch("future-clock")?;
    assert!(stop_with_buffered_input(&dir, &super::video_for("0", 2)?)?);
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    for version in [4, 99] {
        db.pragma_update(None, "user_version", 3)?;
        let (mut reader, mut input, mut output) = query_session(&dir, "history")?;
        writeln!(input, "0 2000")?;
        assert_eq!(session_reply(&mut output)?, "indexed 0..2000 ms\ndone\n");
        db.execute_batch(&format!(
            "BEGIN; UPDATE fragments SET end90=180000*90; PRAGMA user_version={version}; COMMIT;"
        ))?;
        writeln!(input, "2000 180000")?;
        drop(input);
        assert_eq!(session_reply(&mut output)?, "", "changed clock {version}");
        assert!(!reader.0.wait()?.success());
    }
    for action in ["history", "coverage", "verify", "review"] {
        let result = Command::new(RECORDER)
            .arg(action)
            .arg(&dir)
            .args(["0", "180000"])
            .output()?;
        assert!(!result.status.success(), "{action}");
        assert!(result.stdout.is_empty(), "{action}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("unsupported archive schema"));
    }
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn recovery_leaves_an_unrecognized_database_untouched() -> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("future-index")?;
    fs::create_dir(dir.join("archive"))?;
    let path = dir.join("archive/index.sqlite");
    rusqlite::Connection::open(&path)?.execute_batch("PRAGMA user_version=99")?;
    let before = fs::read(&path)?;
    let result = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unsupported archive schema"));
    assert!(
        fs::read(path)? == before,
        "recovery changed an unknown schema"
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn later_index_failure_cannot_roll_back_a_verified_predecessor()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("commit-prefix")?;
    let first = super::video_for("0", 2)?;
    let second = video("2")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "10"])?;
    let mut stream = connect(&socket)?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_one BEFORE INSERT ON fragments WHEN NEW.start90=4000*90
         BEGIN SELECT RAISE(ABORT,'test index failure'); END; BEGIN IMMEDIATE;",
    )?;
    stream.write_all(&first)?;
    drop(stream);
    let mut errors = BufReader::new(worker.0.stderr.take().ok_or("missing log")?);
    let mut line = String::new();
    while !line.contains("decoder pid") {
        if errors.buffer().is_empty() {
            readable(errors.get_ref())?;
        }
        line.clear();
        assert!(errors.read_line(&mut line)? > 0);
    }
    // The first write holds up the consumer until all subsequent jobs are queued.
    connect(&socket)?.write_all(&second)?;
    let _idle = connect(&socket)?;
    db.execute_batch("ROLLBACK")?;
    assert!(!worker.0.wait()?.success());
    let mut log = String::new();
    std::io::Read::read_to_string(&mut errors, &mut log)?;
    assert!(log.contains("test index failure"), "{log}");
    assert_eq!(
        ranges(&coverage(&dir, "0", "10000")?),
        ["0-2000", "2000-4000", "unknown 4000..10000 ms"]
    );
    db.execute_batch("DROP TRIGGER fail_one")?;
    drop(db);
    recover(&dir)?;
    assert_eq!(
        ranges(&coverage(&dir, "0", "10000")?),
        [
            "0-2000",
            "2000-4000",
            "4000-6000",
            "6000-8000",
            "8000-10000"
        ]
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn adaptive_preview_keeps_two_short_appearances_and_resets_on_a_quiet_fragment()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::{fs::PermissionsExt, net::UnixDatagram};
    const RECORD: usize = 8 + 160 * 90 * 3 / 2;
    let dir = scratch("adaptive")?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let path = dir.join("preview.sock");
    let rx = UnixDatagram::bind(&path)?;
    rx.set_read_timeout(Some(Duration::from_secs(10)))?;
    // The opening keyframe dominates the first group's byte count.
    // Its only change is the very last predicted picture.
    let input = success(Command::new("ffmpeg").args([
        "-v","error","-f","lavfi","-i","color=black:s=160x90:r=10:d=6",
        "-vf","drawbox=10:10:60:60:white:t=fill:enable='eq(n,19)+between(n,24,25)',drawbox=90:10:60:60:white:t=fill:enable='between(n,29,30)'",
        "-threads","1","-c:v","libx264","-g","20","-bf","0","-sc_threshold","0","-mpegts_copyts","1","-f","mpegts","pipe:1"
    ]).output()?);
    let (mut worker, socket) = start(
        &dir,
        &[
            "--archive-fragments",
            "3",
            "--adaptive-socket",
            path.to_str().ok_or("socket path")?,
        ],
    )?;
    connect(&socket)?.write_all(&input)?;
    let mut packet = vec![0; 172_817];
    for pair in [[0_u64, 1900], [2400, 2900]] {
        assert_eq!(rx.recv(&mut packet)?, 172_816);
        for (offset, pts) in [0, 86408].into_iter().zip(pair) {
            assert_eq!(&packet[offset..offset + 8], &pts.to_le_bytes());
            let row = offset + 8 + 60 * 320;
            assert_eq!(packet[row + 60] > 200, matches!(pts, 1900 | 2400));
            assert_eq!(packet[row + 220] > 200, pts == 2900);
        }
    }
    assert_eq!(rx.recv(&mut packet)?, 86408);
    assert_eq!(&packet[..8], &4000_u64.to_le_bytes());
    assert!(packet[8..57608].iter().all(|&v| v < 30));
    let _idle = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert_eq!(
        ranges(&coverage(&dir, "0", "6000")?),
        ["0-2000", "2000-4000", "4000-6000"]
    );
    // Compare review against the known transition times, including
    // the opener that must be retained on a quiet fragment.
    for (start, end, times) in [
        ("0", "2000", &[0_u64, 1900][..]),
        ("2000", "4000", &[2400, 2900][..]),
        ("4000", "6000", &[4000][..]),
    ] {
        let output = success(
            Command::new(RECORDER)
                .arg("review")
                .arg(&dir)
                .args([start, end])
                .output()?,
        );
        let header = format!("frames {} 160 90\n", times.len());
        let frames = output
            .strip_prefix(header.as_bytes())
            .ok_or("unexpected review header")?;
        assert_eq!(frames.len(), RECORD * times.len());
        for (frame, time) in frames.as_chunks::<RECORD>().0.iter().zip(times) {
            assert_eq!(&frame[..8], &time.to_le_bytes());
            assert_eq!(frame[8 + 30 * 160 + 30] > 200, matches!(time, 1900 | 2400));
            assert_eq!(frame[8 + 30 * 160 + 110] > 200, *time == 2900);
        }
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn review_returns_native_selected_pixels_only_after_unambiguous_validation()
-> Result<(), Box<dyn std::error::Error>> {
    use std::process::Stdio;
    let dir = scratch("review")?;
    let input = video("1")?;
    fs::write(dir.join("reference.ts"), &input)?;
    let reference = raw_frames(&["-i", "reference.ts"], &dir)?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "4"])?;
    connect(&socket)?.write_all(&input)?;
    let _idle = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());

    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    let id: u64 = db.query_row("SELECT id FROM fragments WHERE start90=1000*90", [], |r| {
        r.get(0)
    })?;
    let path = dir.join(format!("archive/{id}.mp4"));
    let original = fs::read(&path)?;
    let mut process = Command::new(RECORDER)
        .arg("review")
        .arg(&dir)
        .arg("--stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    writeln!(process.stdin.take().ok_or("stdin")?, "1000 3000\n3000 5000")?;
    let out = success(process.wait_with_output()?);
    let mut bytes = out.as_slice();
    for start in [1000_u64, 3000] {
        bytes = bytes
            .strip_prefix(b"frames 2 160 90\n")
            .ok_or("wrong native dimensions or count")?;
        let mut previous = None;
        for _ in 0..2 {
            const SIZE: usize = 160 * 90 * 3 / 2;
            let time = u64::from_le_bytes(bytes[..8].try_into()?);
            assert!((start..start + 2000).contains(&time));
            assert!(previous.is_none_or(|prior| time > prior));
            assert_eq!(time % 100, 0);
            let offset = usize::try_from((time - 1000) / 100)? * SIZE;
            assert!(
                bytes[8..8 + SIZE] == reference[offset..offset + SIZE],
                "wrong pixels at {time}"
            );
            previous = Some(time);
            bytes = &bytes[8 + SIZE..];
        }
        bytes = bytes.strip_prefix(b"done\n").ok_or("partial reply")?;
    }
    assert_eq!(bytes, []);
    assert!(fs::read(&path)? == original);
    let rejected = |end: &str, expected: &str| -> io::Result<()> {
        let result = Command::new(RECORDER)
            .arg("review")
            .arg(&dir)
            .args(["1000", end])
            .output()?;
        assert!(!result.status.success());
        assert_eq!(result.stdout, [] as [u8; 0]);
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(message.contains(expected), "{message}");
        Ok(())
    };
    rejected("5000", "missing exact review interval")?;
    let mut changed = original.clone();
    // Change only the file type box's minor version. A decoder alone
    // would still produce exactly the expected pictures.
    assert_eq!(&changed[4..8], b"ftyp");
    changed[15] ^= 1;
    fs::write(&path, changed)?;
    assert!(raw_frames(&["-i", &format!("archive/{id}.mp4")], &dir)? == reference);
    rejected("3000", "stored fragment changed")?;
    fs::write(&path, original)?;
    assert_eq!(
        db.execute(
            "UPDATE fragments SET end90=2999*90 WHERE start90=1000*90",
            []
        )?,
        1
    );
    rejected("2999", "time mismatch")?;
    assert_eq!(
        db.execute(
            "INSERT INTO fragments SELECT NULL,id+1,init,pos,len,crc,start90,end90
             FROM fragments WHERE start90=1000*90",
            [],
        )?,
        1
    );
    rejected("2999", "ambiguous review interval")?;
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn archive_pages_shrink_only_for_new_indexes() -> Result<(), Box<dyn std::error::Error>> {
    for (name, existing, expected) in [("fresh", false, 1024), ("existing", true, 4096)] {
        let dir = scratch(name)?;
        fs::create_dir(dir.join("archive"))?;
        let path = dir.join("archive/index.sqlite");
        if existing {
            rusqlite::Connection::open(&path)?.execute_batch(
                "PRAGMA page_size=4096; CREATE TABLE witness(n); DROP TABLE witness;",
            )?;
        }
        recover(&dir)?;
        let db = rusqlite::Connection::open(path)?;
        assert_eq!(
            db.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))?,
            expected
        );
        drop(db);
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[test]
fn live_archive_recycles_the_wal_without_losing_the_next_group()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("live-checkpoint")?;
    let input = super::video_for("0", 260)?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    let stdout = worker.0.stdout.take().ok_or("missing notifications")?;
    let mut out = BufReader::new(stdout);
    let stream = connect(&socket)?;
    std::thread::scope(|scope| -> io::Result<()> {
        let sender = scope.spawn(move || {
            let mut stream = stream;
            stream.write_all(&input)
        });
        let mut line = String::new();
        for n in 0..130 {
            line.clear();
            if out.buffer().is_empty() {
                readable(out.get_ref())?;
            }
            out.read_line(&mut line)?;
            assert!(
                line.ends_with(&format!(" {} {}\n", n * 2000, (n + 1) * 2000)),
                "{line}"
            );
        }
        sender
            .join()
            .map_err(|_| io::Error::other("sender failed"))?
    })?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    // NOOP reads the log counters without checkpointing on the reader's behalf.
    let pages: u32 = db.query_row("PRAGMA wal_checkpoint(NOOP)", [], |row| row.get(1))?;
    assert!(pages < 100, "{pages} WAL pages after 130 fragments");
    drop(db);
    worker.0.kill()?;
    worker.0.wait()?;
    recover(&dir)?;
    let report = coverage(&dir, "0", "260000")?;
    let expected: Vec<_> = (0..130)
        .map(|i| format!("{}-{}", i * 2000, (i + 1) * 2000))
        .collect();
    assert_eq!(ranges(&report), expected);
    fs::remove_dir_all(dir)?;
    Ok(())
}
