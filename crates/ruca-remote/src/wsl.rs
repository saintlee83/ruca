//! Windows-owner access to an installed runtime in a registered local WSL distribution.
use super::{Connection, Offer, RuntimeRequest, stdio_tunnel::Tunnel};
#[cfg(not(windows))]
use anyhow::bail;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
#[cfg(any(windows, test))]
use {super::stdio_tunnel, std::path::Path, tokio::process::Command};

#[cfg(any(windows, test))]
mod prepare;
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

pub struct BlockedDistro {
    pub name: String,
    pub reason: &'static str,
}

/// Inspect only the system's running list before touching a WSL UNC path.
pub fn distro_block(path: &std::path::Path) -> Option<BlockedDistro> {
    #[cfg(windows)]
    {
        let distro = ruca_workspace::wsl_unc_distro(path)?;
        let running = distro
            .to_str()
            .filter(|name| valid_name(name))
            .and_then(|name| windows::running(name).ok());
        let reason = match running {
            Some(true) => return None,
            Some(false) => "wsl-distro-stopped",
            None => "wsl-distro-unverifiable",
        };
        Some(BlockedDistro {
            name: distro.to_string_lossy().into_owned(),
            reason,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}
pub fn blocked_distro_for_path(path: &std::path::Path) -> Option<String> {
    distro_block(path).map(|blocked| blocked.name)
}

#[cfg(any(windows, test))]
fn running_list_contains(bytes: &[u8], distro: &str) -> Option<bool> {
    // Inbox wsl.exe writes UTF-16LE when redirected. Newer installations honor WSL_UTF8=1.
    let decoded = if bytes.starts_with(&[0xff, 0xfe]) || bytes.contains(&0) {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<_> = bytes
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        String::from_utf16(&units).ok()
    } else {
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    };
    decoded.map(|text| {
        text.trim_start_matches('\u{feff}')
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case(distro))
    })
}

#[test]
fn exact_wsl_running_name_in_either_encoding() {
    let names = "Ubuntu-Dev\r\nDebian\r\n";
    let wide: Vec<_> = format!("\u{feff}{names}")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    for bytes in [names.as_bytes(), &wide] {
        assert_eq!(running_list_contains(bytes, "ubuntu-dev"), Some(true));
        assert_eq!(running_list_contains(bytes, "Ubuntu"), Some(false));
    }
    assert_eq!(running_list_contains(&[0xd8, 0xff, 0], "Debian"), None);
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

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.trim() == name
        && !name.starts_with('-')
        && !name.to_ascii_lowercase().starts_with("docker-desktop")
        && !name.contains(['/', '\\', ':', '"'])
        && !name.chars().any(char::is_control)
}

#[cfg(any(windows, test))]
fn select<'a>(registrations: &'a [Distribution], distro: &str) -> Result<&'a Distribution> {
    ensure!(
        valid_name(distro),
        "Expected a registered WSL distribution name"
    );
    let mut matches = registrations
        .iter()
        .filter(|row| row.name.eq_ignore_ascii_case(distro));
    let selected = matches.next().context("Unknown WSL distribution")?;
    ensure!(matches.next().is_none(), "Ambiguous WSL distribution name");
    Ok(selected)
}

pub async fn prepare_guest(
    distro: &str,
    feed: &std::path::Path,
    key: &std::path::Path,
    update: bool,
) -> Result<Value> {
    #[cfg(windows)]
    {
        let rows = distributions()?;
        let selected = select(&rows, distro)?;
        prepare::install(
            &windows::executable()?,
            selected,
            &ruca_workspace::default_profile_dir()?,
            feed,
            key,
            update,
        )
        .await
    }
    #[cfg(not(windows))]
    {
        let _ = (distro, feed, key, update);
        bail!("Local WSL access requires Windows")
    }
}

#[cfg(all(test, unix))]
async fn connect_registered(
    wsl: &Path,
    registrations: &[Distribution],
    distro: &str,
    offer: Offer,
    profile: &Path,
) -> Result<Connection<Tunnel>> {
    connect_registered_with_group(wsl, registrations, distro, offer, profile, false).await
}

#[cfg(any(windows, test))]
async fn connect_registered_with_group(
    wsl: &Path,
    registrations: &[Distribution],
    distro: &str,
    offer: Offer,
    profile: &Path,
    interruptible: bool,
) -> Result<Connection<Tunnel>> {
    let selected = select(registrations, distro)?;
    let target = stdio_tunnel::loopback_target(&offer)?;
    let mut command = match prepare::bridge(wsl, selected, profile).await? {
        Some(verified) => verified,
        None => {
            let mut command = Command::new(wsl);
            command
                .current_dir(wsl.parent().context("Invalid WSL executable location")?)
                .args([
                    "--distribution",
                    &selected.name,
                    "--exec",
                    "/usr/local/bin/ruca-remote",
                ]);
            command
        }
    };
    command.args(["wsl-stdio", &target]);
    if interruptible {
        stdio_tunnel::own_process_group(&mut command);
    }
    stdio_tunnel::open(
        command,
        offer,
        false,
        "Could not launch the system WSL executable",
        "WSL forwarding failed; check the installed guest client and loopback runtime listener",
    )
    .await
}

pub(crate) async fn connect(distro: &str, offer: Offer) -> Result<Connection<Tunnel>> {
    connect_with_group(distro, offer, false).await
}

pub(crate) async fn connect_with_group(
    distro: &str,
    offer: Offer,
    interruptible: bool,
) -> Result<Connection<Tunnel>> {
    #[cfg(windows)]
    {
        connect_registered_with_group(
            &windows::executable()?,
            &distributions()?,
            distro,
            offer,
            &ruca_workspace::default_profile_dir()?,
            interruptible,
        )
        .await
    }
    #[cfg(not(windows))]
    {
        let _ = (distro, offer, interruptible);
        bail!("Local WSL access requires Windows")
    }
}

pub async fn inspect_via_wsl(
    distro: &str,
    offer: Offer,
    request: impl Into<RuntimeRequest>,
) -> Result<Value> {
    let request = request.into();
    tokio::time::timeout(request.query_timeout(20), async {
        connect(distro, offer).await?.request(request).await
    })
    .await
    .context("WSL runtime request timed out")?
}

#[cfg(unix)]
pub async fn guest_stdio(target: &str) -> Result<()> {
    use std::{
        net::{Ipv4Addr, Ipv6Addr, SocketAddr},
        time::Duration,
    };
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
