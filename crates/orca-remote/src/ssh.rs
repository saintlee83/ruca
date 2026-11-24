//! Direct v2 runtime requests carried by OpenSSH stdio forwarding.
pub mod browse;
use super::{
    Connection, Offer, RuntimeRequest,
    stdio_tunnel::{self, Tunnel},
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::time::Duration;
use tokio::process::Command;

fn plain_alias(alias: &str) -> bool {
    (1..=255).contains(&alias.len())
        && !alias.starts_with('-')
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

fn destination(input: &str) -> Option<(String, Option<u16>)> {
    if plain_alias(input) {
        return Some((input.to_owned(), None));
    }
    let authority = input.strip_prefix("ssh://")?;
    let raw = authority.strip_suffix('/').unwrap_or(authority);
    if raw.is_empty()
        || raw.len() > 512
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b"/%?#".contains(&b))
        || input.chars().any(char::is_control)
    {
        return None;
    }
    let u = url::Url::parse(input).ok()?;
    if u.password().is_some() || u.port() == Some(0) {
        return None;
    }
    let host = match u.host()? {
        url::Host::Domain(s) if plain_alias(s) && !s.contains('@') => s.to_owned(),
        url::Host::Ipv4(n) => n.to_string(),
        url::Host::Ipv6(n) => n.to_string(),
        _ => return None,
    };
    let user = u.username();
    if !user.is_empty() && (!plain_alias(user) || user.contains('@')) {
        return None;
    }
    Some((
        if user.is_empty() {
            host
        } else {
            format!("{user}@{host}")
        },
        u.port(),
    ))
}

/// Address saved for a registered target, before OpenSSH applies config aliases.
pub fn registered_address(input: &str) -> Option<(String, Option<u16>, String)> {
    let (destination, port) = destination(input)?;
    let (user, host) = destination.rsplit_once('@').unwrap_or(("", &destination));
    if host.is_empty() {
        return None;
    }
    Some((host.to_owned(), port, user.to_owned()))
}

pub fn valid_alias(input: &str) -> bool {
    destination(input).is_some()
}

fn command(input: &str) -> Result<(Command, String)> {
    let (alias, port) =
        destination(input).context("Expected an SSH alias, user@host, or ssh://user@host:port")?;
    let mut ssh = Command::new("ssh");
    if let Some(port) = port {
        ssh.arg("-p").arg(port.to_string());
    }
    ssh.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ForwardAgent=no",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
    ]);
    Ok((ssh, alias))
}

pub(crate) async fn connect(alias: &str, offer: Offer) -> Result<Connection<Tunnel>> {
    let (mut ssh, alias) = command(alias)?;
    let target = stdio_tunnel::loopback_target(&offer)?;
    ssh.args(["-W", &target, "--", &alias]);
    stdio_tunnel::open(
        ssh,
        offer,
        "OpenSSH client is required",
        "SSH forwarding failed; check the known host key, SSH access and runtime port",
    )
    .await
}

pub async fn inspect_via_ssh(
    alias: &str,
    offer: Offer,
    request: impl Into<RuntimeRequest>,
) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(20), async {
        connect(alias, offer).await?.request(request.into()).await
    })
    .await
    .context("SSH runtime query timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_aliases_and_explicit_ports_without_embedded_options() {
        assert_eq!(destination("lab"), Some(("lab".into(), None)));
        assert_eq!(
            destination("ssh://alice@[::1]:2202"),
            Some(("alice@::1".into(), Some(2202)))
        );
        assert_eq!(
            destination("ssh://git@example.org:2222/"),
            Some(("git@example.org".into(), Some(2222)))
        );
        for value in [
            "ssh://a:b@host",
            "ssh://-oPort=2",
            "ssh://host:0",
            "ssh://host/x",
            "ssh://host?a",
            "ssh://a%20b@host",
            "-oProxyCommand=bad",
        ] {
            assert!(!valid_alias(value), "{value}");
        }
    }
}
