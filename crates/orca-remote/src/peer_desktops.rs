//! Keep a desktop declaration on its authenticated control connection until interrupted.
use super::{Connection, Offer, RuntimeRequest, terminal_follow::Route, text};
use anyhow::{Result, bail};
use serde_json::Value;
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};

pub async fn declare(
    offer: Offer,
    route: Route<'_>,
    id: String,
    ready: impl FnOnce(&Value) -> Result<()>,
) -> Result<bool> {
    let wait = Duration::from_secs(20);
    match route {
        Route::Direct => {
            hold(
                timeout(wait, Connection::open(offer, true)).await??,
                id,
                ready,
            )
            .await
        }
        Route::Ssh(alias) => {
            hold(
                timeout(wait, super::ssh::connect(alias, offer)).await??,
                id,
                ready,
            )
            .await
        }
        Route::Wsl(name) => {
            hold(
                timeout(wait, super::wsl::connect(name, offer)).await??,
                id,
                ready,
            )
            .await
        }
    }
}
async fn hold<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    id: String,
    ready: impl FnOnce(&Value) -> Result<()>,
) -> Result<bool> {
    let reply = timeout(
        Duration::from_secs(20),
        connection.request(RuntimeRequest::DeclareClient { id }),
    )
    .await??;
    ready(&reply)?;
    if reply["ok"] != true {
        return Ok(false);
    }
    tokio::select! {
        r=tokio::signal::ctrl_c()=>{r?;Ok(true)}
        event=text(&mut connection.socket)=>{event?;bail!("Unexpected runtime response to an idle desktop declaration")}
    }
}
