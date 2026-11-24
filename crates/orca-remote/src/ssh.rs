//! Direct v2 runtime requests carried by OpenSSH stdio forwarding.
use super::{
    Connection, Offer, RuntimeRequest,
    stdio_tunnel::{self, Tunnel},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::time::Duration;
use tokio::process::Command;

pub fn valid_alias(alias: &str) -> bool {
    (1..=255).contains(&alias.len())
        && !alias.starts_with('-')
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

pub(crate) async fn connect(alias: &str, offer: Offer) -> Result<Connection<Tunnel>> {
    ensure!(
        valid_alias(alias),
        "Expected an OpenSSH configuration alias or user@host"
    );
    let target = stdio_tunnel::loopback_target(&offer)?;
    let mut ssh = Command::new("ssh");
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
        "-W",
        &target,
        "--",
        alias,
    ]);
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
