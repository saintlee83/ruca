//! Local OS listener observations for the account running the process.
use crate::Store;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod connection;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use connection::PinnedProcess;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod stop;
#[cfg(target_os = "macos")]
pub use connection::audit_token;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use stop::StopTarget;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::processes;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::check;

#[derive(Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Listener {
    pub pid: u32,
    pub port: u16,
    pub address: String,
    pub cwd: PathBuf,
}

pub fn list(
    store: &Store,
    root: &Path,
    deadline: Option<std::time::Instant>,
) -> io::Result<BTreeSet<Listener>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(observe(store, root, None, deadline))
}

pub async fn selected_listener(
    store: &Store,
    root: &Path,
    pid: u32,
    port: u16,
    deadline: std::time::Instant,
) -> io::Result<BTreeSet<Listener>> {
    observe(store, root, Some((pid, port)), Some(deadline)).await
}

async fn observe(
    store: &Store,
    root: &Path,
    selected: Option<(u32, u16)>,
    deadline: Option<std::time::Instant>,
) -> io::Result<BTreeSet<Listener>> {
    #[cfg(unix)]
    {
        let _ = store;
        if let Some(deadline) = deadline {
            tokio::time::timeout_at(deadline.into(), unix::list(root, selected))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "Listener snapshot timed out")
                })?
        } else {
            unix::list(root, selected).await
        }
    }
    #[cfg(windows)]
    {
        let _ = deadline;
        windows::list(store, root, selected)
    }
}

pub async fn http_status_line(
    mut socket: tokio::net::TcpStream,
    addr: SocketAddr,
) -> io::Result<Vec<u8>> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    socket
        .write_all(
            format!("HEAD / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await?;
    let mut line = Vec::new();
    BufReader::new(socket.take(2048))
        .read_until(b'\n', &mut line)
        .await?;
    if !line.ends_with(b"\n") {
        return Err(io::Error::other("Missing or oversized HTTP status line"));
    }
    Ok(line)
}
