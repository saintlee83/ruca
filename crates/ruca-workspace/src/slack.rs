//! Explicit operator actions on a conversation already bound to the local Slack trigger.
use crate::{api, invalid};
use reqwest::{
    Url,
    blocking::Client,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, RETRY_AFTER},
};
use serde_json::{Value, json};
use std::{env, io};

#[derive(Debug, Eq, PartialEq)]
pub struct Thread {
    team: String,
    channel: String,
    root: String,
}

fn id(s: &str, prefixes: &[char]) -> bool {
    let Some((&first, tail)) = s.as_bytes().split_first() else {
        return false;
    };
    prefixes.contains(&(first as char))
        && (1..64).contains(&tail.len())
        && tail
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
fn ts(s: &str) -> bool {
    s.split_once('.').is_some_and(|(a, b)| {
        (1..=11).contains(&a.len())
            && !a.starts_with('0')
            && b.len() == 6
            && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
    })
}
impl Thread {
    pub fn from_subject(subject: &str) -> io::Result<Self> {
        let mut parts = subject.split(':');
        let team = parts.next().unwrap_or("");
        let channel = parts.next().unwrap_or("");
        let root = parts.next().unwrap_or("");
        if !id(team, &['T']) || !id(channel, &['C', 'G']) || !ts(root) || parts.next().is_some() {
            return Err(invalid(
                "Set an exact Slack trigger subject TEAM_ID:CHANNEL_ID:ROOT_TS (six fractional digits)",
            ));
        }
        Ok(Self {
            team: team.into(),
            channel: channel.into(),
            root: root.into(),
        })
    }
}

pub enum Action<'a> {
    Reply(&'a str),
    React(&'a str),
}

fn reaction(s: &str) -> io::Result<&str> {
    let name = match s {
        "👀" => "eyes",
        "✅" => "white_check_mark",
        "👍" => "thumbsup",
        name => name
            .strip_prefix(':')
            .and_then(|s| s.strip_suffix(':'))
            .unwrap_or(name),
    };
    let (base, tone) = name
        .split_once("::")
        .map_or((name, None), |(a, b)| (a, Some(b)));
    if base.is_empty()
        || base.len() > 100
        || !base.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'+')
        })
        || tone.is_some_and(|t| {
            !matches!(
                t,
                "skin-tone-2" | "skin-tone-3" | "skin-tone-4" | "skin-tone-5" | "skin-tone-6"
            )
        })
    {
        return Err(invalid(
            "Supply a Slack emoji name, :shortcode:, or 👀, ✅, 👍",
        ));
    }
    Ok(name)
}

pub struct Slack {
    http: Client,
    token: HeaderValue,
    base: Url,
}

fn uncertain(method: &str) -> io::Error {
    io::Error::other(format!(
        "Slack {method} outcome unverified. Inspect the bound thread before repeating the command."
    ))
}

impl Slack {
    pub fn from_env() -> io::Result<Self> {
        let token = env::var("SLACK_BOT_TOKEN").map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Set SLACK_BOT_TOKEN in the invoking process to the workspace bot token",
            )
        })?;
        Self::new(&token)
    }
    fn new(token: &str) -> io::Result<Self> {
        if token.trim().is_empty()
            || token.len() > 16384
            || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(invalid("Invalid Slack bot token"));
        }
        let mut token = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| invalid("Invalid Slack bot token"))?;
        token.set_sensitive(true);
        Ok(Self {
            http: api::client()?,
            token,
            base: Url::parse("https://slack.com/api/").unwrap(),
        })
    }

    fn call(
        &self,
        method: &'static str,
        args: Option<&Value>,
        channel: Option<&str>,
        write: bool,
    ) -> io::Result<Value> {
        let mut url = self.base.join(method).unwrap();
        let req = if let Some(channel) = channel {
            url.query_pairs_mut().append_pair("channel", channel);
            self.http.get(url)
        } else {
            let bytes = serde_json::to_vec(args.unwrap_or(&Value::Null))?;
            self.http
                .post(url)
                .header(CONTENT_TYPE, "application/json; charset=utf-8")
                .body(bytes)
        };
        let response = req
            .header(AUTHORIZATION, self.token.clone())
            .send()
            .map_err(|e| {
                if write {
                    uncertain(method)
                } else {
                    io::Error::other(e.without_url())
                }
            })?;
        let code = response.status().as_u16();
        if code == 429 {
            let wait = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u32>().ok())
                .map(|n| format!(", retry after {n} seconds"))
                .unwrap_or_default();
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("Slack {method} rate-limited (HTTP 429{wait})"),
            ));
        }
        if !response.status().is_success() {
            return Err(if write && (code == 408 || code >= 500) {
                uncertain(method)
            } else {
                io::Error::other(format!("Slack {method} rejected the request (HTTP {code})"))
            });
        }
        let v: Value =
            api::read_json(response).map_err(|e| if write { uncertain(method) } else { e })?;
        match v["ok"].as_bool() {
            Some(true) => Ok(v),
            Some(false) => {
                let error = v["error"].as_str().unwrap_or("");
                if method == "reactions.add" && error == "already_reacted" {
                    return Ok(v);
                }
                let known = matches!(
                    error,
                    "not_authed"
                        | "invalid_auth"
                        | "account_inactive"
                        | "token_revoked"
                        | "token_expired"
                        | "missing_scope"
                        | "access_denied"
                        | "channel_not_found"
                        | "message_not_found"
                        | "thread_not_found"
                        | "not_in_channel"
                        | "not_reactable"
                        | "invalid_name"
                        | "is_archived"
                        | "restricted_action"
                        | "no_permission"
                        | "ratelimited"
                        | "invalid_arguments"
                        | "invalid_ts"
                        | "invalid_timestamp"
                        | "bad_timestamp"
                        | "msg_too_long"
                );
                if known {
                    Err(io::Error::other(format!(
                        "Slack {method} rejected the request ({error})"
                    )))
                } else if write {
                    Err(uncertain(method))
                } else {
                    Err(io::Error::other(format!(
                        "Slack {method} returned an unrecognized error"
                    )))
                }
            }
            None if write => Err(uncertain(method)),
            None => Err(invalid("Slack returned an invalid response envelope")),
        }
    }

    pub fn deliver(
        &self,
        t: &Thread,
        action: Action<'_>,
        recheck: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Value> {
        let (method, body) = match action {
            Action::Reply(s) => {
                if s.trim().is_empty()
                    || s.chars().count() > 4000
                    || s.chars()
                        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
                {
                    return Err(invalid("Supply 1 to 4000 characters of message text"));
                }
                let text = s
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                if text.chars().count() > 4000 {
                    return Err(invalid(
                        "Slack reply exceeds 4000 characters after escaping literal markup",
                    ));
                }
                (
                    "chat.postMessage",
                    json!({"channel":t.channel,"thread_ts":t.root,"text":text,"mrkdwn":false,"parse":"none","link_names":false,"reply_broadcast":false,"unfurl_links":false,"unfurl_media":false}),
                )
            }
            Action::React(s) => (
                "reactions.add",
                json!({"channel":t.channel,"timestamp":t.root,"name":reaction(s)?}),
            ),
        };
        let who = self.call("auth.test", Some(&json!({})), None, false)?;
        if who["team_id"] != t.team || !who["bot_id"].as_str().is_some_and(|v| id(v, &['B'])) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The Slack bot token does not belong to the bound workspace",
            ));
        }
        let info = self.call("conversations.info", None, Some(&t.channel), false)?;
        let c = &info["channel"];
        if c["id"] != t.channel
            || (c["is_channel"] != true && c["is_group"] != true)
            || c["is_im"] == true
            || c["is_mpim"] == true
            || c["is_archived"] != false
            || c["is_shared"] != false
            || c["is_ext_shared"] != false
            || c["is_org_shared"] == true
            || c["is_pending_ext_shared"] == true
            || c["context_team_id"].as_str().is_some_and(|id| id != t.team)
            || c["shared_team_ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id != &t.team))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Slack did not confirm the bound workspace's active internal channel",
            ));
        }
        recheck()?;
        let receipt = self.call(method, Some(&body), None, true)?;
        if method == "reactions.add" {
            let status = if receipt["ok"] == true {
                "added"
            } else {
                "already_added"
            };
            return Ok(
                json!({"status":status,"team":t.team,"channel":t.channel,"timestamp":t.root,"name":body["name"]}),
            );
        }
        let posted = receipt["ts"]
            .as_str()
            .filter(|s| ts(s) && *s != t.root)
            .ok_or_else(|| uncertain(method))?;
        let m = &receipt["message"];
        let truncated = receipt["response_metadata"]["warnings"]
            .as_array()
            .is_some_and(|v| v.iter().any(|warning| warning == "message_truncated"));
        if truncated
            || receipt["channel"] != t.channel
            || m["thread_ts"] != t.root
            || m["ts"] != posted
            || m["type"] != "message"
        {
            return Err(uncertain(method));
        }
        Ok(
            json!({"status":"posted","team":t.team,"channel":t.channel,"threadTs":t.root,"timestamp":posted}),
        )
    }
}
#[cfg(test)]
mod tests;
