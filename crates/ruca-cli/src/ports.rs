use crate::print;
use crate::resolve_workspace;
use clap::{Args, Subcommand};
use ruca_workspace::Store;
use ruca_workspace::ports::{self, Listener};
use std::{collections::BTreeSet, io, net::SocketAddr, path::PathBuf};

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
    /// Stop the selected worktree listener (SIGTERM on Unix, TerminateProcess on Windows).
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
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
            local::run(store, &w.path, self.action, output)
        }
        #[cfg(windows)]
        match self.action {
            Action::Stop { pid, port } => stop(store, &w.path, pid, port, output),
            Action::List => print_list(output, &ports::list(store, &w.path, None)?),
            Action::Check { pid, port } => {
                let (addr, line) = ports::check(store, &w.path, pid, port, |path| {
                    Ok(resolve_workspace(store, path)?.1.path)
                })?;
                print_status(output, pid, addr, &line)
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn stop(
    store: &Store,
    root: &std::path::Path,
    pid: u32,
    port: u16,
    output: bool,
) -> io::Result<()> {
    let target = ports::StopTarget::open(pid)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(18);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let rows = runtime.block_on(ports::selected_listener(store, root, pid, port, deadline))?;
    let projects = store.list()?;
    let owned = rows.iter().any(|r| {
        r.cwd.starts_with(root) && r.cwd.ancestors().take_while(|p| *p != root).all(|p| {
            p.file_name().is_some_and(|name| !ruca_workspace::spelling::is_git(name))
                && !projects.iter().any(|project| project.path == p)
                && matches!(std::fs::symlink_metadata(p.join(".git")), Err(e) if e.kind() == io::ErrorKind::NotFound)
        })
    });
    if !owned || !target.active() || resolve_workspace(store, root)?.1.path != root {
        return Err(io::Error::other(
            "Listener no longer belongs to this worktree",
        ));
    }
    target.terminate()?;
    let signal = if cfg!(windows) {
        "TerminateProcess"
    } else {
        "SIGTERM"
    };
    print(
        output,
        "stop",
        &serde_json::json!({"pid":pid,"port":port,"signal":signal}),
        [format!(
            "Sent {signal} to PID {pid} listening on port {port}"
        )],
    )
}

fn print_list(output: bool, rows: &BTreeSet<Listener>) -> io::Result<()> {
    print(
        output,
        "listeners",
        rows,
        rows.iter()
            .map(|v| format!("{}:{} (PID {})", v.address, v.port, v.pid)),
    )
}

fn print_status(output: bool, pid: u32, addr: SocketAddr, line: &[u8]) -> io::Result<()> {
    let text = std::str::from_utf8(line).map_err(io::Error::other)?;
    let mut parts = text.split_ascii_whitespace();
    let code = parts
        .next()
        .filter(|s| matches!(*s, "HTTP/1.0" | "HTTP/1.1"))
        .and_then(|_| parts.next()?.parse::<u16>().ok())
        .filter(|n| (100..600).contains(n))
        .ok_or_else(|| io::Error::other("Listener did not return a valid HTTP status"))?;
    let value = serde_json::json!({"pid":pid,"address":addr,"status":code});
    print(output, "http", &value, [format!("{addr} HTTP {code}")])
}

#[cfg(unix)]
mod local {
    use super::*;

    use std::{
        net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
        path::Path,
        time::Duration,
    };
    use tokio::net::TcpStream;
    pub(super) fn run(store: &Store, root: &Path, action: Action, output: bool) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let rows = || ports::list(store, root, None);
        match action {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Action::Stop { pid, port } => stop(store, root, pid, port, output),
            Action::List => {
                let rows = rows()?;
                print_list(output, &rows)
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
                    let (socket, addr) = connected.ok_or_else(|| {
                        io::Error::other("Loopback listener did not accept a connection")
                    })?;
                    let line = ports::http_status_line(socket, addr).await?;
                    Ok::<_, io::Error>((addr, line))
                };
                let (addr, line) = runtime
                    .block_on(async {
                        tokio::time::timeout(Duration::from_secs(2), read_status).await
                    })
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::TimedOut, "Loopback HTTP probe timed out")
                    })??;
                print_status(output, pid, addr, &line)
            }
        }
    }
}

#[cfg(unix)]
pub fn processes(root: &std::path::Path, output: bool) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let processes = runtime.block_on(ports::processes(root))?;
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
