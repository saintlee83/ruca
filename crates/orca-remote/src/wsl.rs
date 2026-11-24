//! Windows-owner access to an installed runtime in a registered local WSL distribution.
use super::{Connection, Offer, RuntimeRequest, stdio_tunnel::Tunnel};
#[cfg(not(windows))]
use anyhow::bail;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;
#[cfg(any(windows, test))]
use {super::stdio_tunnel, std::path::Path, tokio::process::Command};

#[cfg(windows)]
mod windows;

#[derive(Serialize)]
pub struct Distribution {
    id: uuid::Uuid,
    name: String,
    version: Option<u32>,
}

pub fn distributions() -> Result<Vec<Distribution>> {
    #[cfg(windows)]
    {
        windows::registrations()
    }
    #[cfg(not(windows))]
    {
        bail!("Local WSL access requires Windows")
    }
}

/// Registered user distribution names on the host reporting its capabilities.
pub fn registered_names() -> Result<Vec<String>> {
    #[cfg(windows)]
    {
        Ok(distributions()?.into_iter().map(|row| row.name).collect())
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Whether the system WSL installation answers its status command.
pub fn is_available() -> Result<bool> {
    #[cfg(windows)]
    {
        windows::is_available()
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

#[cfg(any(windows, test))]
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.trim() == name
        && !name.starts_with('-')
        && !name.to_ascii_lowercase().starts_with("docker-desktop")
        && !name.contains(['/', '\\', ':', '"'])
        && !name.chars().any(char::is_control)
}

#[cfg(any(windows, test))]
async fn connect_registered(
    wsl: &Path,
    registrations: &[Distribution],
    distro: &str,
    offer: Offer,
) -> Result<Connection<Tunnel>> {
    ensure!(
        valid_name(distro),
        "Expected a registered WSL distribution name"
    );
    let mut matches = registrations
        .iter()
        .filter(|row| row.name.eq_ignore_ascii_case(distro));
    let selected = matches.next().context("Unknown WSL distribution")?;
    ensure!(matches.next().is_none(), "Ambiguous WSL distribution name");
    let target = stdio_tunnel::loopback_target(&offer)?;
    let mut command = Command::new(wsl);
    // Only wsl.exe's registered name and a checked numeric/localhost socket reach argv.
    // No login shell, guest PATH lookup, repository selector, or access link is involved.
    command
        .current_dir(wsl.parent().context("Invalid WSL executable location")?)
        .args([
            "--distribution",
            &selected.name,
            "--exec",
            "/usr/local/bin/ruca-remote",
            "wsl-stdio",
            &target,
        ]);
    stdio_tunnel::open(
        command,
        offer,
        "Could not launch the system WSL executable",
        "WSL forwarding failed; check the installed guest client and loopback runtime listener",
    )
    .await
}

pub(crate) async fn connect(distro: &str, offer: Offer) -> Result<Connection<Tunnel>> {
    #[cfg(windows)]
    {
        connect_registered(&windows::executable()?, &distributions()?, distro, offer).await
    }
    #[cfg(not(windows))]
    {
        let _ = (distro, offer);
        bail!("Local WSL access requires Windows")
    }
}

pub async fn inspect_via_wsl(
    distro: &str,
    offer: Offer,
    request: impl Into<RuntimeRequest>,
) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(20), async {
        connect(distro, offer).await?.request(request.into()).await
    })
    .await
    .context("WSL runtime request timed out")?
}

#[cfg(unix)]
pub async fn guest_stdio(target: &str) -> Result<()> {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let targets = if let Some(port) = target.strip_prefix("localhost:") {
        let port: u16 = port.parse().context("Invalid guest port")?;
        vec![
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ]
    } else {
        vec![
            target
                .parse::<SocketAddr>()
                .context("Expected a numeric guest loopback socket")?,
        ]
    };
    ensure!(
        targets
            .iter()
            .all(|a| a.ip().is_loopback() && a.port() != 0),
        "Expected a guest loopback socket with a nonzero port"
    );
    let mut socket = tokio::time::timeout(
        Duration::from_secs(8),
        TcpStream::connect(targets.as_slice()),
    )
    .await
    .context("Guest runtime connection timed out")??;
    let (mut rx, mut tx) = socket.split();
    // Use stdio for one connection. Closing Windows stdin half-closes the guest socket;
    // the runtime may still have a final reply to flush. A closed guest socket ends the bridge.
    const MAX: u64 = 512 * 1024 * 1024;
    let upload = async {
        let n = tokio::io::copy(&mut tokio::io::stdin().take(MAX), &mut tx).await?;
        ensure!(n < MAX, "WSL runtime input limit reached");
        tx.shutdown().await?;
        Ok::<(), anyhow::Error>(())
    };
    let download = async {
        let mut output = tokio::io::stdout();
        let n = tokio::io::copy(&mut (&mut rx).take(MAX), &mut output).await?;
        ensure!(n < MAX, "WSL runtime output limit reached");
        output.flush().await?;
        Ok::<(), anyhow::Error>(())
    };
    tokio::pin!(download);
    tokio::time::timeout(Duration::from_secs(3600), async {
        tokio::select! {
            done = upload => { done?; download.await }
            done = &mut download => done,
        }
    })
    .await
    .context("WSL runtime bridge expired")?
}

#[cfg(all(test, unix))]
mod tests;
