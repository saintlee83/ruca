//! Read provider release offers, request a fixed update, and stream completion notifications.
use super::{Connection, Offer, check_reply, send_rpc, terminal_follow::Route, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use uuid::Uuid;
#[derive(clap::Subcommand)]
pub enum Action {
    /// Read this installation's consent setting and revision.
    ConsentGet,
    /// Update consent at the observed revision. This never runs an installer.
    ConsentSet {
        #[arg(value_parser=["off","remind","auto"])]
        mode: String,
        #[arg(long)]
        expected_revision: Uuid,
    },
    /// Check the approved native Claude installation for one exact release.
    AutoPlan,
    /// Explicitly request the planned update. Repeat the same request ID on reconnect.
    AutoRun {
        #[arg(long)]
        request_id: String,
        #[arg(long)]
        expected_revision: Uuid,
        #[arg(long)]
        target_version: String,
        /// Spend the single retry for one failed request, using a new request ID.
        #[arg(long)]
        retry_of_request_id: Option<String>,
    },
    /// Read up to 128 durable attempt summaries and their change token.
    AutoReceipts,
    /// Inspect one existing receipt without starting work.
    AutoResult { request_id: String },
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

impl Action {
    fn policy_request(self) -> Result<(&'static str, Value)> {
        Ok(match self {
            Self::ConsentGet => ("agentCliUpdate.consentGet", json!({})),
            Self::ConsentSet {
                mode,
                expected_revision,
            } => (
                "agentCliUpdate.consentSet",
                json!({"mode":mode,"expectedRevision":expected_revision}),
            ),
            Self::AutoPlan => ("agentCliUpdate.autoPlan", json!({"agent":"claude"})),
            Self::AutoReceipts => ("agentCliUpdate.autoReceipts", Value::Null),
            Self::AutoResult { request_id } => {
                ("agentCliUpdate.autoResult", json!({"requestId":request_id}))
            }
            Self::AutoRun {
                request_id,
                expected_revision,
                target_version,
                retry_of_request_id,
            } => {
                let mut params = json!({"agent":"claude","requestId":request_id,
                    "targetVersion":target_version,"expectedRevision":expected_revision});
                if let Some(parent) = retry_of_request_id {
                    params["retryOfRequestId"] = json!(parent);
                }
                ("agentCliUpdate.autoRun", params)
            }
            _ => anyhow::bail!("Choose a consent or supervised update operation"),
        })
    }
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
        policy => policy.policy_request()?,
    };
    let reply = timeout(Duration::from_secs(650), c.call(method, Some(params))).await??;
    let ok = reply["ok"] == true
        && match method {
            "agentCliUpdate.run" => reply["result"]["ok"] == true,
            "agentCliUpdate.autoRun" => reply["result"]["outcome"] == "succeeded",
            _ => true,
        };
    emit(reply)?;
    Ok(ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        action: Action,
    }

    #[test]
    fn consent_and_plan_commands_carry_no_installer_or_arbitrary_arguments() {
        let revision = Uuid::new_v4().to_string();
        let get = Cli::try_parse_from(["agent-cli-update", "consent-get"])
            .unwrap()
            .action;
        assert_eq!(
            get.policy_request().unwrap(),
            ("agentCliUpdate.consentGet", json!({}))
        );
        let change = Cli::try_parse_from([
            "agent-cli-update",
            "consent-set",
            "remind",
            "--expected-revision",
            &revision,
        ])
        .unwrap()
        .action;
        assert_eq!(
            change.policy_request().unwrap(),
            (
                "agentCliUpdate.consentSet",
                json!({"mode":"remind","expectedRevision":revision})
            )
        );
        assert!(Cli::try_parse_from(["agent-cli-update", "consent-set", "auto"]).is_err());
        assert!(
            Cli::try_parse_from(["agent-cli-update", "auto-plan", "--agent", "other"]).is_err()
        );
        let plan = Cli::try_parse_from(["agent-cli-update", "auto-plan"])
            .unwrap()
            .action;
        assert_eq!(
            plan.policy_request().unwrap(),
            ("agentCliUpdate.autoPlan", json!({"agent":"claude"}))
        );
    }

    #[test]
    fn explicit_run_binds_target_revision_and_retry_and_history_is_read_only() {
        let revision = Uuid::new_v4().to_string();
        let args = [
            "agent-cli-update",
            "auto-run",
            "--request-id",
            "resume",
            "--target-version",
            "2.1.0",
            "--expected-revision",
            &revision,
        ];
        assert!(Cli::try_parse_from(args.into_iter().chain(["--command", "other"])).is_err());
        assert!(Cli::try_parse_from(&args[..6]).is_err());
        let run = Cli::try_parse_from(args.into_iter().chain(["--retry-of-request-id", "first"]))
            .unwrap()
            .action;
        assert_eq!(
            run.policy_request().unwrap(),
            (
                "agentCliUpdate.autoRun",
                json!({
                    "agent":"claude","requestId":"resume","targetVersion":"2.1.0",
                    "expectedRevision":revision,"retryOfRequestId":"first"
                })
            )
        );
        let result = Cli::try_parse_from(["agent-cli-update", "auto-result", "resume"])
            .unwrap()
            .action;
        assert_eq!(
            result.policy_request().unwrap(),
            ("agentCliUpdate.autoResult", json!({"requestId":"resume"}))
        );
        let history = Cli::try_parse_from(["agent-cli-update", "auto-receipts"])
            .unwrap()
            .action;
        assert_eq!(
            history.policy_request().unwrap(),
            ("agentCliUpdate.autoReceipts", Value::Null)
        );
    }
}
