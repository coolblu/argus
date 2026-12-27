use super::{
    RECORDER, connect, coverage, readable, scratch, start, stop_with_buffered_input, video,
};
use rustix::process::{Pid, Signal, kill_process};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

fn detach(dir: &Path) -> io::Result<(PathBuf, PathBuf)> {
    assert!(stop_with_buffered_input(dir, &video("0")?)?);
    let report = coverage(dir, "0", "8000")?;
    let movie = dir.join(
        report
            .split_whitespace()
            .nth(1)
            .ok_or_else(|| io::Error::other("no movie"))?,
    );
    let name = movie
        .file_name()
        .ok_or_else(|| io::Error::other("no archive name"))?;
    let pending = dir
        .join(".capture-watch")
        .join(name)
        .with_extension("pending");
    fs::rename(&movie, &pending)?;
    Ok((movie, pending))
}

#[test]
fn recovery_relinks_the_last_copy_before_sealing() -> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("relink-missing")?;
    let (movie, pending) = detach(&dir)?;
    let bytes = fs::read(&pending)?;
    let inode = fs::metadata(&pending)?.ino();
    let recover = || Command::new(RECORDER).arg("recover").arg(&dir).output();
    let first = recover()?;
    assert!(first.status.success() && first.stdout.is_empty());
    assert!(movie.is_file() && !pending.exists());
    assert_eq!(fs::metadata(&movie)?.ino(), inode);
    assert!(fs::read(&movie)? == bytes);
    let expected = coverage(&dir, "0", "8000")?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    assert_eq!(
        db.execute("DELETE FROM fragments WHERE start90=540000", [])?,
        1
    );
    fs::rename(&movie, &pending)?;
    let partial = recover()?;
    assert!(partial.status.success());
    assert!(partial.stdout.ends_with(b" 6000 8000\n"));
    assert_eq!(coverage(&dir, "0", "8000")?, expected);
    assert!(fs::read(&movie)? == bytes && !pending.exists());
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn recovery_preserves_conflicting_archive_entries() -> io::Result<()> {
    let dir = scratch("relink-conflict")?;
    let (movie, pending) = detach(&dir)?;
    let bytes = fs::read(&pending)?;
    let recover = || Command::new(RECORDER).arg("recover").arg(&dir).output();
    fs::write(&movie, b"competing archive")?;
    assert!(!recover()?.status.success());
    assert_eq!(fs::read(&movie)?, b"competing archive");
    assert!(fs::read(&pending)? == bytes);
    fs::remove_file(&movie)?;
    symlink(&pending, &movie)?;
    assert!(!recover()?.status.success());
    assert_eq!(fs::read_link(&movie)?, pending);
    assert!(fs::read(&pending)? == bytes);
    fs::remove_dir_all(dir)
}

#[test]
fn live_seal_preserves_a_replaced_pending_name() -> io::Result<()> {
    let dir = scratch("seal-conflict")?;
    let input = video("0")?;
    let (mut worker, socket) = start(&dir, &["--archive-fragments", "30"])?;
    let mut stream = connect(&socket)?;
    stream.write_all(&input)?;
    readable(
        worker
            .0
            .stdout
            .as_ref()
            .ok_or_else(|| io::Error::other("no stdout"))?,
    )?;
    let pending = fs::read_dir(dir.join(".capture-watch"))?
        .next()
        .ok_or_else(|| io::Error::other("no pending file"))??
        .path();
    fs::rename(&pending, dir.join("saved"))?;
    fs::write(&pending, b"competing pending")?;
    kill_process(Pid::from_child(&worker.0), Signal::TERM)?;
    assert!(!worker.0.wait()?.success());
    assert_eq!(fs::read(&pending)?, b"competing pending");
    assert!(
        coverage(&dir, "0", "8000")?
            .lines()
            .last()
            .is_some_and(|s| s.ends_with(" 6000 8000"))
    );
    fs::remove_dir_all(dir)
}

#[test]
fn quarantine_does_not_overwrite_an_earlier_rejection() -> io::Result<()> {
    let dir = scratch("quarantine-conflict")?;
    let (movie, pending) = detach(&dir)?;
    fs::hard_link(&pending, &movie)?;
    let rejected = pending.with_extension("rejected");
    fs::write(&rejected, b"earlier rejection")?;
    let mut torn = fs::read(&pending)?;
    assert!(torn.pop().is_some());
    fs::write(&pending, &torn)?;
    let result = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
    assert!(!result.status.success());
    assert_eq!(fs::read(&rejected)?, b"earlier rejection");
    assert!(fs::read(&pending)? == torn);
    fs::remove_dir_all(dir)
}
