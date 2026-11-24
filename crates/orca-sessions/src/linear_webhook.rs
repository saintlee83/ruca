use crate::webhook::{self, BAD, Delivery, Fault, Receiver, UNSIGNED, WRONG_SOURCE, one};
use orca_sessions::{
    Store, Uuid,
    chat::{
        events::Trigger,
        external::{ExternalScope, LINEAR_WEBHOOK_EVENTS},
    },
};
use serde_json::Value;
use std::{io, net::SocketAddr, path::PathBuf};

#[derive(clap::Args)]
pub struct Args {
    #[arg(long, default_value = "127.0.0.1:8789")]
    listen: SocketAddr,
    #[arg(
        long,
        required_unless_present = "external_default",
        conflicts_with = "external_default"
    )]
    trigger: Option<Uuid>,
    /// Route through the linked workspace team's current default bot.
    #[arg(long, requires = "team_id")]
    external_default: bool,
    #[arg(long)]
    secret_file: PathBuf,
    /// Immutable ID of the Linear workspace.
    #[arg(long)]
    organization_id: Uuid,
    /// Limit the receiver to the signed team's immutable ID.
    #[arg(long)]
    team_id: Option<Uuid>,
    /// Limit the receiver to one signed webhook subscription ID.
    #[arg(long)]
    webhook_id: Option<Uuid>,
    /// Human owner's Linear user ID. Their own changes are excluded.
    #[arg(long)]
    owner_user_id: Uuid,
    /// Owner's canonical Linear workspace profile URL. Required for linear.mentioned.
    #[arg(long, value_parser = profile_url)]
    owner_profile_url: Option<String>,
}
fn uuid(v: &Value) -> Result<Uuid, Fault> {
    v.as_str().and_then(|s| s.parse().ok()).ok_or(BAD)
}

fn issue_subject(v: &Value) -> Result<String, Fault> {
    let s = v.as_str().ok_or(BAD)?;
    let (team, number) = s.rsplit_once('-').ok_or(BAD)?;
    if team.is_empty()
        || team.len() > 64
        || !team
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        || number.is_empty()
        || !number.bytes().all(|b| b.is_ascii_digit())
        || number.parse::<u64>().ok().is_none_or(|n| n == 0)
    {
        return Err(BAD);
    }
    Ok(s.to_owned())
}
fn profile_url(input: &str) -> Result<String, &'static str> {
    let bad = "Expected https://linear.app/WORKSPACE/profiles/USERNAME";
    let path = input.strip_prefix("https://linear.app/").ok_or(bad)?;
    let (workspace, user) = path.split_once("/profiles/").ok_or(bad)?;
    if [workspace, user].into_iter().any(|s| {
        s.is_empty()
            || s.len() > 100
            || s == "."
            || s == ".."
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }) {
        return Err(bad);
    }
    Ok(input.to_owned())
}

// Linear converts a standalone workspace profile URL in plain Markdown into a user mention.
// Restrict this matcher to unquoted plain text; Markdown links, code and HTML are ambiguous.
fn plain_owner_mention(body: &str, profile: &str) -> bool {
    if body.contains(['<', '>', '[', ']', '`', '~', '\\'])
        || body
            .lines()
            .any(|s| s.starts_with("    ") || s.trim_start_matches(' ').starts_with('\t'))
    {
        return false;
    }
    let profiles = body
        .split_whitespace()
        .map(|word| word.trim_end_matches([',', ';', '!', '?', '.']))
        .filter(|s| s.starts_with("https://linear.app/") && s.contains("/profiles/"));
    let mut found = false;
    for url in profiles {
        if url != profile {
            return false;
        }
        found = true;
    }
    found
}

fn comment_subject(p: &Value) -> Result<String, Fault> {
    if !p["data"]["issue"]["identifier"].is_null() {
        return issue_subject(&p["data"]["issue"]["identifier"]);
    }
    // Slim Comment payloads carry just issueId and Linear's canonical issue URL.
    let url = p["url"]
        .as_str()
        .and_then(|s| url::Url::parse(s).ok())
        .ok_or(BAD)?;
    if url.scheme() != "https"
        || url.host_str() != Some("linear.app")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(BAD);
    }
    let parts: Vec<_> = url.path_segments().ok_or(BAD)?.collect();
    let key = match parts.as_slice() {
        ["issue", key, ..] | [_, "issue", key, ..] => *key,
        _ => return Err(BAD),
    };
    issue_subject(&Value::String(key.to_owned()))
}

impl Args {
    fn classify(&self, p: &Value, binding: &Trigger) -> Result<Delivery, Fault> {
        let data = &p["data"];
        let comment =
            p["type"] == "Comment" && p["action"] == "create" && binding.event == "mentioned";
        if p["type"] != "Issue" && !comment {
            return Ok(Delivery::Status("ignored"));
        }
        // Unknown, automated and owner changes do not start work on the owner's behalf.
        let actor = &p["actor"];
        if actor["type"] != "user" || uuid(&actor["id"])? == self.owner_user_id {
            return Ok(Delivery::Status("ignored"));
        }
        let stamp = p["createdAt"]
            .as_str()
            .and_then(|s| s.parse::<jiff::Timestamp>().ok())
            .ok_or(BAD)?;
        let occurred: u64 = stamp.as_millisecond().try_into().map_err(|_| BAD)?;
        if comment {
            let profile = self
                .owner_profile_url
                .as_deref()
                .ok_or((hyper::StatusCode::CONFLICT, "owner_profile_unconfigured"))?;
            if data["issueId"].is_null()
                || !plain_owner_mention(data["body"].as_str().ok_or(BAD)?, profile)
            {
                return Ok(Delivery::Status("ignored"));
            }
            let issue = uuid(&data["issueId"])?;
            if !data["issue"].is_null() && uuid(&data["issue"]["id"])? != issue {
                return Err(BAD);
            }
            return Ok(Delivery::Event {
                kind: "mentioned",
                key: format!("{}:comment:{}", self.organization_id, uuid(&data["id"])?),
                subject: comment_subject(p)?,
                occurred: Some(occurred),
            });
        }
        let action = p["action"].as_str().ok_or(BAD)?;
        let prev = &p["updatedFrom"];
        let (kind, change) = match (binding.event.as_str(), action) {
            ("issue_created", "create") => ("issue_created", String::new()),
            ("issue_moved", "update") if prev.get("stateId").is_some() => {
                let before = uuid(&prev["stateId"])?;
                let after = uuid(&data["stateId"])?;
                if before == after {
                    return Ok(Delivery::Status("ignored"));
                }
                ("issue_moved", format!("{before}:{after}"))
            }
            ("assigned", "create" | "update")
                if data["assigneeId"].as_str().and_then(|s| s.parse().ok())
                    == Some(self.owner_user_id) =>
            {
                if action == "update"
                    && (prev.get("assigneeId").is_none()
                        || prev["assigneeId"] == data["assigneeId"])
                {
                    return Ok(Delivery::Status("ignored"));
                }
                ("assigned", self.owner_user_id.to_string())
            }
            _ => return Ok(Delivery::Status("ignored")),
        };
        let issue = uuid(&data["id"])?;
        // Delivery and timestamp headers are unsigned, and webhookTimestamp can advance on retry.
        let key = format!("{}:{issue}:{kind}:{stamp}:{change}", self.organization_id);
        Ok(Delivery::Event {
            kind,
            key,
            subject: issue_subject(&data["identifier"])?,
            occurred: Some(occurred),
        })
    }
}
pub fn run(store: Store, args: Args) -> io::Result<()> {
    let receiver = match (args.trigger, args.team_id) {
        (Some(id), _) => {
            let binding = webhook::binding(&store, id, "linear", LINEAR_WEBHOOK_EVENTS)?;
            if binding.event == "mentioned" && args.owner_profile_url.is_none() {
                return Err(webhook::invalid(
                    "Choose the owner's canonical --owner-profile-url for Linear mentions",
                ));
            }
            Receiver::fixed(store, id, binding)
        }
        (None, Some(team_id))
            if args.external_default && !args.organization_id.is_nil() && !team_id.is_nil() =>
        {
            Receiver::external(
                store,
                ExternalScope::Linear {
                    organization_id: args.organization_id,
                    team_id,
                },
            )
        }
        _ => {
            return Err(webhook::invalid(
                "choose a saved trigger or a complete workspace team scope",
            ));
        }
    };
    let secret = args.secret_file.clone();
    webhook::serve(
        args.listen,
        "/linear",
        &secret,
        receiver,
        move |key, h, body, receiver| {
            webhook::verify(key, body, one(h, "linear-signature"))?;
            let p: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
            let sent = p["webhookTimestamp"].as_u64().ok_or(UNSIGNED)?;
            if webhook::now_ms()?.abs_diff(sent) > 60_000 {
                return Err(UNSIGNED);
            }
            if one(h, "linear-event").ok_or(BAD)? != p["type"].as_str().ok_or(BAD)? {
                return Err(BAD);
            }
            let subscription = uuid(&p["webhookId"])?;
            if uuid(&p["organizationId"])? != args.organization_id
                || args.webhook_id.is_some_and(|id| id != subscription)
            {
                return Err(WRONG_SOURCE);
            }
            if let Some(expected) = args.team_id {
                let signed_team = match p["type"].as_str() {
                    Some("Issue") => Some(&p["data"]["teamId"]),
                    Some("Comment") => Some(&p["data"]["issue"]["teamId"]),
                    _ => None,
                };
                if let Some(team) = signed_team
                    && (team.is_null() || uuid(team)? != expected)
                {
                    if args.external_default {
                        return Err(WRONG_SOURCE);
                    }
                    return Ok(serde_json::json!({"status":"ignored"}));
                }
            }
            // The same signed Issue update can satisfy more than one task kind. Keep its
            // scope receipt stable if the owner changes the default before a redelivery.
            let replay_key = if args.external_default {
                let identity = [
                    &p["organizationId"],
                    &p["type"],
                    &p["action"],
                    &p["createdAt"],
                    &p["data"]["id"],
                    &p["data"]["updatedAt"],
                    &p["data"]["assigneeId"],
                    &p["data"]["stateId"],
                    &p["updatedFrom"]["stateId"],
                    &p["updatedFrom"]["assigneeId"],
                ];
                let bytes = serde_json::to_vec(&identity).map_err(|_| BAD)?;
                Some(hex::encode(ring::digest::digest(
                    &ring::digest::SHA256,
                    &bytes,
                )))
            } else {
                None
            };
            receiver.deliver(replay_key.as_deref(), |binding| args.classify(&p, binding))
        },
    )
}
