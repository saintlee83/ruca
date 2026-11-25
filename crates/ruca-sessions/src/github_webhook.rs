//! Local GitHub webhook receiver. Delivery bytes authenticate the event and determine its replay key.
use crate::webhook::{self, BAD, Delivery, Fault, Receiver, one};
use hyper::StatusCode;
use ring::digest;
use ruca_sessions::{
    Store, Uuid,
    chat::external::{ExternalScope, GITHUB_WEBHOOK_EVENTS},
};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::num::NonZeroU64;
use std::{io, net::SocketAddr, path::PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// Loopback HTTP address behind the owner's TLS proxy.
    #[arg(long, default_value = "127.0.0.1:8787")]
    listen: SocketAddr,
    #[arg(
        long,
        required_unless_present = "external_default",
        conflicts_with = "external_default"
    )]
    trigger: Option<Uuid>,
    /// Route through the operator-linked installation's current default bot.
    #[arg(long,requires_all=["organization_id","installation_id"])]
    external_default: bool,
    #[arg(long, requires = "external_default")]
    organization_id: Option<NonZeroU64>,
    #[arg(long, requires = "external_default")]
    installation_id: Option<NonZeroU64>,
    /// Immutable numeric ID of the repository that owns this webhook.
    #[arg(long)]
    repository_id: NonZeroU64,
    /// GitHub webhook secret. One optional final newline is removed.
    #[arg(long)]
    secret_file: PathBuf,
}
pub fn run(store: Store, args: Args) -> io::Result<()> {
    let receiver = match (args.trigger, args.organization_id, args.installation_id) {
        (Some(id), None, None) => {
            let binding = webhook::binding(&store, id, "github", GITHUB_WEBHOOK_EVENTS)?;
            Receiver::fixed(store, id, binding)
        }
        (None, Some(organization_id), Some(installation_id)) if args.external_default => {
            Receiver::external(
                store,
                ExternalScope::Github {
                    organization_id,
                    installation_id,
                    repository_id: args.repository_id,
                },
            )
        }
        _ => {
            return Err(webhook::invalid(
                "choose a saved trigger or a complete organization installation scope",
            ));
        }
    };
    webhook::serve(
        args.listen,
        "/github",
        &args.secret_file,
        receiver,
        move |key, headers, body, receiver| {
            webhook::verify(
                key,
                body,
                one(headers, "x-hub-signature-256").and_then(|s| s.strip_prefix("sha256=")),
            )?;
            let event = one(headers, "x-github-event").ok_or(BAD)?;
            let payload: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
            let repo = &payload["repository"];
            if repo["id"].as_u64() != Some(args.repository_id.get()) {
                return Err((StatusCode::FORBIDDEN, "wrong_repository"));
            }
            if let (Some(org), Some(installation)) = (args.organization_id, args.installation_id)
                && (repo["owner"]["type"] != "Organization"
                    || repo["owner"]["id"].as_u64() != Some(org.get())
                    || payload
                        .get("organization")
                        .is_some_and(|o| o["id"].as_u64() != Some(org.get()))
                    || payload["installation"]["id"].as_u64() != Some(installation.get()))
            {
                return Err(webhook::WRONG_SOURCE);
            }
            receiver.deliver(None, |_| {
                if event == "ping" && payload["zen"].is_string() && payload["hook"].is_object() {
                    return Ok(Delivery::Status("pong"));
                }
                let Some((kind, number)) = classify(event, &payload)? else {
                    return Ok(Delivery::Status("ignored"));
                };
                let name = repo["full_name"].as_str().ok_or(BAD)?;
                let (owner, repository) = name.split_once('/').ok_or(BAD)?;
                if [owner, repository].iter().any(|part| {
                    part.is_empty()
                        || !part
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
                }) {
                    return Err(BAD);
                }
                // GitHub signs only the body. Unauthenticated identifiers never contribute to replay keys.
                Ok(Delivery::Event {
                    kind,
                    key: hex::encode(digest::digest(&digest::SHA256, body)),
                    subject: format!("{name}#{number}"),
                    occurred: None,
                })
            })
        },
    )
}

fn positive(v: &Value) -> Result<u64, Fault> {
    v.as_u64().filter(|n| *n > 0).ok_or(BAD)
}

fn classify(event: &str, p: &Value) -> Result<Option<(&'static str, u64)>, Fault> {
    if !matches!(
        event,
        "issues"
            | "pull_request"
            | "issue_comment"
            | "pull_request_review"
            | "pull_request_review_comment"
    ) {
        return Ok(None);
    }
    // Derive the family from signed top-level objects. An unsigned event header cannot recast the payload.
    let issue = p.get("issue").is_some_and(Value::is_object);
    let pr = p.get("pull_request").is_some_and(Value::is_object);
    if issue == pr {
        return Err(BAD);
    }
    let target = if issue {
        &p["issue"]
    } else {
        &p["pull_request"]
    };
    let number = positive(&target["number"])?;
    positive(&target["id"])?;
    let comment = p.get("comment").is_some_and(Value::is_object);
    let review = p.get("review").is_some_and(Value::is_object);
    let family = match (issue, comment, review) {
        (true, false, false) => "issues",
        (true, true, false) => "issue_comment",
        (false, false, false) => "pull_request",
        (false, true, false) => "pull_request_review_comment",
        (false, false, true) => "pull_request_review",
        _ => return Err(BAD),
    };
    if family != event {
        return Err(BAD);
    }
    if comment {
        positive(&p["comment"]["id"])?;
    }
    if review {
        positive(&p["review"]["id"])?;
    }
    if family == "pull_request" && positive(&p["number"])? != number {
        return Err(BAD);
    }
    let action = p["action"].as_str().ok_or(BAD)?;
    let kind = match (family, action) {
        ("issues", "opened") => "issue_opened",
        ("issues", "closed") => "issue_closed",
        ("issues" | "pull_request", "assigned") if p["assignee"].is_object() => "assigned",
        ("issues" | "pull_request", "labeled") if p["label"].is_object() => "labeled",
        ("pull_request", "opened") => "pr_opened",
        ("pull_request", "synchronize") => "pr_pushed",
        ("pull_request", "closed") => {
            if target["merged"].as_bool().ok_or(BAD)? {
                "pr_merged"
            } else {
                "pr_closed"
            }
        }
        ("pull_request", "ready_for_review") => "pr_ready",
        ("pull_request", "review_requested")
            if p["requested_reviewer"].is_object() || p["requested_team"].is_object() =>
        {
            "review_requested"
        }
        ("issue_comment", "created") => "comment",
        ("pull_request_review_comment", "created") => "review_comment",
        ("pull_request_review", "submitted") => "review",
        _ => return Ok(None),
    };
    Ok(Some((kind, number)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_payload_shape_and_action_determine_each_family() {
        let pr = json!({"id":101,"number":7,"merged":true});
        let cases = [
            (
                "issues",
                json!({"action":"opened","issue":{"id":101,"number":7}}),
                "issue_opened",
            ),
            (
                "issues",
                json!({"action":"closed","issue":{"id":101,"number":7}}),
                "issue_closed",
            ),
            (
                "issues",
                json!({"action":"assigned","assignee":{"id":4},"issue":{"id":101,"number":7}}),
                "assigned",
            ),
            (
                "pull_request",
                json!({"action":"labeled","label":{"id":5},"number":7,"pull_request":pr}),
                "labeled",
            ),
            (
                "pull_request",
                json!({"action":"synchronize","number":7,"pull_request":pr}),
                "pr_pushed",
            ),
            (
                "pull_request",
                json!({"action":"closed","number":7,"pull_request":pr}),
                "pr_merged",
            ),
            (
                "pull_request",
                json!({"action":"closed","number":7,"pull_request":{"id":101,"number":7,"merged":false}}),
                "pr_closed",
            ),
            (
                "pull_request",
                json!({"action":"ready_for_review","number":7,"pull_request":pr}),
                "pr_ready",
            ),
            (
                "pull_request",
                json!({"action":"review_requested","requested_team":{"id":9},"number":7,"pull_request":pr}),
                "review_requested",
            ),
            (
                "issue_comment",
                json!({"action":"created","comment":{"id":53},"issue":{"id":101,"number":7,"pull_request":{}}}),
                "comment",
            ),
            (
                "pull_request_review",
                json!({"action":"submitted","review":{"id":55},"pull_request":pr}),
                "review",
            ),
            (
                "pull_request_review_comment",
                json!({"action":"created","comment":{"id":56},"pull_request":pr}),
                "review_comment",
            ),
        ];
        for (family, payload, kind) in cases {
            assert_eq!(classify(family, &payload), Ok(Some((kind, 7))));
        }
        assert_eq!(
            classify(
                "pull_request",
                &json!({"action":"opened","number":8,"pull_request":pr})
            ),
            Err(BAD)
        );
        assert_eq!(
            classify(
                "pull_request_review_comment",
                &json!({"action":"created","issue":{"id":101,"number":7},"comment":{"id":9}})
            ),
            Err(BAD)
        );
    }
}
