#[cfg(any(target_os = "linux", target_os = "macos"))]
mod target;
#[cfg(unix)]
use crate::print;
use crate::resolve_workspace;
use clap::{Args, Subcommand};
use orca_workspace::Store;
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Options {
    #[arg(long, default_value = "active", global = true)]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// List local TCP listeners owned by this user whose process works in this checkout.
    List,
    /// Request a graceful shutdown of this user's selected worktree listener.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Stop {
        #[arg(long)]
        pid: u32,
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,
    },
    /// Read the HTTP status of one listed loopback development server.
    Check {
        #[arg(long)]
        pid: u32,
        #[arg(long)]
        port: u16,
    },
}
impl Options {
    pub fn run(self, store: &Store, output: bool) -> io::Result<()> {
        let (_, w) = resolve_workspace(store, &self.worktree)?;
        #[cfg(unix)]
        {
            local::run(&w.path, self.action, output)
        }
        #[cfg(not(unix))]
        {
            let _ = (w, self.action, output);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Workspace listener inspection requires Unix lsof",
            ))
        }
    }
}
#[cfg(unix)]
mod local {
    use super::*;
    use serde::Serialize;
    use std::{
        collections::{BTreeMap, BTreeSet},
        ffi::OsStr,
        net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
        os::unix::ffi::OsStrExt,
        path::Path,
        process::Stdio,
        time::Duration,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpStream,
    };

    #[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
    struct Listener {
        pid: u32,
        port: u16,
        address: String,
        cwd: PathBuf,
    }
    fn record(data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
        data.split(|&b| b == 0).filter_map(|f| {
            let f = f.strip_prefix(b"\n").unwrap_or(f);
            let (field, data) = f.split_first()?;
            Some((*field, data))
        })
    }
    async fn lsof(args: &[&str]) -> io::Result<Vec<u8>> {
        let mut child = tokio::process::Command::new("lsof")
            .args(["-w", "-nP", "-a"])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let pipe = child.stdout.take().expect("piped lsof output");
        let query = async {
            let mut data = Vec::new();
            pipe.take(8 * 1024 * 1024 + 1)
                .read_to_end(&mut data)
                .await?;
            if data.len() > 8 * 1024 * 1024 {
                return Err(io::Error::other("Listening process snapshot exceeds 8 MiB"));
            }
            let status = child.wait().await?;
            if !(status.success() || status.code() == Some(1) && data.is_empty()) {
                return Err(io::Error::other(format!("lsof failed with {status}")));
            }
            Ok(data)
        };
        tokio::time::timeout(Duration::from_secs(8), query)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lsof request timed out"))?
    }
    pub(super) async fn processes(root: &Path, uid: &str) -> io::Result<BTreeMap<u32, PathBuf>> {
        let dirs = lsof(&["-u", uid, "-d", "cwd", "-F0pn"]).await?;
        let mut cwd = BTreeMap::new();
        let mut current = None;
        for (field, v) in record(&dirs) {
            match field {
                b'p' => {
                    current = std::str::from_utf8(v)
                        .ok()
                        .and_then(|v| v.parse::<u32>().ok())
                }
                b'n' => {
                    if let Some(pid) = current {
                        let dir = Path::new(OsStr::from_bytes(v));
                        if dir.starts_with(root) {
                            cwd.insert(pid, dir.to_owned());
                        }
                    }
                }
                _ => (),
            }
        }
        Ok(cwd)
    }
    async fn list(root: &Path) -> io::Result<BTreeSet<Listener>> {
        let uid = unsafe { libc::getuid() }.to_string();
        let cwd = processes(root, &uid).await?;
        let pids: Vec<_> = cwd.keys().map(ToString::to_string).collect();
        let mut rows = BTreeSet::new();
        for group in pids.chunks(128) {
            let pids = group.join(",");
            let data = lsof(&["-p", &pids, "-u", &uid, "-iTCP", "-sTCP:LISTEN", "-F0pn"]).await?;
            let mut selected = None;
            for (field, v) in record(&data) {
                match field {
                    b'p' => {
                        selected = std::str::from_utf8(v)
                            .ok()
                            .and_then(|v| v.parse::<u32>().ok())
                    }
                    b'n' => {
                        if let Some((pid, dir)) =
                            selected.and_then(|p| cwd.get(&p).map(|dir| (p, dir)))
                            && let Some((host, port)) =
                                std::str::from_utf8(v).ok().and_then(|v| v.rsplit_once(':'))
                            && let Ok(port) = port.parse::<u16>()
                        {
                            rows.insert(Listener {
                                pid,
                                port,
                                address: host.trim_matches(['[', ']']).to_owned(),
                                cwd: dir.clone(),
                            });
                        }
                    }
                    _ => (),
                }
            }
        }
        Ok(rows)
    }
    pub(super) fn run(root: &Path, action: Action, output: bool) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let rows = || runtime.block_on(list(root));
        match action {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Action::Stop { pid, port } => {
                let mut target = target::pin(pid)?;
                if !rows()?.iter().any(|row| row.pid == pid && row.port == port) {
                    return Err(io::Error::other(
                        "Listener no longer belongs to this worktree",
                    ));
                }
                target.terminate()?;
                print(
                    output,
                    "stop",
                    &serde_json::json!({"pid":pid,"port":port,"signal":"SIGTERM"}),
                    [format!(
                        "Sent SIGTERM to PID {pid} listening on port {port}"
                    )],
                )
            }
            Action::List => {
                let rows = rows()?;
                print(
                    output,
                    "listeners",
                    &rows,
                    rows.iter()
                        .map(|v| format!("{}:{} (PID {})", v.address, v.port, v.pid)),
                )
            }
            Action::Check { pid, port } => {
                let rows = rows()?;
                let listener = rows
                    .iter()
                    .find(|l| l.pid == pid && l.port == port)
                    .ok_or_else(|| {
                        io::Error::other("Listener no longer belongs to this worktree")
                    })?;
                let ips: Vec<IpAddr> = match listener.address.as_str() {
                    "*" => vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()],
                    "::" => vec![Ipv6Addr::LOCALHOST.into()],
                    "0.0.0.0" => vec![Ipv4Addr::LOCALHOST.into()],
                    s => vec![
                        s.parse::<IpAddr>()
                            .ok()
                            .filter(IpAddr::is_loopback)
                            .ok_or_else(|| {
                                io::Error::other("HTTP checks require a loopback listener")
                            })?,
                    ],
                };
                let read_status = async {
                    let mut connected = None;
                    for ip in ips {
                        let addr = SocketAddr::new(ip, port);
                        if let Ok(socket) = TcpStream::connect(addr).await {
                            connected = Some((socket, addr));
                            break;
                        }
                    }
                    let (mut socket, addr) = connected.ok_or_else(|| {
                        io::Error::other("Loopback listener did not accept a connection")
                    })?;
                    socket
                        .write_all(
                            format!("HEAD / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
                                .as_bytes(),
                        )
                        .await?;
                    let mut line = Vec::new();
                    BufReader::new(socket.take(2048))
                        .read_until(b'\n', &mut line)
                        .await?;
                    if !line.ends_with(b"\n") {
                        return Err(io::Error::other("Missing or oversized HTTP status line"));
                    }
                    Ok((addr, line))
                };
                let (addr, line) = runtime
                    .block_on(async {
                        tokio::time::timeout(Duration::from_secs(2), read_status).await
                    })
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::TimedOut, "Loopback HTTP probe timed out")
                    })??;
                let text = std::str::from_utf8(&line).map_err(io::Error::other)?;
                let mut parts = text.split_ascii_whitespace();
                let code = parts
                    .next()
                    .filter(|s| matches!(*s, "HTTP/1.0" | "HTTP/1.1"))
                    .and_then(|_| parts.next()?.parse::<u16>().ok())
                    .filter(|n| (100..600).contains(n))
                    .ok_or_else(|| {
                        io::Error::other("Listener did not return a valid HTTP status")
                    })?;
                let value = serde_json::json!({"pid":pid,"address":addr,"status":code});
                print(output, "http", &value, [format!("{addr} HTTP {code}")])
            }
        }
    }
}

#[cfg(unix)]
pub fn processes(root: &std::path::Path, output: bool) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let uid = unsafe { libc::getuid() }.to_string();
    let processes = runtime.block_on(local::processes(root, &uid))?;
    let rows: Vec<_> = processes
        .iter()
        .map(|(pid, cwd)| serde_json::json!({"pid":pid,"cwd":cwd.to_string_lossy()}))
        .collect();
    print(
        output,
        "processes",
        &rows,
        processes
            .iter()
            .map(|(pid, cwd)| format!("{pid} {}", cwd.display())),
    )
}
#[cfg(not(unix))]
pub fn processes(_: &std::path::Path, _: bool) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Workspace process inspection requires Unix lsof",
    ))
}
