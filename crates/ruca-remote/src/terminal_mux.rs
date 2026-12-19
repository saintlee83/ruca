//! Read several terminal streams on one pairing. The output callback must
//! succeed before this client returns credit for the delivered bytes.
use super::{Connection, Offer, Query, check_reply, terminal_follow::Route};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use ruca_transport::terminal::{self as wire, Frame};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(15);
pub async fn follow(
    offer: Offer,
    route: Route<'_>,
    terminals: &[Uuid],
    callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        (1..=4).contains(&terminals.len())
            && terminals.iter().collect::<BTreeSet<_>>().len() == terminals.len(),
        "Choose one to four different terminal IDs"
    );
    match route {
        Route::Direct => {
            stream(
                timeout(WAIT, Connection::open(offer, true)).await??,
                terminals,
                callback,
            )
            .await
        }
        Route::Ssh(alias) => {
            stream(
                timeout(WAIT, super::ssh::connect(alias, offer)).await??,
                terminals,
                callback,
            )
            .await
        }
        Route::Wsl(name) => {
            stream(
                timeout(WAIT, super::wsl::connect(name, offer)).await??,
                terminals,
                callback,
            )
            .await
        }
    }
}
async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    terminals: &[Uuid],
    mut callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let status = timeout(WAIT, connection.call(Query::Status.method(), None)).await??;
    ensure!(
        status["result"]["capabilities"]
            .as_array()
            .is_some_and(|v| v.iter().any(|c| c == wire::CAPABILITY)),
        "Host did not advertise binary terminal subscriptions"
    );
    let request = Uuid::new_v4();
    let ready = timeout(
        WAIT,
        connection.call_with_id("terminal.multiplex", Some(json!({})), request),
    )
    .await??;
    ensure!(
        ready["result"]["type"] == "ready",
        "The host rejected multiplexing"
    );
    let mut active = BTreeMap::new();
    let mut failed = false;
    for (index, &terminal) in terminals.iter().enumerate() {
        let stream = index as u32 + 1;
        let params = json!({"streamId":stream,"terminal":terminal,"capabilities":{"ackOutput":1}});
        send(&mut connection, wire::SUBSCRIBE, 0, params).await?;
        active.insert(stream, terminal);
    }
    let id = request.to_string();
    while !active.is_empty() {
        let message = timeout(Duration::from_secs(60), connection.socket.next())
            .await?
            .context("The terminal connection ended")??;
        match message {
            Message::Ping(_) => connection.socket.flush().await?,
            Message::Pong(_) => (),
            Message::Text(text) => {
                let reply: Value = serde_json::from_str(&connection.channel.open_text(&text)?)?;
                if reply["_keepalive"] == true {
                    continue;
                }
                check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
                let mut event = reply["result"].clone();
                let stream = event["streamId"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .context("Missing terminal stream ID")?;
                let terminal = active.get(&stream).context("Unknown terminal stream")?;
                ensure!(
                    event
                        .get("terminal")
                        .is_none_or(|s| s == &terminal.to_string()),
                    "The host changed a stream's terminal"
                );
                event["terminal"] = json!(terminal);
                if event["type"] == "end" {
                    active.remove(&stream);
                }
                callback(event)?;
            }
            Message::Binary(data) => {
                let plain = connection.channel.open_binary(&data)?;
                let f = Frame::decode(&plain)?;
                let terminal = active.get(&f.stream).context("Unknown terminal stream")?;
                let mut event = json!({"terminal":terminal,"streamId":f.stream,"seq":f.seq});
                match f.opcode {
                    wire::OUTPUT | wire::SNAPSHOT_CHUNK => {
                        event["type"] = json!(if f.opcode == wire::OUTPUT {
                            "output"
                        } else {
                            "snapshotChunk"
                        });
                        event["chunk"] = json!(std::str::from_utf8(f.payload)?);
                    }
                    wire::SNAPSHOT_START | wire::RESIZED => {
                        event["type"] = json!(if f.opcode == wire::RESIZED {
                            "resized"
                        } else {
                            "snapshotStart"
                        });
                        event["metadata"] = serde_json::from_slice(f.payload)?;
                    }
                    wire::SNAPSHOT_END => event["type"] = json!("snapshotEnd"),
                    wire::ERROR => {
                        event["type"] = json!("error");
                        event["message"] = json!(std::str::from_utf8(f.payload)?);
                        failed = true;
                    }
                    _ => bail!("Unexpected frame from the terminal host"),
                }
                callback(event)?;
                if f.opcode == wire::OUTPUT {
                    send(
                        &mut connection,
                        wire::ACK,
                        f.stream,
                        json!({"bytes":f.payload.len()}),
                    )
                    .await?;
                }
            }
            _ => bail!("The terminal connection closed before all streams ended"),
        }
    }
    ensure!(!failed, "One or more terminal subscriptions failed");
    Ok(())
}
async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    connection: &mut Connection<S>,
    opcode: u8,
    stream: u32,
    value: Value,
) -> Result<()> {
    let payload = serde_json::to_vec(&value)?;
    let bytes = Frame {
        opcode,
        stream,
        seq: 0,
        payload: &payload,
    }
    .encode()?;
    let frame = Message::Binary(connection.channel.seal_binary(&bytes)?.into());
    timeout(WAIT, connection.socket.send(frame)).await??;
    Ok(())
}
