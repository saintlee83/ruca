use super::{Connection, Offer, check_reply, rpc_request, text};
use anyhow::{Context, Result, bail, ensure};
use futures_util::SinkExt;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

#[derive(Clone, Copy)]
pub enum Route<'a> {
    Direct,
    Ssh(&'a str),
    Wsl(&'a str),
}

/// Receive desktop JSON stream events until the terminal exits or the callback returns an error.
pub async fn follow(
    offer: Offer,
    route: Route<'_>,
    terminal: uuid::Uuid,
    callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let wait = Duration::from_secs(15);
    match route {
        Route::Direct => {
            stream(
                timeout(wait, Connection::open(offer, true)).await??,
                terminal,
                callback,
            )
            .await
        }
        Route::Ssh(alias) => {
            stream(
                timeout(wait, super::ssh::connect(alias, offer)).await??,
                terminal,
                callback,
            )
            .await
        }
        Route::Wsl(distro) => {
            stream(
                timeout(wait, super::wsl::connect(distro, offer)).await??,
                terminal,
                callback,
            )
            .await
        }
    }
}

async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    terminal: uuid::Uuid,
    mut callback: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    let request = rpc_request(
        &id,
        "terminal.subscribe",
        &connection.token,
        Some(json!({"terminal":terminal})),
    );
    let frame = connection.channel.seal_text(&request.to_string())?;
    timeout(
        Duration::from_secs(15),
        connection.socket.send(Message::text(frame)),
    )
    .await??;
    let mut started = false;
    loop {
        let read = text(&mut connection.socket);
        let frame = if started {
            read.await?
        } else {
            timeout(Duration::from_secs(15), read)
                .await
                .context("Timed out waiting for terminal scrollback")??
        };
        let mut reply: Value = serde_json::from_str(&connection.channel.open_text(&frame)?)?;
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
        let result = reply["result"].take();
        let end = result["type"] == "end";
        ensure!(
            started || result["type"] == "scrollback" || end,
            "Missing initial terminal scrollback"
        );
        callback(result)?;
        if end {
            return Ok(());
        }
        started = true;
    }
}
