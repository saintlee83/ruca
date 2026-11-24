//! Query aggregate Codex usage. A release can only cancel a consumer on the socket that read it.
use super::{Connection, Offer, check_reply, send_rpc, terminal_follow::Route, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Duration, Instant, timeout, timeout_at},
};
use uuid::Uuid;

pub async fn read(offer: Offer, route: Route<'_>, consumer: &str) -> Result<Value> {
    ensure!(
        offer.paired_device_id.is_none(),
        "History usage requires a runtime pairing"
    );
    ensure!(
        !consumer.is_empty() && consumer.encode_utf16().count() <= 128,
        "Consumer ID must contain 1 to 128 UTF-16 code units"
    );
    let wait = Duration::from_secs(15);
    match route {
        Route::Direct => {
            read_on(
                timeout(wait, Connection::open(offer, true)).await??,
                consumer,
            )
            .await
        }
        Route::Ssh(alias) => {
            read_on(
                timeout(wait, super::ssh::connect(alias, offer)).await??,
                consumer,
            )
            .await
        }
        Route::Wsl(distro) => {
            read_on(
                timeout(wait, super::wsl::connect(distro, offer)).await??,
                consumer,
            )
            .await
        }
    }
}

async fn read_on<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    consumer: &str,
) -> Result<Value> {
    let read = Uuid::new_v4().to_string();
    let release = Uuid::new_v4().to_string();
    let params = json!({"consumerId":consumer});
    send_rpc(
        &mut connection,
        &read,
        "workspaceCleanup.codexHistoryDiskUsage",
        params.clone(),
    )
    .await?;
    let mut deadline = Instant::now() + Duration::from_secs(75);
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let mut released = false;
    loop {
        let frame = tokio::select! {
            frame = timeout_at(deadline,text(&mut connection.socket)) => frame??,
            signal = &mut signal, if !released => {
                signal?;
                send_rpc(&mut connection,&release,"workspaceCleanup.releaseCodexHistoryDiskUsage",params.clone()).await?;
                released = true;
                deadline = Instant::now()+Duration::from_secs(10);
                continue;
            }
        };
        let reply: Value = serde_json::from_str(&connection.channel.open_text(&frame)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        if released && reply["id"] == read {
            continue;
        }
        check_reply(&reply, if released { &release } else { &read }).map_err(anyhow::Error::msg)?;
        return Ok(reply);
    }
}
