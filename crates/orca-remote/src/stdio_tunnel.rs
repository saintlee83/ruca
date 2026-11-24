//! One encrypted runtime connection over a child process's stdin and stdout.
use super::{Connection, Offer, config};
use anyhow::{Context, Result, ensure};
use std::{
    io,
    net::IpAddr,
    pin::Pin,
    process::Stdio,
    task::{Context as Task, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    process::{Child, ChildStdin, ChildStdout, Command},
};
use tokio_tungstenite::client_async_with_config;

pub(crate) struct Tunnel {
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

pub(crate) fn loopback_target(offer: &Offer) -> Result<String> {
    let name = offer.endpoint.host_str().context("Missing paired host")?;
    ensure!(
        offer.endpoint.scheme() == "ws"
            && (name == "localhost"
                || name
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())),
        "Use a direct ws:// loopback link issued by the selected host"
    );
    Ok(format!(
        "{}:{}",
        name,
        offer
            .endpoint
            .port_or_known_default()
            .context("Missing port")?
    ))
}

pub(crate) async fn open(
    mut command: Command,
    offer: Offer,
    launch_error: &'static str,
    forward_error: &'static str,
) -> Result<Connection<Tunnel>> {
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context(launch_error)?;
    let stream = Tunnel {
        input: child.stdin.take().context("Missing child input")?,
        output: child.stdout.take().context("Missing child output")?,
        _child: child,
    };
    let (socket, _) = client_async_with_config(offer.endpoint.as_str(), stream, Some(config()))
        .await
        .context(forward_error)?;
    Connection::handshake(socket, offer, true).await
}
