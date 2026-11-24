use super::{Connection, Offer, check_reply, rpc_request, text};
use anyhow::{Context, Result, bail, ensure};
use futures_util::SinkExt;
use serde_json::{Value, json};
use std::{io::ErrorKind, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::{Error as SocketError, Message, error::ProtocolError};

const WAIT: Duration = Duration::from_secs(15);
pub const MAX_RECONNECTS: u8 = 8;

#[derive(Clone, Copy)]
pub enum Route<'a> {
    Direct,
    Ssh(&'a str),
    Wsl(&'a str),
}

/// Receive desktop JSON stream events on one authenticated connection.
pub async fn follow(
    offer: Offer,
    route: Route<'_>,
    terminal: uuid::Uuid,
    callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    follow_with_reconnect(offer, route, terminal, 0, callback).await
}

fn network_error(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::NotConnected
            | ErrorKind::TimedOut
            | ErrorKind::ConnectionAborted
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown
    )
}

fn lost_stream(error: &anyhow::Error) -> bool {
    match error.downcast_ref::<SocketError>() {
        Some(
            SocketError::ConnectionClosed
            | SocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake),
        ) => true,
        Some(SocketError::Io(e)) => network_error(e.kind()),
        _ => false,
    }
}

enum StreamEnd {
    TerminalExited,
    Disconnected(anyhow::Error),
}

/// Resubscribe with the original credentials after an established subscription loses its transport.
pub async fn follow_with_reconnect(
    offer: Offer,
    route: Route<'_>,
    terminal: uuid::Uuid,
    retries: u8,
    mut callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        retries <= MAX_RECONNECTS,
        "Choose at most {MAX_RECONNECTS} reconnect attempts"
    );
    let mut attempt = 0;
    loop {
        let end = match route {
            Route::Direct => match timeout(WAIT, Connection::open(offer.clone(), true)).await? {
                Err(e)
                    if attempt > 0
                        && e.downcast_ref::<std::io::Error>()
                            .is_some_and(|io| network_error(io.kind())) =>
                {
                    StreamEnd::Disconnected(e)
                }
                result => stream(result?, terminal, attempt, &mut callback).await?,
            },
            Route::Ssh(alias) => {
                let connection = timeout(WAIT, super::ssh::connect(alias, offer.clone())).await??;
                stream(connection, terminal, attempt, &mut callback).await?
            }
            Route::Wsl(distro) => {
                let connection =
                    timeout(WAIT, super::wsl::connect(distro, offer.clone())).await??;
                stream(connection, terminal, attempt, &mut callback).await?
            }
        };
        let StreamEnd::Disconnected(error) = end else {
            return Ok(());
        };
        if attempt >= retries {
            return Err(error);
        }
        sleep(Duration::from_millis(250 << attempt.min(3))).await;
        attempt += 1;
    }
}

async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    terminal: uuid::Uuid,
    attempt: u8,
    callback: &mut impl FnMut(Value) -> Result<()>,
) -> Result<StreamEnd> {
    let id = uuid::Uuid::new_v4().to_string();
    let request = rpc_request(
        &id,
        "terminal.subscribe",
        &connection.token,
        Some(json!({"terminal":terminal})),
    );
    let frame = connection.channel.seal_text(&request.to_string())?;
    timeout(WAIT, connection.socket.send(Message::text(frame))).await??;
    let mut started = false;
    loop {
        let read = text(&mut connection.socket);
        let reply = if started {
            match read.await {
                Err(error) if lost_stream(&error) => return Ok(StreamEnd::Disconnected(error)),
                result => result?,
            }
        } else {
            timeout(WAIT, read)
                .await
                .context("Timed out waiting for terminal scrollback")??
        };
        let mut reply: Value = serde_json::from_str(&connection.channel.open_text(&reply)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
        if reply["ok"] != true {
            bail!(
                "{}: {}",
                reply["error"]["code"].as_str().unwrap_or("stream_error"),
                reply["error"]["message"]
                    .as_str()
                    .unwrap_or("Terminal stream failed")
            );
        }
        ensure!(
            reply["streaming"] == true,
            "Expected a terminal stream frame"
        );
        let mut result = reply["result"].take();
        let kind = result["type"]
            .as_str()
            .filter(|kind| !kind.is_empty())
            .context("Missing terminal event type")?;
        let end = kind == "end";
        ensure!(
            started || kind == "scrollback" || end,
            "Missing initial terminal scrollback"
        );
        if !started && attempt > 0 && !end {
            result["reconnectAttempt"] = attempt.into();
        }
        callback(result)?;
        if end {
            return Ok(StreamEnd::TerminalExited);
        }
        started = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_transport_resets_and_network_io_trigger_resubscription() {
        for error in [
            SocketError::ConnectionClosed,
            SocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake),
            SocketError::Io(std::io::Error::from(ErrorKind::ConnectionReset)),
        ] {
            assert!(lost_stream(&error.into()));
        }
        for error in [
            SocketError::Protocol(ProtocolError::InvalidOpcode(15)),
            SocketError::Io(std::io::Error::from(ErrorKind::InvalidData)),
            SocketError::Io(std::io::Error::from(ErrorKind::PermissionDenied)),
        ] {
            assert!(!lost_stream(&error.into()));
        }
    }
}
