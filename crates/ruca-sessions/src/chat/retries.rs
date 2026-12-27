//! What an agent says while it waits to ask its model again, after a rate limit, an overloaded
//! server or a request that failed. The turn goes on by itself. A usage limit that ended the turn
//! is another matter, see `limits`.
//!
//! Claude says so in its stream, Codex in both of its own, OpenCode 1 over its server and Gemini
//! over its protocol. `opencode run`, Gemini's stream and Copilot do not tell.
use super::{Chats, Connection, OptionalExtension, Provider, Uuid, db_err, params, subagents};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;

/// How long a wait is believed after it was to end, or after it was told by who does not say when
/// it ends. Not each agent tells that it went on: Codex waits for seconds, and `codex exec` is
/// silent while the model then answers.
const UNSURE_MS: u64 = 60_000;
/// The most that is kept of the reason.
const REASON: usize = 280;

/// `chat_turn_retries`: what the agent of a running turn waits for.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_turn_retries(session TEXT PRIMARY KEY,retry TEXT NOT NULL);
         CREATE TRIGGER IF NOT EXISTS end_chat_turn_retries AFTER UPDATE OF state ON turns
            WHEN NEW.state NOT IN ('queued','running')
         BEGIN DELETE FROM chat_turn_retries WHERE session=NEW.session; END;",
    )
    .map_err(db_err)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    RateLimited,
    /// The server is overloaded or failed.
    ServerBusy,
    /// Anything else, such as a lost connection.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    pub cause: Cause,
    /// Which try comes next, and how many there are at most.
    pub tries: Option<(u64, u64)>,
    /// When the agent asks again.
    pub next_ms: Option<u64>,
    /// The reason in the agent's words.
    pub said: Option<String>,
    told_ms: u64,
}

impl Retry {
    fn of(status: Option<u64>, said: &str, tries: (Option<u64>, Option<u64>), now: u64) -> Self {
        let words: Vec<_> = said.split_whitespace().collect();
        let mut reason = words.join(" ");
        if let Some((end, _)) = reason.char_indices().nth(REASON) {
            reason.truncate(end);
            reason.push('…');
        }
        Self {
            cause: cause(status, said),
            tries: tries
                .0
                .zip(tries.1)
                .filter(|(one, of)| (1..=*of).contains(one)),
            next_ms: None,
            said: Some(reason).filter(|said| !said.is_empty()),
            told_ms: now,
        }
    }

    /// Whether the agent can still be taken to wait at `now`. Before it was told, the clock was
    /// set back, and nobody knows how long is left.
    pub fn holds(&self, now: u64) -> bool {
        let end = self.next_ms.unwrap_or(self.told_ms);
        (self.told_ms..end.saturating_add(UNSURE_MS)).contains(&now)
    }
}

fn cause(status: Option<u64>, said: &str) -> Cause {
    let said = said.to_lowercase();
    // `last status: 429 Too Many Requests`, `unexpected status 503`
    let named = said.split("status").skip(1).find_map(|rest| {
        let rest = rest.trim_start_matches([' ', ':']);
        rest.get(..3)?.parse().ok()
    });
    let any = |words: &[&str]| words.iter().any(|word| said.contains(word));
    match status.or(named) {
        Some(429) => Cause::RateLimited,
        Some(500..600) => Cause::ServerBusy,
        Some(_) => Cause::Failed,
        None if any(&[
            "rate limit",
            "rate_limit",
            "too many requests",
            "usage limit",
            "quota",
            "resource_exhausted",
        ]) =>
        {
            Cause::RateLimited
        }
        None if any(&["overload", "unavailable", "server_error"]) => Cause::ServerBusy,
        None => Cause::Failed,
    }
}

/// What an event says of it: that the agent waits, that it went on, or neither.
fn told(provider: Provider, event: &Value, now: u64) -> Option<Option<Retry>> {
    let kind = event["type"].as_str().unwrap_or("");
    let went_on = Some(None);
    match provider {
        // A subagent that waits does not hold up what the turn does beside it.
        _ if kind == subagents::INSIDE || event["parent_tool_use_id"].is_string() => None,
        Provider::Claude if kind == "system" && event["subtype"] == "api_retry" => {
            let status = event["error_status"].as_u64();
            // That of a lost connection is `unknown`.
            let error = event["error"].as_str().filter(|error| *error != "unknown");
            let said = [
                status.map(|status| status.to_string()),
                error.map(|error| error.replace('_', " ")),
            ];
            let said = said.into_iter().flatten().collect::<Vec<_>>().join(" ");
            let tries = (event["attempt"].as_u64(), event["max_retries"].as_u64());
            let wait = event["retry_delay_ms"].as_f64().filter(|ms| *ms > 0.);
            Some(Some(Retry {
                // Without a wait it is told as soon as it asks again.
                next_ms: Some(now.saturating_add(wait.unwrap_or(0.) as u64)),
                ..Retry::of(status, &said, tries, now)
            }))
        }
        Provider::Claude => matches!(kind, "stream_event" | "assistant" | "result").then_some(None),
        Provider::Codex if kind == "error" => {
            // `Reconnecting... 2/5 (exceeded retry limit, last status: 429 Too Many Requests)`
            let said = event["message"].as_str()?.strip_prefix("Reconnecting...")?;
            let (tries, why) = match said.split_once('(') {
                Some(told) => told,
                None if said.contains('/') => (said, ""),
                // `waiting for network`
                None => ("", said),
            };
            let tries = tries.trim().split_once('/');
            let tries = tries.map(|(one, of)| (one.parse().ok(), of.parse().ok()));
            let why = why.trim();
            let why = why.strip_suffix(')').unwrap_or(why);
            Some(Some(Retry::of(None, why, tries.unwrap_or_default(), now)))
        }
        // Nor does what it warns of meanwhile say that it went on.
        Provider::Codex if event["item"]["type"] == "error" => None,
        Provider::Codex if kind.starts_with("item.") || kind.starts_with("turn.") => went_on,
        Provider::OpenCode if kind == "session_status" && event["status"]["type"] == "retry" => {
            let status = &event["status"];
            let mut retry = Retry::of(
                None,
                status["message"].as_str().unwrap_or(""),
                (None, None),
                now,
            );
            retry.next_ms = status["next"].as_u64();
            // It waits for a limit of its own plans to reset too.
            if status["action"]["reason"].is_string() {
                retry.cause = Cause::RateLimited;
            }
            Some(Some(retry))
        }
        Provider::OpenCode => went_on,
        Provider::Gemini => match event["sessionUpdate"].as_str()? {
            "agent_thought_chunk" => {
                let said = event["content"]["text"].as_str().unwrap_or("");
                Some(gemini(said, now))
            }
            "agent_message_chunk" | "tool_call" | "tool_call_update" => went_on,
            _ => None,
        },
        Provider::Codex | Provider::Copilot | Provider::Unsupported => None,
    }
}

/// `[Retry 2/10] <reason>. Retrying in 5s...`, which Gemini sends among its thoughts. Those start
/// with their subject in bold.
fn gemini(said: &str, now: u64) -> Option<Retry> {
    let (tries, rest) = said.strip_prefix("[Retry ")?.split_once("] ")?;
    let (one, of) = tries.split_once('/')?;
    let (why, wait) = rest.rsplit_once(". Retrying in ")?;
    let wait: u64 = wait.strip_suffix("s...")?.parse().ok()?;
    Some(Retry {
        next_ms: Some(now.saturating_add(wait.saturating_mul(1000))),
        ..Retry::of(None, why, (one.parse().ok(), of.parse().ok()), now)
    })
}

/// Follows one turn, and keeps what its agent waits for while it does.
#[derive(Default)]
pub(super) struct Waiting(bool);

impl Waiting {
    pub(super) fn observe(
        &mut self,
        db: &Connection,
        turn: Uuid,
        provider: Provider,
        event: &Value,
    ) {
        let Some(told) = told(provider, event, crate::now()) else {
            return;
        };
        let turn = turn.to_string();
        let written = match &told {
            Some(retry) => db.execute(
                "INSERT OR REPLACE INTO chat_turn_retries(session,retry) VALUES(?,?)",
                params![turn, serde_json::json!(retry).to_string()],
            ),
            None if self.0 => db.execute("DELETE FROM chat_turn_retries WHERE session=?", [turn]),
            None => return,
        };
        // It costs the turn nothing if it cannot be written. What was not removed is tried again.
        if written.is_ok() {
            self.0 = told.is_some();
        }
    }
}

impl Chats {
    /// What the agent of a running turn waits for.
    pub fn turn_retry(&self, turn: Uuid) -> io::Result<Option<Retry>> {
        let kept: Option<String> = self
            .db
            .query_row(
                "SELECT retry FROM chat_turn_retries WHERE session=?",
                [turn.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        // A newer Ruca may know more causes.
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()))
    }
}

#[cfg(test)]
mod tests;
