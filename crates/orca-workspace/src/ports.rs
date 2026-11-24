//! Local OS listener observations for the account running the process.
use crate::Store;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
};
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
    #[cfg(unix)]
    {
        let _ = store;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                if let Some(deadline) = deadline {
                    tokio::time::timeout_at(deadline.into(), unix::list(root))
                        .await
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::TimedOut, "Listener snapshot timed out")
                        })?
                } else {
                    unix::list(root).await
                }
            })
    }
    #[cfg(windows)]
    {
        let _ = deadline;
        windows::list(store, root)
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
