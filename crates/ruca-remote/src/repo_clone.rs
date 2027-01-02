//! Start and, if requested, cancel a clone on the same authenticated
//! connection. No global cancellation registry and no implicit retries.
use super::{
    Connection, Offer, Query, RuntimeRequest, check_reply, send_rpc, terminal_follow::Route, text,
};
use anyhow::{Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{future::Future, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

pub const CAPABILITY: &str = "ruca.repo.cloneCancellable.v1";
const WAIT: Duration = Duration::from_secs(15);
const FAILED: &str = "The host could not complete the approved clone.";

pub struct Options {
    pub url: String,
    pub destination: String,
    pub folder_name: Option<String>,
    pub operation_id: Option<Uuid>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(
    tag = "status",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum Outcome {
    Cloned { repo_id: String },
    Cancelled,
    Unconfirmed,
}

fn absolute(value: &str) -> bool {
    value.starts_with('/')
        || value.starts_with("\\\\")
        || matches!(
            value.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        )
}

impl Options {
    pub fn valid(&self) -> bool {
        let public = self.url.starts_with("https://")
            && !self.url.contains(['\\', '?', '#'])
            && !self.url.chars().any(char::is_whitespace)
            && url::Url::parse(&self.url).is_ok_and(|url| {
                url.username().is_empty()
                    && url.password().is_none()
                    && url.host_str().is_some()
                    && !url.path().trim_matches('/').is_empty()
            });
        (public || absolute(&self.url))
            && absolute(&self.destination)
            && [&self.url, &self.destination]
                .iter()
                .all(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
            && self.folder_name.as_deref().is_none_or(|name| {
                !name.trim().is_empty()
                    && name.trim() == name
                    && !name.starts_with('.')
                    && name.len() <= 255
                    && !name.contains(['/', '\\'])
                    && !name.chars().any(char::is_control)
            })
            && self.operation_id.is_none_or(|id| !id.is_nil())
    }

    fn request(self) -> (Uuid, Value) {
        let id = self.operation_id.unwrap_or_else(Uuid::new_v4);
        let (_, params) = RuntimeRequest::RepoClone {
            url: self.url,
            destination: self.destination,
            folder_name: self.folder_name,
        }
        .rpc();
        let mut params = params.expect("clone request parameters");
        params["operationId"] = json!(id);
        (id, params)
    }
}

/// Read the authenticated host's capabilities without sending a source or target.
pub fn approved_runtime(status: &Value) -> Result<&str> {
    let runtime = status["_meta"]["runtimeId"].as_str().unwrap_or_default();
    ensure!(
        !runtime.is_empty()
            && runtime.len() <= 128
            && !runtime.chars().any(char::is_control)
            && status["result"]["runtimeId"] == runtime
            && status["ok"] == true
            && status.get("streaming").is_none()
            && status["result"]["deviceScope"] == "runtime"
            && status["result"]["capabilities"]
                .as_array()
                .is_some_and(|caps| {
                    [CAPABILITY, ruca_transport::catalog::APPROVED_REPO_CLONE]
                        .iter()
                        .all(|cap| caps.iter().any(|value| value == *cap))
                }),
        "The selected host has not enabled cancellable cloning."
    );
    Ok(runtime)
}

/// A reviewed desktop transfer must reach the same runtime as the review.
pub async fn run_reviewed(
    offer: Offer,
    route: Route<'_>,
    options: Options,
    expected: &str,
    cancel: impl Future<Output = ()>,
) -> Result<Outcome> {
    run_selected(offer, route, options, Some(expected), async {
        cancel.await;
        Ok(())
    })
    .await
}

/// A desktop can supply a per-window cancellation future and keep showing
/// the confirmed outcome without installing a process-wide signal handler.
pub async fn run(
    offer: Offer,
    route: Route<'_>,
    options: Options,
    cancel: impl Future<Output = ()>,
) -> Result<Outcome> {
    run_with_signal(offer, route, options, async {
        cancel.await;
        Ok(())
    })
    .await
}

/// The CLI installs its Ctrl+C listener before sending any clone request.
pub async fn run_with_signal(
    offer: Offer,
    route: Route<'_>,
    options: Options,
    cancel: impl Future<Output = std::io::Result<()>>,
) -> Result<Outcome> {
    run_selected(offer, route, options, None, cancel).await
}

async fn run_selected(
    offer: Offer,
    route: Route<'_>,
    options: Options,
    expected: Option<&str>,
    cancel: impl Future<Output = std::io::Result<()>>,
) -> Result<Outcome> {
    ensure!(
        offer.paired_device_id.is_none(),
        "Cloning requires a runtime pairing"
    );
    ensure!(
        options.valid(),
        "Use the approved public HTTPS URL or absolute checkout path and destination."
    );
    let (operation, params) = options.request();
    let cancel = std::pin::pin!(cancel);
    match route {
        Route::Direct => {
            exchange(
                Connection::open(offer, true),
                operation,
                params,
                expected,
                cancel,
            )
            .await
        }
        Route::Ssh(alias) => {
            exchange(
                super::ssh::interruptible(alias, offer),
                operation,
                params,
                expected,
                cancel,
            )
            .await
        }
        Route::Wsl(name) => {
            exchange(
                super::wsl::connect_with_group(name, offer, true),
                operation,
                params,
                expected,
                cancel,
            )
            .await
        }
    }
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    open: impl Future<Output = Result<Connection<S>>>,
    operation: Uuid,
    params: Value,
    expected: Option<&str>,
    mut cancel: impl Future<Output = std::io::Result<()>> + Unpin,
) -> Result<Outcome> {
    let prepare = async {
        let mut conn = open.await?;
        let reply = conn.call(Query::Status.method(), None).await?;
        Ok::<_, anyhow::Error>((conn, reply))
    };
    let (mut conn, status) = tokio::select! {
        biased;
        signal = &mut cancel => {
            ensure!(signal.is_ok(), "Could not install the cancellation handler. No clone was requested.");
            return Ok(Outcome::Cancelled)
        },
        result = timeout(WAIT, prepare) => match result {
            Ok(Ok(pair)) => pair,
            _ => bail!("Could not confirm the selected runtime."),
        },
    };
    let runtime = approved_runtime(&status)?;
    ensure!(
        expected.is_none_or(|id| id == runtime),
        "The approved runtime changed. Review the host again."
    );
    let start = Uuid::new_v4().to_string();
    let stop = Uuid::new_v4().to_string();
    let mut replies = Replies::default();
    let receive = async {
        send_rpc(&mut conn, &start, "repo.cloneCancellable", params).await?;
        let mut deadline = Instant::now() + Duration::from_secs(145);
        loop {
            let frame = tokio::select! {
                encrypted = timeout_at(deadline, text(&mut conn.socket)) => encrypted??,
                signal = &mut cancel, if !replies.stopping => {
                    signal?;
                    replies.stopping = true;
                    send_rpc(&mut conn, &stop, "repo.cloneCancel", json!({"operationId":operation})).await?;
                    deadline = deadline.min(Instant::now() + WAIT);
                    continue;
                }
            };
            let reply = serde_json::from_str::<Value>(&conn.channel.open_text(&frame)?)?;
            if reply["_keepalive"] == true {
                continue;
            }
            replies.accept(&reply, runtime, &start, &stop)?;
            if replies.start.is_some() && (!replies.stopping || replies.stop.is_some()) {
                return Ok::<_, anyhow::Error>(());
            }
        }
    };
    if receive.await.is_err() {
        // An interrupted socket is not proof that publication was prevented.
        return Ok(Outcome::Unconfirmed);
    }
    replies.finish()
}

/// A definitive local message for an authenticated refusal. The remote
/// diagnostic and any text it contains stay outside the desktop UI.
#[derive(Debug)]
pub struct Refused(&'static str);
impl Refused {
    pub fn message(&self) -> &'static str {
        self.0
    }
}
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Refused {}

#[derive(Default)]
struct Replies {
    stopping: bool,
    start: Option<Result<Outcome, &'static str>>,
    stop: Option<&'static str>,
}

impl Replies {
    fn accept(&mut self, reply: &Value, runtime: &str, start: &str, stop: &str) -> Result<()> {
        ensure!(
            reply["_meta"]["runtimeId"] == runtime && reply.get("streaming").is_none(),
            "Unexpected clone response"
        );
        let body = &reply["result"];
        if self.stopping && reply["id"] == stop {
            check_reply(reply, stop).map_err(anyhow::Error::msg)?;
            ensure!(
                self.stop.is_none() && reply["ok"] == true,
                "Unexpected cancellation"
            );
            self.stop = Some(
                match (body["outcome"].as_str(), body["cancelled"].as_bool()) {
                    (Some("cancelled"), Some(true)) => "cancelled",
                    (Some("finished"), Some(false)) => "finished",
                    (Some("unconfirmed"), Some(false)) => "unconfirmed",
                    _ => bail!("Invalid cancellation outcome"),
                },
            );
            return Ok(());
        }
        check_reply(reply, start).map_err(anyhow::Error::msg)?;
        ensure!(self.start.is_none(), "Repeated clone response");
        self.start = Some(if reply["ok"] != true {
            match reply["error"]["code"].as_str() {
                Some("clone_unconfirmed") => Ok(Outcome::Unconfirmed),
                Some("permission_denied") => {
                    Err("The host did not approve this exact source and destination.")
                }
                Some("clone_target_taken") => {
                    Err("The destination is occupied. No existing files were replaced.")
                }
                Some("clone_busy") => Err("Another clone is still using this destination."),
                Some("clone_cross_device") => {
                    Err("Use a destination on the host profile’s filesystem.")
                }
                _ => Err(FAILED),
            }
        } else if body == &json!({"cancelled":true}) && self.stopping {
            Ok(Outcome::Cancelled)
        } else {
            let repo = &body["repo"];
            let id = repo["id"].as_str().unwrap_or_default();
            ensure!(
                body.get("cancelled").is_none()
                    && repo["kind"] == "git"
                    && id.len() == 32
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
                "Invalid project receipt"
            );
            Ok(Outcome::Cloned {
                repo_id: id.to_owned(),
            })
        });
        Ok(())
    }

    fn finish(self) -> Result<Outcome> {
        let result = self.start.unwrap_or(Ok(Outcome::Unconfirmed));
        if self.stopping
            && !matches!(
                (&result, self.stop),
                (Ok(Outcome::Cancelled), Some("cancelled"))
                    | (Ok(Outcome::Cloned { .. }) | Err(_), Some("finished"))
            )
        {
            return Ok(Outcome::Unconfirmed);
        }
        result.map_err(|message| Refused(message).into())
    }
}

#[cfg(test)]
mod tests;
