//! Direct v2 read requests carried by OpenSSH stdio forwarding.
use super::{Connection, Offer, RuntimeRequest, config};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io,
    net::IpAddr,
    pin::Pin,
    process::Stdio,
    task::{Context as Task, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    process::{Child, ChildStdin, ChildStdout, Command},
};
use tokio_tungstenite::client_async_with_config;

struct Tunnel {
    _child: Child,
    input: ChildStdin,
    output: ChildStdout,
}
impl AsyncRead for Tunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        ctx: &mut Task<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.output).poll_read(ctx, buf)
    }
}
impl AsyncWrite for Tunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        ctx: &mut Task<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.input).poll_write(ctx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, ctx: &mut Task<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.input).poll_flush(ctx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, ctx: &mut Task<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.input).poll_shutdown(ctx)
    }
}

pub fn valid_alias(alias: &str) -> bool {
    (1..=255).contains(&alias.len())
        && !alias.starts_with('-')
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

pub async fn inspect_via_ssh(
    alias: &str,
    offer: Offer,
    request: impl Into<RuntimeRequest>,
) -> Result<Value> {
    ensure!(
        valid_alias(alias),
        "Expected an OpenSSH configuration alias or user@host"
    );
    let name = offer.endpoint.host_str().context("Missing paired host")?;
    ensure!(
        offer.endpoint.scheme() == "ws"
            && (name == "localhost"
                || name
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())),
        "Use a direct ws:// loopback link issued by the SSH host"
    );
    let target = format!(
        "{}:{}",
        name,
        offer
            .endpoint
            .port_or_known_default()
            .context("Missing port")?
    );
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut child = Command::new("ssh")
            .kill_on_drop(true)
            .args([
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
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("OpenSSH client is required")?;
        let stream = Tunnel {
            input: child.stdin.take().unwrap(),
            output: child.stdout.take().unwrap(),
            _child: child,
        };
        let (socket, _) = client_async_with_config(offer.endpoint.as_str(), stream, Some(config()))
            .await
            .context(
                "SSH forwarding failed; check the known host key, SSH access and runtime port",
            )?;
        let mut conn = Connection::handshake(socket, offer, true).await?;
        conn.request(request.into()).await
    })
    .await
    .context("SSH runtime query timed out")?
}
