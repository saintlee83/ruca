//! Observe changes to explicitly granted data. Dropping the socket also cancels the subscription.
mod agents;
use super::{Connection, Offer, Query, check_reply, send_rpc, terminal_follow::Route, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use uuid::Uuid;

#[derive(clap::Args)]
pub struct Options {
    /// Count snapshots and events. The completion watch's ready line does not count.
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
    pub count: Option<u32>,
    #[command(subcommand)]
    pub topic: Topic,
}
#[derive(clap::Subcommand)]
pub enum Topic {
    /// Watch the approved account list and its eligible chat slots.
    Accounts,
    /// Watch the latest turn, queue revisions and options in one chat.
    Chat { session: Uuid },
    /// Watch state changes across shared native chats, without message content.
    Status,
    /// Watch future verdicts for one native chat or all currently shared native chats.
    Completions { session: Option<Uuid> },
    /// Watch the approved native chat launchers on the host's PATH.
    Availability,
    /// Watch the newest 25 dispatched workers of one run.
    Workers {
        #[arg(long)]
        worktree: String,
        run: Uuid,
    },
    /// Watch up to 100 pending saved-task questions for one bot.
    Approvals {
        #[arg(long)]
        worktree: String,
        bot: Uuid,
    },
}
const WAIT: Duration = Duration::from_secs(15);
pub async fn follow(
    offer: Offer,
    route: Route<'_>,
    options: Options,
    mut output: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    observe(offer, route, options, Consumer::Cli, |_, event| {
        output(event)
    })
    .await
}

/// One foreground request. A window drops its socket on cancellation. It
/// must never install a process-wide Ctrl+C handler or accept another runtime.
pub enum AgentView<'a> {
    Programs,
    NextCompletion { session: Uuid, runtime: &'a str },
}

pub async fn agent_view(
    offer: Offer,
    route: Route<'_>,
    view: AgentView<'_>,
    ready: impl FnOnce(),
) -> Result<(String, Value)> {
    let (topic, expected) = match view {
        AgentView::Programs => (Topic::Availability, None),
        AgentView::NextCompletion { session, runtime } => (
            Topic::Completions {
                session: Some(session),
            },
            Some(runtime),
        ),
    };
    let mut ready = Some(ready);
    let mut frame = None;
    observe(
        offer,
        route,
        Options {
            count: Some(1),
            topic,
        },
        Consumer::Window(expected),
        |runtime, event| {
            if event["type"] == "ready" {
                if let Some(announce) = ready.take() {
                    announce();
                }
            } else {
                frame = Some((runtime.to_owned(), event));
            }
            Ok(())
        },
    )
    .await?;
    frame.context("The observation ended without a result")
}

#[derive(Clone, Copy)]
enum Consumer<'a> {
    Cli,
    Window(Option<&'a str>),
}

impl Consumer<'_> {
    fn identity(self, status: &Value) -> Result<&str> {
        if let Self::Window(expected) = self {
            let runtime = status["_meta"]["runtimeId"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
                .context("Missing runtime identity")?;
            ensure!(
                status["ok"] == true
                    && status["result"]["deviceScope"] == "runtime"
                    && status["result"]["runtimeId"] == runtime
                    && expected.is_none_or(|id| id == runtime),
                "The selected runtime changed"
            );
            return Ok(runtime);
        }
        Ok("")
    }

    fn check(self, runtime: &str, reply: &Value) -> Result<()> {
        ensure!(
            matches!(self, Self::Cli) || reply["_meta"]["runtimeId"] == runtime,
            "The selected runtime changed"
        );
        Ok(())
    }
}

async fn observe(
    offer: Offer,
    route: Route<'_>,
    options: Options,
    consumer: Consumer<'_>,
    output: impl FnMut(&str, Value) -> Result<()>,
) -> Result<()> {
    ensure!(options.count != Some(0), "Choose a positive snapshot count");
    match route {
        Route::Direct => {
            stream(
                timeout(WAIT, Connection::open(offer, true)).await??,
                options,
                consumer,
                output,
            )
            .await
        }
        Route::Ssh(alias) => {
            stream(
                timeout(WAIT, super::ssh::connect(alias, offer)).await??,
                options,
                consumer,
                output,
            )
            .await
        }
        Route::Wsl(name) => {
            stream(
                timeout(WAIT, super::wsl::connect(name, offer)).await??,
                options,
                consumer,
                output,
            )
            .await
        }
    }
}

async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut conn: Connection<S>,
    options: Options,
    consumer: Consumer<'_>,
    mut output: impl FnMut(&str, Value) -> Result<()>,
) -> Result<()> {
    let feed = agents::Feed::of(&options.topic)?;
    let (method, stop, params, cap) = match options.topic {
        Topic::Completions { session } => {
            let mut params = json!({"ready":true});
            if let Some(id) = session {
                params["sessionId"] = json!(id);
            }
            (
                "agentSession.subscribeTurnCompletions",
                "agentSession.unsubscribe",
                params,
                super::agent_chat::COMPLETIONS,
            )
        }
        Topic::Availability => (
            "agentSession.subscribeAvailability",
            "agentSession.unsubscribe",
            json!({}),
            super::agent_chat::AVAILABILITY,
        ),
        Topic::Accounts => (
            "accounts.subscribe",
            "accounts.unsubscribe",
            json!({}),
            super::agent_accounts::WATCH,
        ),
        Topic::Chat { session } => (
            "agentSession.subscribe",
            "agentSession.unsubscribe",
            json!({"sessionId":session}),
            "ruca.watch.chat.v1",
        ),
        Topic::Status => (
            "agentSession.subscribeStatus",
            "agentSession.unsubscribe",
            json!({}),
            "ruca.watch.chat.v1",
        ),
        Topic::Workers { worktree, run } => (
            "orchestration.workerDockSubscribe",
            "ruca.orchestration.workerDockUnsubscribe",
            json!({"worktree":worktree,"run":run}),
            "ruca.watch.runs.v1",
        ),
        Topic::Approvals { worktree, bot } => (
            "orchestration.workerApprovalsSubscribe",
            "orchestration.workerApprovalsUnsubscribe",
            json!({"worktree":worktree,"bot":bot}),
            "ruca.watch.runs.v1",
        ),
    };
    let status = timeout(WAIT, conn.call(Query::Status.method(), None)).await??;
    ensure!(
        status["result"]["capabilities"]
            .as_array()
            .is_some_and(|a| a.iter().any(|s| s == cap)),
        "The host did not enable this observation"
    );
    let runtime = consumer.identity(&status)?;
    let request = Uuid::new_v4().to_string();
    send_rpc(&mut conn, &request, method, params).await?;
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let mut revision = 0u64;
    let mut delivered = 0u64;
    let mut token = None;
    loop {
        let encrypted = tokio::select! {
            reply=timeout(Duration::from_secs(55),text(&mut conn.socket))=>reply??,
            result=&mut signal, if matches!(consumer,Consumer::Cli)=>{result?;break}
        };
        let mut reply: Value = serde_json::from_str(&conn.channel.open_text(&encrypted)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        check_reply(&reply, &request).map_err(anyhow::Error::msg)?;
        consumer.check(runtime, &reply)?;
        if feed.is_some() {
            ensure!(
                reply["ok"] == true && reply["streaming"] == true,
                "Agent watch ended. Check the selected host and its grants."
            );
        } else {
            ensure!(reply["ok"] == true, "{}", reply["error"]);
        }
        let event = reply["result"].take();
        let current = event["subscriptionId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .context("Missing subscription ID")?;
        ensure!(
            !current.is_nil()
                && token.get_or_insert(current) == &current
                && event["revision"] == revision,
            "The observation cursor changed unexpectedly"
        );
        if let Some(feed) = &feed {
            feed.validate(&event, revision)?;
        }
        let ready = matches!(feed, Some(agents::Feed::Completions(_))) && revision == 0;
        output(runtime, event)?;
        revision += 1;
        if ready {
            continue;
        }
        delivered += 1;
        if options.count.is_some_and(|n| u64::from(n) == delivered) {
            break;
        }
    }
    if let Some(subscription) = token {
        let id = Uuid::new_v4().to_string();
        send_rpc(&mut conn, &id, stop, json!({"subscriptionId":subscription})).await?;
        timeout(WAIT, async {
            loop {
                let reply: Value =
                    serde_json::from_str(&conn.channel.open_text(&text(&mut conn.socket).await?)?)?;
                if reply["_keepalive"] == true || reply["id"] == request {
                    continue;
                }
                check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
                consumer.check(runtime, &reply)?;
                ensure!(
                    reply["ok"] == true
                        && reply["streaming"] != true
                        && reply["result"]["unsubscribed"] == true,
                    "Host did not close the subscription"
                );
                return Ok::<(), anyhow::Error>(());
            }
        })
        .await??;
    }
    Ok(())
}
