//! JSON-lines metadata events. Unsubscribe on the same authenticated socket that acquired the watch.
use super::{Connection, Offer, check_reply, rpc_request, terminal_follow::Route, text};
use anyhow::{Context, Result, bail, ensure};
use futures_util::SinkExt;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, timeout, timeout_at},
};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

pub async fn follow(
    offer: Offer,
    route: Route<'_>,
    worktree: &str,
    limit: Option<u16>,
    mut output: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        offer.paired_device_id.is_none(),
        "File watches require a runtime pairing"
    );
    ensure!(limit != Some(0), "Choose a positive batch limit");
    let wait = Duration::from_secs(15);
    match route {
        Route::Direct => {
            stream(
                timeout(wait, Connection::open(offer, true)).await??,
                worktree,
                limit,
                &mut output,
            )
            .await
        }
        Route::Ssh(alias) => {
            stream(
                timeout(wait, super::ssh::connect(alias, offer)).await??,
                worktree,
                limit,
                &mut output,
            )
            .await
        }
        Route::Wsl(distro) => {
            stream(
                timeout(wait, super::wsl::connect(distro, offer)).await??,
                worktree,
                limit,
                &mut output,
            )
            .await
        }
    }
}

async fn request<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Connection<S>,
    id: &str,
    method: &str,
    params: Value,
) -> Result<()> {
    let payload = rpc_request(id, method, &conn.token, Some(params));
    let frame = conn.channel.seal_text(&payload.to_string())?;
    timeout(
        Duration::from_secs(10),
        conn.socket.send(Message::text(frame)),
    )
    .await??;
    Ok(())
}

async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut conn: Connection<S>,
    worktree: &str,
    limit: Option<u16>,
    output: &mut impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let id = Uuid::new_v4().to_string();
    let stop = Uuid::new_v4().to_string();
    request(
        &mut conn,
        &id,
        "files.watch",
        json!({"worktree":worktree,"batchCadence":"interval"}),
    )
    .await?;
    let mut subscription: Option<String> = None;
    let mut ready = false;
    let mut ended = false;
    let mut ack = false;
    let mut stop_at = None;
    let mut batches = 0u64;
    let mut failed = false;
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    loop {
        let deadline = stop_at.unwrap_or_else(|| Instant::now() + Duration::from_secs(55));
        let frame = tokio::select! {
            r=timeout_at(deadline,text(&mut conn.socket))=>r??,
            r=&mut signal, if stop_at.is_none()=> {
                r?;
                let Some(key)=subscription.as_ref() else {return Ok(())};
                request(&mut conn,&stop,"files.unwatch",json!({"subscriptionId":key})).await?;
                stop_at=Some(Instant::now()+Duration::from_secs(10)); continue;
            }
        };
        let mut reply: Value = serde_json::from_str(&conn.channel.open_text(&frame)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        if reply["id"] == stop && stop_at.is_some() {
            check_reply(&reply, &stop).map_err(anyhow::Error::msg)?;
            ensure!(
                !ack && reply["ok"] == true && reply["result"]["unsubscribed"] == true,
                "File watch cancellation failed"
            );
            ack = true;
        } else {
            check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
            ensure!(
                reply["ok"] == true,
                "File watch request failed: {}",
                reply["error"]["code"]
                    .as_str()
                    .unwrap_or("watch_unavailable")
            );
            ensure!(
                !ended && reply["streaming"] == true,
                "Unexpected file watch reply"
            );
            let event = reply["result"].take();
            match event["type"].as_str() {
                Some("starting") if subscription.is_none() => {
                    subscription = Some(
                        event["subscriptionId"]
                            .as_str()
                            .filter(|s| !s.is_empty() && s.len() <= 256)
                            .context("Missing subscription ID")?
                            .to_owned(),
                    );
                }
                Some("ready")
                    if !ready
                        && subscription
                            .as_deref()
                            .is_some_and(|k| event["subscriptionId"] == k) =>
                {
                    ready = true
                }
                Some("changed") if ready && event["worktree"] == worktree => {
                    let changes = event["events"]
                        .as_array()
                        .context("Invalid file watch batch")?;
                    ensure!(
                        !changes.is_empty()
                            && changes.len() <= 128
                            && changes.iter().all(|c| c["absolutePath"]
                                .as_str()
                                .is_some_and(|p| !p.is_empty())
                                && matches!(
                                    c["kind"].as_str(),
                                    Some("create" | "update" | "delete" | "rename" | "overflow")
                                )),
                        "Malformed file change"
                    );
                    batches += 1;
                }
                Some("error") => failed = true,
                Some("end") if subscription.is_some() => ended = true,
                _ => bail!("Unexpected file watch event order"),
            }
            output(event)?;
            if limit.is_some_and(|n| batches >= u64::from(n)) && stop_at.is_none() && !ended {
                request(
                    &mut conn,
                    &stop,
                    "files.unwatch",
                    json!({"subscriptionId":subscription.as_ref().unwrap()}),
                )
                .await?;
                stop_at = Some(Instant::now() + Duration::from_secs(10));
            }
        }
        if ended && (stop_at.is_none() || ack) {
            ensure!(!failed, "The host ended the file watch with an error");
            return Ok(());
        }
    }
}
