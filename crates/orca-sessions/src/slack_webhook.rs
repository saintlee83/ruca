use crate::webhook::{self, BAD, Delivery, Fault, Receiver, UNSIGNED, WRONG_SOURCE, one};
use orca_sessions::{Store, Uuid, chat::events::Trigger};
use serde_json::Value;
use std::{io, net::SocketAddr, path::PathBuf};

#[derive(clap::Args)]
pub struct Args {
    #[arg(long, default_value = "127.0.0.1:8788")]
    listen: SocketAddr,
    #[arg(long)]
    trigger: Uuid,
    #[arg(long)]
    secret_file: PathBuf,
    /// Workspace ID from the Slack installation (T…).
    #[arg(long)]
    team_id: String,
    /// Slack application ID (A…).
    #[arg(long)]
    app_id: String,
    /// Slack user ID of the app's bot, to exclude direct requests and its own events.
    #[arg(long)]
    bot_user_id: String,
    /// Human owner's Slack user ID. Required for slack.mentioned.
    #[arg(long)]
    owner_user_id: Option<String>,
    /// Accept events from this channel only.
    #[arg(long)]
    channel_id: Option<String>,
}

fn id(s: &str, prefixes: &[&str]) -> bool {
    s.len() <= 64
        && prefixes.iter().any(|p| {
            s.strip_prefix(p).is_some_and(|tail| {
                !tail.is_empty()
                    && tail
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
        })
}

fn timestamp(s: &str) -> Option<u64> {
    let (sec, frac) = s.split_once('.')?;
    if sec.len() > 11
        || sec.is_empty()
        || !(1..=6).contains(&frac.len())
        || !sec.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let micro = frac.parse::<u64>().ok()? * 10_u64.pow(6 - frac.len() as u32);
    Some(sec.parse::<u64>().ok()? * 1000 + micro / 1000)
}

// Slack encodes actual user references in message text as <@ID>. Ignore literal code spans.
fn mentions(text: &str, user: &str) -> bool {
    let token = format!("<@{user}>");
    text.split('`').step_by(2).any(|part| part.contains(&token))
}

impl Args {
    fn classify(&self, p: &Value, binding: &Trigger) -> Result<Delivery, Fault> {
        match p["type"].as_str().ok_or(BAD)? {
            "url_verification" => {
                let challenge = p["challenge"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
                    .ok_or(BAD)?;
                return Ok(Delivery::Challenge(challenge.to_owned()));
            }
            "event_callback" => (),
            _ => return Ok(Delivery::Status("ignored")),
        }
        if p["team_id"].as_str() != Some(&self.team_id)
            || p["api_app_id"].as_str() != Some(&self.app_id)
        {
            return Err(WRONG_SOURCE);
        }
        let e = &p["event"];
        // Externally shared and direct conversations are outside this workspace-channel receiver.
        if p["is_ext_shared_channel"] == true
            || [
                &p["context_team_id"],
                &e["team"],
                &e["user_team"],
                &e["source_team"],
            ]
            .iter()
            .any(|v| !v.is_null() && v.as_str() != Some(&self.team_id))
        {
            return Ok(Delivery::Status("ignored"));
        }
        let ty = e["type"].as_str().ok_or(BAD)?;
        if !matches!(ty, "message" | "reaction_added")
            || !e["subtype"].is_null()
            || !e["bot_id"].is_null()
            || !e["bot_profile"].is_null()
            || e["hidden"] == true
        {
            return Ok(Delivery::Status("ignored"));
        }
        let actor = e["user"]
            .as_str()
            .filter(|s| id(s, &["U", "W"]))
            .ok_or(BAD)?;
        if actor == self.bot_user_id {
            return Ok(Delivery::Status("ignored"));
        }
        let (kind, place, root_ts, event_ts) = if ty == "message" {
            let ts = e["ts"].as_str().ok_or(BAD)?;
            let text = e["text"].as_str().ok_or(BAD)?;
            if mentions(text, &self.bot_user_id)
                || matches!(e["channel_type"].as_str(), Some("im" | "mpim"))
            {
                return Ok(Delivery::Status("ignored"));
            }
            let root = e
                .get("thread_ts")
                .map(|v| v.as_str().ok_or(BAD))
                .transpose()?
                .unwrap_or(ts);
            let kind = match binding.event.as_str() {
                "mentioned"
                    if self
                        .owner_user_id
                        .as_deref()
                        .is_some_and(|owner| mentions(text, owner)) =>
                {
                    "mentioned"
                }
                "message" if root == ts || binding.subject.is_some() => "message",
                _ => return Ok(Delivery::Status("ignored")),
            };
            (
                kind,
                e,
                root,
                e.get("event_ts")
                    .map(|v| v.as_str().ok_or(BAD))
                    .transpose()?
                    .unwrap_or(ts),
            )
        } else {
            let item = &e["item"];
            if item["type"] != "message" {
                return Ok(Delivery::Status("ignored"));
            }
            (
                "reaction",
                item,
                item["ts"].as_str().ok_or(BAD)?,
                e["event_ts"].as_str().ok_or(BAD)?,
            )
        };
        let channel = place["channel"].as_str().ok_or(BAD)?;
        if !id(channel, &["C", "G"]) || self.channel_id.as_deref().is_some_and(|s| s != channel) {
            return Ok(Delivery::Status("ignored"));
        }
        timestamp(root_ts).ok_or(BAD)?;
        let occurred = timestamp(event_ts).ok_or(BAD)?;
        let event_id = p["event_id"]
            .as_str()
            .filter(|s| id(s, &["Ev"]))
            .ok_or(BAD)?;
        Ok(Delivery::Event {
            kind,
            key: format!("{}:{event_id}", self.team_id),
            subject: format!("{}:{channel}:{root_ts}", self.team_id),
            occurred: Some(occurred),
        })
    }
}

pub fn run(store: Store, args: Args) -> io::Result<()> {
    let binding = webhook::binding(
        &store,
        args.trigger,
        "slack",
        &["mentioned", "message", "reaction"],
    )?;
    if !id(&args.team_id, &["T"])
        || !id(&args.app_id, &["A"])
        || !id(&args.bot_user_id, &["U", "W"])
        || args
            .channel_id
            .as_deref()
            .is_some_and(|s| !id(s, &["C", "G"]))
        || args
            .owner_user_id
            .as_deref()
            .is_some_and(|s| !id(s, &["U", "W"]) || s == args.bot_user_id)
        || binding.event == "mentioned" && args.owner_user_id.is_none()
    {
        return Err(webhook::invalid(
            "Choose valid Slack installation IDs and an owner user ID for mentions",
        ));
    }
    let secret = args.secret_file.clone();
    webhook::serve(
        args.listen,
        "/slack",
        &secret,
        Receiver {
            store,
            trigger: args.trigger,
            binding,
        },
        move |key, h, body, binding| {
            let ts = one(h, "x-slack-request-timestamp").ok_or(UNSIGNED)?;
            let seconds = ts
                .parse::<u64>()
                .ok()
                .filter(|_| {
                    !ts.is_empty() && ts.len() <= 11 && ts.bytes().all(|b| b.is_ascii_digit())
                })
                .ok_or(UNSIGNED)?;
            if (webhook::now_ms()? / 1000).abs_diff(seconds) > 300 {
                return Err(UNSIGNED);
            }
            let mut signed = format!("v0:{ts}:").into_bytes();
            signed.extend_from_slice(body);
            webhook::verify(
                key,
                &signed,
                one(h, "x-slack-signature").and_then(|s| s.strip_prefix("v0=")),
            )?;
            let p: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
            args.classify(&p, binding)
        },
    )
}
