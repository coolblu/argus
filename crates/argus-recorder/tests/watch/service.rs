use super::{RECORDER, Worker, connect, coverage, readable, scratch, success, video};
use rustix::process::{Pid, Signal, kill_process};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::{
    fs::{PermissionsExt, symlink},
    net::UnixListener,
};
use std::path::Path;
use std::process::{ChildStderr, Command, Stdio};

const CONFIG: &str = "volume_id=test-disk\nreserve_mib=1\nmax_used_mib=1000000000\n";

fn serve(root: &Path, id: &str) -> Command {
    let mut cmd = Command::new(RECORDER);
    cmd.args(["serve", id])
        .arg(root.join("settings"))
        .arg(root.join("video"))
        .arg(root.join("run"));
    cmd
}

fn prepare(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root.join("video/front"))?;
    fs::create_dir_all(root.join("run/front"))?;
    fs::set_permissions(root.join("run/front"), fs::Permissions::from_mode(0o700))?;
    fs::write(root.join("video/.argus-volume"), "test-disk\n")?;
    fs::write(root.join("settings"), CONFIG)
}

fn rejected(root: &Path, id: &str, code: i32) -> io::Result<String> {
    let mut worker = Worker(serve(root, id).stderr(Stdio::piped()).spawn()?);
    let stderr = worker
        .0
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("no diagnostics"))?;
    readable(&stderr)?;
    let mut error = String::new();
    BufReader::new(stderr).read_line(&mut error)?;
    assert!(
        error.starts_with(if code == 78 {
            "event=invalid_config"
        } else {
            "Error:"
        }),
        "{id}: {error}"
    );
    assert_eq!(worker.0.wait()?.code(), Some(code));
    Ok(error)
}

fn await_event(reader: &mut BufReader<ChildStderr>, event: &str) -> io::Result<()> {
    let mut log = String::new();
    while !log.contains(event) && log.lines().count() < 12 {
        if reader.buffer().is_empty() {
            readable(reader.get_ref())?;
        }
        assert_ne!(reader.read_line(&mut log)?, 0, "{log}");
    }
    assert!(log.contains(event), "{log}");
    Ok(())
}

#[test]
fn configuration_and_volume_errors_fail_before_opening_the_archive() -> io::Result<()> {
    let root = scratch("config")?;
    prepare(&root)?;
    let check = || {
        Command::new(RECORDER)
            .arg("check-config")
            .arg(root.join("settings"))
            .output()
    };
    success(check()?);
    for invalid in [
        CONFIG.replace("reserve_mib=1", "reserve_mib=0"),
        CONFIG.replace("test-disk", ""),
        CONFIG.replace("max_used_mib", "max_used_mb"),
        CONFIG.replace("1000000000", "18446744073709551615"),
        format!("{CONFIG}reserve_mib=500\n"),
        format!("{CONFIG}idle_ms=0\n"),
        format!("{CONFIG}archive_fragments=0\n"),
        format!("{CONFIG}source_clock=private-value\n"),
        format!("{CONFIG}source_clock=media\nsource_clock=unix_ms\n"),
        format!("{CONFIG}arbitrary=private-value\n"),
    ] {
        fs::write(root.join("settings"), invalid)?;
        let output = check()?;
        assert_eq!(output.status.code(), Some(78));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-value"));
    }
    fs::write(
        root.join("settings"),
        [CONFIG.as_bytes(), b"#\xff\n"].concat(),
    )?;
    assert_eq!(check()?.status.code(), Some(78));
    fs::write(root.join("settings"), CONFIG)?;
    for id in [".", "../front", "/tmp", "front/../front", "UPPER", "-front"] {
        rejected(&root, id, 78)?;
    }
    symlink(root.join("video/front"), root.join("video/back"))?;
    fs::create_dir(root.join("run/back"))?;
    fs::set_permissions(root.join("run/back"), fs::Permissions::from_mode(0o700))?;
    rejected(&root, "back", 78)?;
    fs::write(root.join("video/.argus-volume"), "different-disk\n")?;
    assert!(rejected(&root, "front", 78)?.contains("volume"));
    fs::write(root.join("video/.argus-volume"), b"test-disk\xff")?;
    rejected(&root, "front", 78)?;
    fs::remove_file(root.join("video/.argus-volume"))?;
    rejected(&root, "front", 1)?;
    assert_eq!(fs::read_dir(root.join("video/front"))?.count(), 0);
    fs::remove_dir_all(root)
}

fn status(root: &Path, ready: bool) -> io::Result<String> {
    let output = Command::new(RECORDER)
        .arg("health")
        .arg(root.join("run/front"))
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(if ready { 0 } else { 3 }),
        "{output:?}"
    );
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

#[test]
fn restored_links_cannot_redirect_the_index_or_stage_outside_the_volume() -> io::Result<()> {
    let root = scratch("redirect")?;
    prepare(&root)?;
    let dir = root.join("video/front");
    let run = root.join("run/front");
    for relative in [
        "archive",
        ".capture-watch",
        "archive/index.sqlite",
        "archive/index.sqlite-wal",
        "archive/index.sqlite-shm",
        "archive/index.sqlite-journal",
    ] {
        let path = dir.join(relative);
        if relative.starts_with("archive/") {
            fs::create_dir_all(dir.join("archive"))?;
            symlink(run.join("transient.db"), &path)?;
        } else {
            symlink(&run, &path)?;
        }
        rejected(&root, "front", 78)?;
        assert_eq!(fs::read_dir(&run)?.count(), 0);
        fs::remove_file(path)?;
    }
    fs::write(run.join("transient.db"), b"keep")?;
    fs::hard_link(run.join("transient.db"), dir.join("archive/index.sqlite"))?;
    rejected(&root, "front", 78)?;
    assert_eq!(fs::read(run.join("transient.db"))?, b"keep");
    fs::remove_dir_all(root)
}

#[test]
fn readiness_is_scoped_to_verified_video_from_this_connection() -> io::Result<()> {
    let root = scratch("service")?;
    prepare(&root)?;
    let input = video("1")?;
    let socket = UnixListener::bind(root.join("run/front/source.sock"))?;
    let mut worker = Worker(
        serve(&root, "front")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let mut events = BufReader::new(
        worker
            .0
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("no diagnostics"))?,
    );
    let mut stream = connect(&socket)?;
    await_event(&mut events, "state=idle")?;
    let initial = status(&root, false)?;
    assert!(
        initial.contains("state=idle") && initial.contains("verified=0 "),
        "{initial}"
    );
    stream.write_all(&input)?;
    readable(
        worker
            .0
            .stdout
            .as_ref()
            .ok_or_else(|| io::Error::other("no pipe"))?,
    )?;
    let active = status(&root, true)?;
    assert!(
        active.contains("state=recording") && !active.contains("verified=0 "),
        "{active}"
    );
    assert!(coverage(&root.join("video/front"), "1000", "2000")?.starts_with("fragment "));
    drop(stream);
    let _next = connect(&socket)?;
    await_event(&mut events, "state=idle")?;
    let idle = status(&root, false)?;
    assert!(idle.contains("state=idle"), "{idle}");
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert!(!root.join("run/front/health.sock").exists());
    let report = coverage(&root.join("video/front"), "0", "10000")?;
    assert_eq!(report.matches("fragment ").count(), 4);
    assert!(report.contains("unknown 0..1000 ms\nunknown 9000..10000 ms\n"));
    fs::remove_dir_all(root)
}

#[test]
fn shared_volume_budget_blocks_new_recording_and_preserves_existing_files() -> io::Result<()> {
    let root = scratch("budget")?;
    prepare(&root)?;
    fs::write(root.join("settings"), CONFIG.replace("1000000000", "1"))?;
    let prior = root.join("video/front/important.mp4");
    fs::write(&prior, vec![0x42; 2 << 20])?;
    let socket = UnixListener::bind(root.join("run/front/source.sock"))?;
    let mut worker = Worker(serve(&root, "front").stderr(Stdio::piped()).spawn()?);
    let stderr = worker
        .0
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("no log"))?;
    readable(&stderr)?;
    assert!(status(&root, false)?.contains("state=pressure"));
    assert!(
        !root.join("video/front/archive/index.sqlite").exists(),
        "a blocked first start wrote an index despite a full budget"
    );
    socket.set_nonblocking(true)?;
    assert!(matches!(socket.accept(), Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    assert_eq!(fs::read(prior)?, vec![0x42; 2 << 20]);
    fs::remove_dir_all(root)
}

#[test]
fn a_full_source_backlog_cannot_trap_the_supervisor_in_connect() -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let root = scratch("backlog")?;
    prepare(&root)?;
    let path = root.join("run/front/source.sock");
    let socket = UnixListener::bind(&path)?;
    rustix::net::listen(&socket, 0)?;
    let _queued = std::os::unix::net::UnixStream::connect(&path)?;
    let mut worker = Worker(serve(&root, "front").stderr(Stdio::piped()).spawn()?);
    let stderr = worker
        .0
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("no log"))?;
    let deadline = Timespec {
        tv_sec: 4,
        tv_nsec: 0,
    };
    assert_eq!(
        poll(&mut [PollFd::new(&stderr, PollFlags::IN)], Some(&deadline))?,
        1,
        "a full accept queue prevented retry"
    );
    assert!(status(&root, false)?.contains("state=waiting"));
    drop(connect(&socket)?);
    let _recovered = connect(&socket)?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(worker.0.wait()?.success());
    fs::remove_dir_all(root)
}
