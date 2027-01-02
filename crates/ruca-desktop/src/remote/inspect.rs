//! Only projected display fields leave the background thread. An in-flight
//! request belongs to one destination and the form that submitted it.
use super::{artifacts, chats, cloning, egui, panes, summary, workers};
use ruca_remote::{
    Offer, Query, Report, RuntimeRequest, agent_accounts, bots, browser, display_reply, plugins,
    terminal_follow::{Route, screen_binding},
};
use ruca_sessions::Uuid;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::oneshot;

pub(super) enum Action {
    Catalog(Query),
    Artifacts(artifacts::Request),
    Panes(Box<panes::Request>),
    Workers(Box<workers::Request>),
    Chats(Box<chats::Request>),
    Clone(cloning::Task),
    Accounts,
    Tidy(Uuid),
    Panel {
        plugin: String,
        panel: String,
    },
    Propose {
        worktree: String,
        url: Option<String>,
    },
}

pub(super) enum Display {
    Catalog(Query, Report, Option<String>),
    Artifacts(Box<artifacts::View>, artifacts::Checked),
    Panes(Box<panes::View>),
    Workers(Box<workers::View>),
    Chats(Box<chats::View>),
    Clone(cloning::Receipt),
    Accounts(summary::Accounts),
    Tidy(summary::Tidy),
    Panel(ruca_plugins::panels::Panel),
    Decision(&'static str),
}

pub(super) type Reply = Result<Display, &'static str>;
pub(super) type Answer = Result<(String, Display), &'static str>;

pub(super) struct Pending {
    pub(super) receiver: oneshot::Receiver<Answer>,
    pub(super) submitted: Option<Arc<AtomicBool>>,
}

const UNAVAILABLE: &str =
    "The authenticated request failed. Check host availability and the access link.";
const UNCONFIRMED: &str =
    "No final decision arrived. Check the host before asking again. A tab may already be open.";

fn decision(status: &str) -> Reply {
    Ok(Display::Decision(match status {
        "opened" => "The host opened a tab. Page contents and loading status stay on the host.",
        "declined" => "The host declined the request.",
        "expired" => "The request expired. No tab was opened.",
        "invalidated" => "The host workspace or permission changed. No tab was opened.",
        "failed" => "The host could not create the tab.",
        _ => return Err(UNCONFIRMED),
    }))
}

pub(super) fn runtime_id(reply: &serde_json::Value) -> Option<&str> {
    artifacts::runtime(reply)
}

async fn execute(
    offer: Offer,
    ssh: &str,
    path: &Path,
    action: Action,
    progress: Option<Arc<AtomicBool>>,
    ctx: &egui::Context,
) -> Reply {
    let query = |offer, request: RuntimeRequest| async move {
        if ssh.is_empty() {
            ruca_remote::inspect(offer, request).await
        } else {
            ruca_remote::ssh::inspect_via_ssh(ssh, offer, request).await
        }
        .map_err(|_| UNAVAILABLE)
    };
    match action {
        Action::Catalog(kind) => {
            let data = query(offer, kind.into()).await?;
            let runtime = runtime_id(&data).map(str::to_owned);
            display_reply(kind, &data).map(|report| Display::Catalog(kind, report, runtime))
        }
        Action::Artifacts(request) => {
            let read = artifacts::fetch(request, |operation| query(offer.clone(), operation));
            let (view, checked) = tokio::time::timeout(std::time::Duration::from_secs(60), read)
                .await
                .map_err(|_| "Reading the shared artifact timed out. Refresh the list.")??;
            Ok(Display::Artifacts(Box::new(view), checked))
        }
        Action::Clone(task) => cloning::execute(task, offer, ssh, query).await,
        Action::Chats(request) => {
            let view = chats::fetch(*request, offer, ssh, ctx, query).await?;
            Ok(Display::Chats(Box::new(view)))
        }
        Action::Workers(request) => {
            let view = workers::fetch(*request, screen_binding(&offer), |operation| {
                query(offer, operation)
            })
            .await?;
            Ok(Display::Workers(Box::new(view)))
        }
        Action::Panes(request) => {
            let view = panes::fetch(*request, offer, ssh, ctx, path).await?;
            Ok(Display::Panes(Box::new(view)))
        }
        Action::Accounts => {
            let data = query(
                offer,
                RuntimeRequest::AgentAccounts(Box::new(agent_accounts::Command::List {})),
            )
            .await?;
            summary::Accounts::decode(&data).map(Display::Accounts)
        }
        Action::Tidy(bot_id) => {
            let data = query(
                offer,
                RuntimeRequest::Bot(Box::new(bots::Command::TidyUp { bot_id })),
            )
            .await?;
            summary::Tidy::decode(&data, bot_id).map(Display::Tidy)
        }
        Action::Panel { plugin, panel } => {
            let data = query(
                offer,
                RuntimeRequest::Plugin(Box::new(plugins::Command::Panel {
                    plugin_key: plugin.clone(),
                    panel_id: panel.clone(),
                })),
            )
            .await?;
            ruca_plugins::panels::decode_shared(&data, &plugin, &panel)
                .map(Display::Panel)
                .map_err(
                    |_| "No matching static panel. Check the IDs and the host's panel permission.",
                )
        }
        Action::Propose { worktree, url } => {
            let route = if ssh.is_empty() {
                Route::Direct
            } else {
                Route::Ssh(ssh)
            };
            let action = match url {
                Some(url) => browser::Action::OpenUrl { url },
                None => browser::Action::TabCreate { url: None },
            };
            let options = browser::Options {
                worktree,
                request_id: None,
                action,
            };
            let mut result = Err(UNCONFIRMED);
            browser::review(offer, route, options, |event| {
                let status = event["status"].as_str().unwrap_or_default();
                if status == "submitted" {
                    if let Some(submitted) = &progress {
                        submitted.store(true, Ordering::Release);
                        ctx.request_repaint();
                    }
                } else {
                    result = decision(status);
                }
                Ok(())
            })
            .await
            .map_err(|e| {
                e.downcast_ref::<browser::Refused>()
                    .map_or(UNCONFIRMED, browser::Refused::message)
            })?;
            result
        }
    }
}

fn bound_link(
    path: &Path,
    pinned: Option<&str>,
    action: &Action,
) -> Result<(Offer, String), &'static str> {
    let offer = Offer::read_file(path)
        .map_err(|_| "Select a regular file containing a valid direct runtime link.")?;
    let key = offer.pinned_host_key();
    if pinned.is_some_and(|k| k != key) {
        return Err("The access link no longer matches the selected host. Choose the link again.");
    }
    if pinned.is_none() && !matches!(action, Action::Catalog(_) | Action::Accounts) {
        return Err("Read Status to check the host before sending any details.");
    }
    Ok((offer, key))
}

pub(super) fn start(
    ctx: &egui::Context,
    path: &Path,
    ssh: &str,
    pin: Option<String>,
    action: Action,
) -> Pending {
    let (mut tx, receiver) = oneshot::channel();
    let submitted =
        matches!(action, Action::Propose { .. }).then(|| Arc::new(AtomicBool::new(false)));
    let progress = submitted.clone();
    let (ctx, path, ssh) = (ctx.clone(), path.to_owned(), ssh.trim().to_owned());
    std::thread::spawn(move || {
        // A new request or a destination change drops the old receiver.
        let run = || -> Answer {
            if tx.is_closed() {
                return Err("Request cancelled.");
            }
            let (offer, key) = bound_link(&path, pin.as_deref(), &action)?;
            let selected = matches!(
                action,
                Action::Artifacts(_)
                    | Action::Panes(_)
                    | Action::Workers(_)
                    | Action::Chats(_)
                    | Action::Clone(_)
            )
            .then(|| screen_binding(&offer));
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "Could not initialize the connection.")?;
            let display = rt.block_on(async {
                tokio::select! {
                    biased;
                    _=tx.closed()=>Err("Request cancelled."),
                    result=execute(offer,&ssh,&path,action,progress,&ctx)=>result,
                }
            })?;
            if let Some(binding) = selected
                && !Offer::read_file(&path).is_ok_and(|current| screen_binding(&current) == binding)
            {
                if matches!(display, Display::Clone(cloning::Receipt::Finished(_))) {
                    return Ok((
                        key,
                        Display::Clone(cloning::Receipt::Finished(
                            ruca_remote::repo_clone::Outcome::Unconfirmed,
                        )),
                    ));
                }
                return Err("The access link changed. Choose the host again.");
            }
            Ok((key, display))
        };
        let answer = run();
        if tx.send(answer).is_ok() {
            ctx.request_repaint();
        }
    });
    Pending {
        receiver,
        submitted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    #[test]
    fn a_replaced_link_cannot_take_over_a_request_with_user_input() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test-link");
        let write = |n: u8| {
            let offer = serde_json::json!({
                "v":2,"scope":"runtime","endpoint":"ws://127.0.0.1:9999",
                "publicKeyB64":STANDARD.encode([n;32]),"deviceToken":"fixture"
            });
            std::fs::write(&path, STANDARD.encode(offer.to_string()))
        };
        write(1)?;
        let (_, key) = bound_link(&path, None, &Action::Catalog(Query::Status)).unwrap();
        let tab = Action::Propose {
            worktree: "/work".into(),
            url: None,
        };
        assert!(bound_link(&path, None, &tab).is_err());
        assert!(bound_link(&path, Some(&key), &tab).is_ok());
        write(2)?;
        for action in [
            tab,
            Action::Artifacts(artifacts::Request::first("/work", "fixture")),
            Action::Workers(Box::new(workers::Request::first("/work", "fixture"))),
            Action::Panes(Box::new(panes::Request::first("/work", "fixture"))),
            Action::Tidy(Uuid::new_v4()),
            Action::Accounts,
            Action::Panel {
                plugin: "sample".into(),
                panel: "build".into(),
            },
        ] {
            assert!(bound_link(&path, Some(&key), &action).is_err());
        }
        assert!(decision("submitted").is_err());
        assert!(decision("unknown").is_err());
        assert!(decision("declined").is_ok());
        Ok(())
    }
}
