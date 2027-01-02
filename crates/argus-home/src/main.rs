#![doc = include_str!("../../../docs/home.md")]

mod access;
mod camera;
mod fault;
mod library;
mod media;
mod motion;
mod motion_grid;
mod observe;
mod outbound;
mod push;
mod site;
mod verify;

use std::sync::Arc;
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};
use tokio::net::{TcpListener, UnixListener};

fn socket(root: &Path) -> io::Result<UnixListener> {
    let path = root.join("argus.sock");
    if path.try_exists()? || path.is_symlink() {
        let meta = path.symlink_metadata()?;
        if !meta.file_type().is_socket()
            || meta.uid() != rustix::process::getuid().as_raw()
            || meta.nlink() != 1
        {
            return Err(io::Error::other("unexpected socket path"));
        }
        let previous = std::os::unix::net::UnixStream::connect(&path);
        if !matches!(previous,Err(ref e) if e.kind()==io::ErrorKind::ConnectionRefused) {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "previous service still listening",
            ));
        }
        let now = path.symlink_metadata()?;
        if now.ino() != meta.ino() || now.dev() != meta.dev() {
            return Err(io::Error::other("socket changed during startup"));
        }
        fs::remove_file(&path)?;
    }
    let previous = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o177));
    let listener = UnixListener::bind(&path);
    rustix::process::umask(previous);
    listener
}

async fn signal() {
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            result=tokio::signal::ctrl_c()=>if result.is_err(){eprintln!("signal handler unavailable");},
            _=term.recv()=>{}
        }
    }
}

async fn until_shutdown(service: Arc<site::Service>, plan: library::storage::drives::Restore) {
    let quit = signal();
    let plan = Arc::new(plan);
    let restore = service.restore(&plan);
    tokio::pin!(quit, restore);
    tokio::select! {
        () = &mut quit => {
            if let Err(reason) = plan.stop() {
                observe::incident("drive_reopen", reason.0, None);
            }
            restore.await;
        }
        () = &mut restore => quit.await,
    }
    service.stop_all();
}

#[tokio::main(worker_threads = 3)]
async fn main() -> io::Result<()> {
    let root = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or_else(|| io::Error::other("expected a private Argus directory"))?,
    );
    let service = Arc::new(site::Service::open(&root)?);
    let routes =
        site::routes(service.clone()).into_make_service_with_connect_info::<access::Peer>();
    if let Some(addr) = service.access.address {
        let listener = TcpListener::bind(addr).await?;
        let stop = until_shutdown(service.clone(), service.begin()?);
        observe::launch(&service, &root);
        axum::serve(listener, routes)
            .with_graceful_shutdown(stop)
            .await?;
    } else {
        let listener = socket(&root)?;
        let stop = until_shutdown(service.clone(), service.begin()?);
        observe::launch(&service, &root);
        axum::serve(listener, routes)
            .with_graceful_shutdown(stop)
            .await?;
    }
    service.stop_all();
    service.drain().await.map_err(|e| io::Error::other(e.0))
}
