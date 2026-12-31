//! Propose a new Ruca tab, then stay connected for the local decision.
//! The client never receives a browser handle, the URL back or any page data.
use super::{Connection, Offer, Query, check_reply, send_rpc, terminal_follow::Route, text};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use uuid::Uuid;

pub const CAPABILITY: &str = "ruca.browser.review.v1";
const WAIT: Duration = Duration::from_secs(15);

#[derive(clap::Args)]
pub struct Options {
    /// Absolute path of the approved workspace on the host.
    #[arg(long)]
    pub worktree: String,
    /// A fresh version 4 UUID. Ruca generates one if omitted.
    #[arg(long)]
    pub request_id: Option<Uuid>,
    #[command(subcommand)]
    pub action: Action,
}

#[derive(clap::Subcommand)]
pub enum Action {
    /// Propose an HTTPS address for a new tab.
    OpenUrl { url: String },
    /// Propose a blank tab, or one at the given HTTPS address.
    TabCreate { url: Option<String> },
}

impl Options {
    fn rpc(self) -> Result<(Uuid, &'static str, Value)> {
        let (method, url) = match self.action {
            Action::OpenUrl { url } => ("browser.openUrl", Some(url)),
            Action::TabCreate { url } => ("browser.tabCreate", url),
        };
        let id = self.request_id.unwrap_or_else(Uuid::new_v4);
        ensure!(
            id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122,
            "Use a fresh version 4 request UUID"
        );
        let mut params = json!({"worktree":self.worktree, "requestId":id});
        if let Some(url) = url {
            ruca_sessions::desktop::browser::address(&url).map_err(anyhow::Error::msg)?;
            params["url"] = Value::String(url);
        }
        Ok((id, method, params))
    }
}

/// A fixed, local explanation when a host cannot accept a request.
/// Never surface arbitrary remote error strings in a desktop window.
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

pub async fn review(
    offer: Offer,
    route: Route<'_>,
    options: Options,
    output: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let request = options.rpc()?;
    match route {
        Route::Direct => {
            stream(
                timeout(WAIT, Connection::open(offer, true)).await??,
                request,
                output,
            )
            .await
        }
        Route::Ssh(alias) => {
            stream(
                timeout(WAIT, super::ssh::connect(alias, offer)).await??,
                request,
                output,
            )
            .await
        }
        Route::Wsl(name) => {
            stream(
                timeout(WAIT, super::wsl::connect(name, offer)).await??,
                request,
                output,
            )
            .await
        }
    }
}

fn event(reply: &Value, request: Uuid, first: bool) -> Result<Value> {
    if reply["ok"] != true {
        let message = match reply["error"]["code"].as_str() {
            Some("permission_denied") => "The host has not approved this workspace.",
            Some("browser_review_busy") => "Another browser request is pending.",
            Some("browser_review_duplicate") => "This request ID has already been used.",
            Some("browser_review_unavailable") => {
                "Open the approved workspace in Ruca and close other dialogs."
            }
            Some("browser_review_limit") => "This host has reached its browser request limit.",
            _ => bail!("The browser review could not be confirmed."),
        };
        if first {
            return Err(Refused(message).into());
        }
        bail!("The final browser decision could not be confirmed.");
    }
    let body = &reply["result"];
    let status = body["status"].as_str().unwrap_or_default();
    let expected = if first {
        status == "submitted" && reply["streaming"] == true
    } else {
        reply.get("streaming").is_none_or(|v| v == false)
            && matches!(
                status,
                "declined" | "expired" | "invalidated" | "opened" | "failed"
            )
    };
    let opened = status == "opened";
    ensure!(
        expected && body["opened"] == opened && body["requestId"] == request.to_string(),
        "Unexpected browser review response"
    );
    // Whitelist the fields printed, even if a newer peer sends extra data.
    Ok(json!({"requestId": request, "status": status, "opened": opened}))
}

async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut conn: Connection<S>,
    (request, method, params): (Uuid, &'static str, Value),
    mut output: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let status = timeout(WAIT, conn.call(Query::Status.method(), None)).await??;
    ensure!(
        status["result"]["capabilities"]
            .as_array()
            .is_some_and(|a| a.iter().any(|s| s == CAPABILITY)),
        Refused("The host did not enable local browser review.")
    );
    let id = Uuid::new_v4().to_string();
    send_rpc(&mut conn, &id, method, params).await?;
    // A keepalive is not a decision. Bound the entire exchange even if
    // the host keeps sending heartbeats after the local review expires.
    let until = tokio::time::Instant::now() + ruca_sessions::desktop::browser::TTL + WAIT;
    for first in [true, false] {
        loop {
            let encrypted = tokio::time::timeout_at(until, text(&mut conn.socket)).await??;
            let reply: Value = serde_json::from_str(&conn.channel.open_text(&encrypted)?)?;
            if reply["_keepalive"] == true {
                continue;
            }
            check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
            output(event(&reply, request, first)?)?;
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_has_a_local_explanation_only_before_submission() {
        let id = Uuid::new_v4();
        let mut reply =
            json!({"ok":false,"error":{"code":"browser_review_busy","message":"private"}});
        let err = event(&reply, id, true).unwrap_err();
        assert_eq!(
            err.downcast_ref::<Refused>().unwrap().message(),
            "Another browser request is pending."
        );
        assert!(
            event(&reply, id, false)
                .unwrap_err()
                .downcast_ref::<Refused>()
                .is_none()
        );
        reply["error"]["code"] = "browser_review_unknown".into();
        assert!(
            event(&reply, id, true)
                .unwrap_err()
                .downcast_ref::<Refused>()
                .is_none()
        );
    }

    #[test]
    fn opening_requires_a_separate_final_event_and_prints_no_address() {
        let id = Uuid::new_v4();
        let private = "https://private.invalid/hidden";
        let mut reply = json!({"ok":true, "streaming":true, "result":{
            "requestId":id, "status":"submitted", "opened":false, "url":private}});
        let first = event(&reply, id, true).unwrap();
        assert!(!first.to_string().contains("private"));
        assert!(event(&reply, id, false).is_err());
        reply["result"]["status"] = "opened".into();
        assert!(event(&reply, id, false).is_err());
        reply["result"]["opened"] = true.into();
        assert!(event(&reply, id, true).is_err());
        assert!(event(&reply, id, false).is_err(), "still streaming");
        reply["streaming"] = false.into();
        assert_eq!(event(&reply, id, false).unwrap()["opened"], true);
        reply.as_object_mut().unwrap().remove("streaming");
        assert!(event(&reply, Uuid::new_v4(), false).is_err());
        assert_eq!(event(&reply, id, false).unwrap()["opened"], true);
        let bad = json!({"ok":false,"error":{"message":private}});
        assert!(
            !event(&bad, id, false)
                .unwrap_err()
                .to_string()
                .contains("private")
        );
    }
}
