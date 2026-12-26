//! Keep a jammed journal off the recording path, including `FFmpeg` and the
//! decoder's own stderr writes. Only the standalone service owns fd 2.
use rustix::fs::{Mode, OFlags, open};
use rustix::net::{SendFlags, send};
use rustix::stdio::dup2_stderr;
use std::fs::File;
use std::io::{self, Read};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

pub(super) fn capture(run: impl FnOnce(Arc<AtomicBool>) -> i32) -> io::Result<i32> {
    let lost = Arc::new(AtomicBool::new(false));
    let original = File::from(io::stderr().as_fd().try_clone_to_owned()?);
    let kind = original.metadata()?.file_type();
    if !kind.is_socket() && !kind.is_fifo() {
        return Ok(run(lost));
    }
    // A duplicated descriptor shares status flags with the caller. Reopen
    // pipes for a private nonblocking writer. Use per-send flags on sockets.
    let pipe = kind.is_fifo().then(|| {
        open(
            "/proc/self/fd/2",
            OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
    });
    let (mut reader, writer) = UnixStream::pair()?;
    let warning = Arc::clone(&lost);
    let drain = thread::Builder::new().spawn(move || -> io::Result<File> {
        let mut buf = [0; 4096];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => return Ok(original),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let sent = match &pipe {
                None => send(
                    &original,
                    &buf[..n],
                    SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
                ),
                Some(Ok(fd)) => rustix::io::write(fd, &buf[..n]),
                Some(Err(e)) => Err(*e),
            };
            if sent != Ok(n) {
                warning.store(true, Ordering::Relaxed);
            }
        }
    })?;
    dup2_stderr(&writer)?;
    let status = run(lost);
    // Wake the drain even if a descendant still holds a copy of fd 2.
    writer.shutdown(Shutdown::Write)?;
    let sink = drain
        .join()
        .map_err(|_| io::Error::other("journal thread failed"))??;
    dup2_stderr(sink)?;
    Ok(status)
}
