//! Read provider release offers, request a fixed update, and stream completion notifications.
use super::{Connection, Offer, check_reply, send_rpc, terminal_follow::Route, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
#[derive(clap::Subcommand)]
pub enum Action {
    /// Check selected providers. Without --agent, check Claude and Codex.
    Check {
        #[arg(long = "agent")]
        agents: Vec<String>,
    },
    /// Ask the host to update one explicitly permitted installation.
    Run { agent: String },
    /// Print the initial ready event and each provider whose update finishes.
    Subscribe {
        #[arg(long,value_parser=clap::value_parser!(u16).range(1..))]
        events: Option<u16>,
    },
}
pub async fn execute(
    offer: Offer,
    route: Route<'_>,
    action: Action,
    mut emit: impl FnMut(Value) -> Result<()>,
) -> Result<bool> {
    ensure!(
        offer.paired_device_id.is_none(),
        "Agent updates require a runtime pairing"
    );
    let wait = Duration::from_secs(15);
    match route {
        Route::Direct => {
            use_connection(
                timeout(wait, Connection::open(offer, true)).await??,
                action,
                &mut emit,
            )
            .await
        }
        Route::Ssh(alias) => {
            use_connection(
                timeout(wait, super::ssh::connect(alias, offer)).await??,
                action,
                &mut emit,
            )
            .await
        }
        Route::Wsl(distro) => {
            use_connection(
                timeout(wait, super::wsl::connect(distro, offer)).await??,
                action,
                &mut emit,
            )
            .await
        }
    }
}
async fn use_connection<S: AsyncRead + AsyncWrite + Unpin>(
    mut c: Connection<S>,
    action: Action,
    emit: &mut impl FnMut(Value) -> Result<()>,
) -> Result<bool> {
    let (method, params) = match action {
        Action::Check { agents } => {
            ensure!(agents.len() <= 64, "Choose up to 64 providers");
            (
                "agentCliUpdate.check",
                if agents.is_empty() {
                    json!({})
                } else {
                    json!({"agents":agents})
                },
            )
        }
        Action::Run { agent } => ("agentCliUpdate.run", json!({"agent":agent})),
        Action::Subscribe { events } => {
            let id = uuid::Uuid::new_v4().to_string();
            send_rpc(&mut c, &id, "agentCliUpdate.subscribe", Value::Null).await?;
            let mut ready = false;
            let mut count = 0u64;
            let stop = tokio::signal::ctrl_c();
            tokio::pin!(stop);
            loop {
                let frame = tokio::select! {msg=timeout(Duration::from_secs(55),text(&mut c.socket))=>msg??, r=&mut stop=>{r?;return Ok(true)}};
                let reply: Value = serde_json::from_str(&c.channel.open_text(&frame)?)?;
                if reply["_keepalive"] == true {
                    continue;
                }
                check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
                if reply["ok"] != true {
                    emit(reply)?;
                    return Ok(false);
                }
                let agent = reply["result"].get("agent");
                ensure!(
                    reply["streaming"] == true
                        && if ready {
                            agent.is_some_and(|a| {
                                a.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 32)
                            })
                        } else {
                            agent == Some(&Value::Null)
                        },
                    "Invalid agent update event"
                );
                emit(reply["result"].clone())?;
                if ready {
                    count += 1;
                    if events.is_some_and(|n| count >= u64::from(n)) {
                        return Ok(true);
                    }
                }
                ready = true;
            }
        }
    };
    let reply = timeout(Duration::from_secs(650), c.call(method, Some(params))).await??;
    let ok =
        reply["ok"] == true && (method != "agentCliUpdate.run" || reply["result"]["ok"] == true);
    emit(reply)?;
    Ok(ok)
}
