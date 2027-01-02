use super::{Connection, Offer, check_reply, rpc_request, text};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{io::ErrorKind, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::WebSocketStream;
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
    callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    follow_from(offer, route, terminal, retries, None, callback).await
}

/// In byte mode advance only after the caller has successfully received a contiguous page.
pub async fn follow_from(
    offer: Offer,
    route: Route<'_>,
    terminal: uuid::Uuid,
    retries: u8,
    after_byte: Option<u64>,
    callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    follow_selected(offer, route, terminal, retries, after_byte, None, callback).await
}

/// Resolve the original pane and subscribe on that same authenticated
/// connection. The host checks its pinned worker and journal on every page.
pub async fn recover_from(
    offer: Offer,
    route: Route<'_>,
    worktree_id: &str,
    terminal: uuid::Uuid,
    after_byte: Option<u64>,
    callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        !worktree_id.is_empty() && !terminal.is_nil(),
        "Choose the original worktree ID and terminal"
    );
    follow_selected(
        offer,
        route,
        terminal,
        0,
        after_byte,
        Some(Recovery {
            worktree_id,
            runtime: None,
        }),
        callback,
    )
    .await
}

/// Pin a screen follow to the runtime that issued the terminal list. This
/// variant requests byte positions and fresh screens on resize. It never
/// requests bytes that predate a clear or attempts a replay.
pub async fn recover_screen(
    offer: Offer,
    route: Route<'_>,
    worktree_id: &str,
    terminal: uuid::Uuid,
    runtime: &str,
    callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        !worktree_id.is_empty() && !terminal.is_nil() && !runtime.is_empty(),
        "Choose the original host, worktree and terminal"
    );
    follow_selected(
        offer,
        route,
        terminal,
        0,
        None,
        Some(Recovery {
            worktree_id,
            runtime: Some(runtime),
        }),
        callback,
    )
    .await
}

/// Opaque to the screen viewer. A new access link under a persistent
/// host identity requires a fresh selection from that host's list.
pub fn screen_binding(offer: &Offer) -> [u8; 32] {
    let mut key = ring::digest::Context::new(&ring::digest::SHA256);
    key.update(&offer.key);
    key.update(offer.endpoint.as_str().as_bytes());
    key.update(&[0]);
    key.update(offer.token.as_bytes());
    key.finish().as_ref().try_into().expect("SHA256 size")
}

#[derive(Clone, Copy)]
struct Recovery<'a> {
    worktree_id: &'a str,
    runtime: Option<&'a str>,
}

impl Recovery<'_> {
    fn check_runtime(self, reply: &Value) -> Result<()> {
        if let Some(runtime) = self.runtime {
            ensure!(
                reply["_meta"]["runtimeId"] == runtime,
                "Terminal runtime changed"
            );
        }
        Ok(())
    }
}

async fn follow_selected(
    offer: Offer,
    route: Route<'_>,
    terminal: uuid::Uuid,
    retries: u8,
    mut after_byte: Option<u64>,
    recovery: Option<Recovery<'_>>,
    mut callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        after_byte.is_none_or(|p| p <= i64::MAX as u64),
        "Invalid terminal byte offset"
    );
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
                result => {
                    stream(
                        result?,
                        terminal,
                        attempt,
                        &mut after_byte,
                        recovery,
                        &mut callback,
                    )
                    .await?
                }
            },
            Route::Ssh(alias) => {
                let connection = timeout(WAIT, super::ssh::connect(alias, offer.clone())).await??;
                stream(
                    connection,
                    terminal,
                    attempt,
                    &mut after_byte,
                    recovery,
                    &mut callback,
                )
                .await?
            }
            Route::Wsl(distro) => {
                let connection =
                    timeout(WAIT, super::wsl::connect(distro, offer.clone())).await??;
                stream(
                    connection,
                    terminal,
                    attempt,
                    &mut after_byte,
                    recovery,
                    &mut callback,
                )
                .await?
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

// A quiet terminal has no stream events. Check this particular socket,
// because a fresh permission query can still succeed after this one stalls.
// Only authenticated text can update the screen or extend its permission.
async fn screen_text<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    idle: Duration,
    wait: Duration,
) -> Result<String> {
    loop {
        if let Ok(frame) = timeout(idle, text(socket)).await {
            return frame;
        }
        let probe = uuid::Uuid::new_v4();
        let check = async {
            socket
                .send(Message::Ping(probe.as_bytes().to_vec().into()))
                .await?;
            loop {
                match socket.next().await.ok_or(SocketError::ConnectionClosed)?? {
                    Message::Pong(payload) if payload.as_ref() == probe.as_bytes() => {
                        return Ok::<_, anyhow::Error>(None);
                    }
                    Message::Ping(_) => socket.flush().await?,
                    Message::Pong(_) => (),
                    Message::Text(frame) => return Ok(Some(frame.to_string())),
                    _ => bail!("The terminal screen connection ended"),
                }
            }
        };
        if let Some(frame) = timeout(wait, check)
            .await
            .context("Terminal screen stopped responding")??
        {
            return Ok(frame);
        }
    }
}

async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    terminal: uuid::Uuid,
    attempt: u8,
    after_byte: &mut Option<u64>,
    recovery: Option<Recovery<'_>>,
    callback: &mut impl FnMut(Value) -> Result<()>,
) -> Result<StreamEnd> {
    if let Some(pin) = recovery {
        let worktree_id = pin.worktree_id;
        let request = super::RuntimeRequest::TerminalRecoverPane {
            worktree_id: worktree_id.to_owned(),
            terminal,
        };
        let reply = timeout(WAIT, connection.request(request)).await??;
        pin.check_runtime(&reply)?;
        callback(recovered(&reply, worktree_id, terminal)?)?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    let (method, params) = match *after_byte {
        Some(offset) => (
            "terminal.subscribeBytes",
            json!({"terminal":terminal,"afterByte":offset}),
        ),
        None if recovery.is_some_and(|pin| pin.runtime.is_some()) => (
            "terminal.subscribe",
            json!({"terminal":terminal,"capabilities":{"recoveryScreen":1}}),
        ),
        None => ("terminal.subscribe", json!({"terminal":terminal})),
    };
    let request = rpc_request(&id, method, &connection.token, Some(params));
    let frame = connection.channel.seal_text(&request.to_string())?;
    timeout(WAIT, connection.socket.send(Message::text(frame))).await??;
    let mut started = false;
    loop {
        let reply = if started && recovery.is_some_and(|pin| pin.runtime.is_some()) {
            screen_text(&mut connection.socket, Duration::from_secs(20), WAIT).await?
        } else if started {
            match text(&mut connection.socket).await {
                Err(error) if lost_stream(&error) => return Ok(StreamEnd::Disconnected(error)),
                result => result?,
            }
        } else {
            timeout(WAIT, text(&mut connection.socket))
                .await
                .context("Timed out waiting for terminal scrollback")??
        };
        let mut reply: Value = serde_json::from_str(&connection.channel.open_text(&reply)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
        if let Some(pin) = recovery {
            pin.check_runtime(&reply)?;
        }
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
        let next_offset = if let Some(offset) = *after_byte {
            match (started, kind) {
                (false, "cursor") if result["offset"].as_u64() == Some(offset) => None,
                (true, "bytes") => Some(decode_page(&result, offset)?.0),
                (true, "end") => None,
                _ => bail!("Unexpected event or cursor in terminal byte stream"),
            }
        } else {
            ensure!(
                started || kind == "scrollback" || end,
                "Missing initial terminal scrollback"
            );
            None
        };
        if !started && attempt > 0 && !end {
            result["reconnectAttempt"] = attempt.into();
        }
        callback(result)?;
        if let Some(next) = next_offset {
            *after_byte = Some(next);
        }
        if end {
            return Ok(StreamEnd::TerminalExited);
        }
        started = true;
    }
}

fn recovered(reply: &Value, worktree: &str, terminal: uuid::Uuid) -> Result<Value> {
    ensure!(
        reply["ok"] == true && reply.get("streaming").is_none(),
        "The host could not recover this pane. Check the original workspace, terminal and grant."
    );
    let pane = &reply["result"]["terminal"];
    let id = terminal.to_string();
    let live = match pane["state"].as_str() {
        Some("running") => true,
        Some("lost" | "exited" | "failed" | "stopped") => false,
        _ => bail!("Unrecognized terminal state"),
    };
    ensure!(
        ["handle", "incarnationId", "tabId", "leafId"]
            .iter()
            .all(|key| pane[*key] == id)
            && pane["worktreeId"] == worktree
            && pane["executionHostId"] == "local"
            && pane["connected"] == live
            && pane["writable"] == false
            && pane
                .get("ptyId")
                .is_some_and(|pty| if live { *pty == id } else { pty.is_null() }),
        "The host did not confirm the original read-only pane"
    );
    Ok(json!({"type":"pane","terminal":pane}))
}

/// Check a byte stream or negotiated screen delta against its exact
/// journal position. Return the next offset and the original PTY bytes.
pub fn decode_page(event: &Value, offset: u64) -> Result<(u64, Vec<u8>)> {
    ensure!(
        event["offset"].as_u64() == Some(offset),
        "Non-contiguous terminal byte stream"
    );
    let encoded = event["base64"].as_str().context("Missing terminal bytes")?;
    ensure!(
        encoded.len() <= 32_768usize.div_ceil(3) * 4,
        "Terminal byte page is too large"
    );
    let data = STANDARD
        .decode(encoded)
        .context("Invalid terminal byte encoding")?;
    ensure!(
        !data.is_empty() && data.len() <= 32_768,
        "Invalid terminal byte page size"
    );
    let next = offset
        .checked_add(data.len() as u64)
        .context("Terminal byte offset overflow")?;
    ensure!(
        event["nextOffset"].as_u64() == Some(next),
        "Terminal byte count mismatch"
    );
    Ok((next, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_quiet_screen_can_answer_probes_but_a_stalled_socket_expires() -> Result<()> {
        use tokio_tungstenite::tungstenite::protocol::Role;
        let (a, b) = tokio::io::duplex(2048);
        let mut client = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
        let mut host = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
        let quiet = async {
            for _ in 0..2 {
                assert!(matches!(host.next().await.unwrap()?, Message::Ping(_)));
                host.flush().await?;
            }
            host.send(Message::text("new screen")).await?;
            Ok::<_, anyhow::Error>(())
        };
        let (frame, sent) = timeout(WAIT, async {
            tokio::join!(screen_text(&mut client, Duration::ZERO, WAIT), quiet)
        })
        .await?;
        sent?;
        assert_eq!(frame?, "new screen");
        // Leave the other half open without servicing any more probes.
        let error = screen_text(&mut client, Duration::ZERO, Duration::ZERO)
            .await
            .unwrap_err();
        assert!(error.is::<tokio::time::error::Elapsed>());
        drop(host);
        Ok(())
    }

    #[test]
    fn desktop_screen_rejects_a_changed_runtime_or_link_under_the_same_key() {
        let runtime = Recovery {
            worktree_id: "repo::/work",
            runtime: Some("selected"),
        };
        assert!(
            runtime
                .check_runtime(&json!({"_meta":{"runtimeId":"selected"}}))
                .is_ok()
        );
        assert!(
            runtime
                .check_runtime(&json!({"_meta":{"runtimeId":"other"}}))
                .is_err()
        );
        assert!(runtime.check_runtime(&json!({})).is_err());
        let link = |token: &str| {
            let value = json!({"v":2,"scope":"runtime","endpoint":"ws://127.0.0.1:9999",
                "publicKeyB64":STANDARD.encode([1u8;32]),"deviceToken":token});
            Offer::read(STANDARD.encode(value.to_string()).as_bytes()).unwrap()
        };
        assert_ne!(screen_binding(&link("one")), screen_binding(&link("two")));
    }

    #[test]
    fn recovery_requires_the_confirmed_original_pane_before_subscribing() {
        let id = uuid::Uuid::new_v4();
        let worktree = "project::/work";
        let mut reply = json!({"ok":true,"result":{"terminal":{
            "handle":id,"tabId":id,"leafId":id,"incarnationId":id,
            "executionHostId":"local","worktreeId":worktree,
            "state":"running","connected":true,"ptyId":id,"writable":false
        }}});
        assert_eq!(recovered(&reply, worktree, id).unwrap()["type"], "pane");
        for key in [
            "handle",
            "tabId",
            "leafId",
            "incarnationId",
            "ptyId",
            "worktreeId",
            "executionHostId",
        ] {
            let mut other = reply.clone();
            other["result"]["terminal"][key] = json!(uuid::Uuid::new_v4());
            assert!(recovered(&other, worktree, id).is_err(), "{key}");
        }
        reply["result"]["terminal"]["state"] = json!("lost");
        assert!(recovered(&reply, worktree, id).is_err());
        reply["result"]["terminal"]["connected"] = json!(false);
        reply["result"]["terminal"]["ptyId"] = Value::Null;
        assert!(recovered(&reply, worktree, id).is_ok());
        reply["result"]["terminal"]["writable"] = json!(true);
        assert!(recovered(&reply, worktree, id).is_err());
    }

    #[test]
    fn raw_pages_require_exact_offsets_lengths_and_valid_binary_data() {
        let mut event =
            json!({"offset":7, "nextOffset":10,"base64":STANDARD.encode([0u8,0xff,0xfe])});
        assert_eq!(decode_page(&event, 7).unwrap(), (10, vec![0, 0xff, 0xfe]));
        assert!(decode_page(&event, 8).is_err());
        event["nextOffset"] = 11.into();
        assert!(decode_page(&event, 7).is_err());
        event["base64"] = json!("????");
        assert!(decode_page(&event, 7).is_err());
    }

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
