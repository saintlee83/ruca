//! The MCP servers of a chat's latest turn, as its agent reported them. Claude lists them all when
//! a turn starts. Codex tells of each as it connects where it runs as an app-server; `codex exec`
//! only names the server of a tool it calls. The other agents say nothing of theirs.
use super::{Chats, Connection, Provider, Uuid, bots::own_tools::launch::scrub, db_err, params};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, io};

/// The type of the event in which `codex_server` passes on a server's status.
pub(super) const REPORT: &str = "mcp_server";
const SERVERS: usize = 256;
const NAME: usize = 120;
const ERROR: usize = 300;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Status {
    Connected,
    Connecting,
    NeedsSignIn,
    Failed,
    Disabled,
    /// A tool of it was called; the agent said no more.
    Used,
    /// A word Ruca does not know.
    Unknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Server {
    pub name: String,
    pub status: Status,
    /// Where Claude found it, such as `project` or `user`.
    pub source: Option<String>,
    pub tools: Option<usize>,
    pub error: Option<String>,
}

pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_mcp_servers(
            chat TEXT PRIMARY KEY, turn TEXT NOT NULL, servers TEXT NOT NULL);",
    )
    .map_err(db_err)
}

/// Follows one turn's stream.
pub(super) struct Tracker<'a> {
    db: &'a Connection,
    chat: Uuid,
    turn: Uuid,
    servers: Vec<Server>,
    /// Tools of the chat's bot that this turn started without.
    left_out: Vec<Server>,
}

impl<'a> Tracker<'a> {
    pub fn new(db: &'a Connection, chat: Uuid, turn: Uuid) -> Self {
        Self {
            db,
            chat,
            turn,
            servers: vec![],
            left_out: vec![],
        }
    }

    pub fn leave_out(&mut self, servers: Vec<Server>) {
        self.left_out = servers;
        if !self.left_out.is_empty() {
            self.store();
        }
    }

    /// Best effort: a report that cannot be kept must not fail the turn.
    pub fn observe(&mut self, provider: Provider, e: &Value) {
        if self.takes(provider, e) {
            self.store();
        }
    }

    fn store(&self) {
        let servers: Vec<_> = self.servers.iter().chain(&self.left_out).collect();
        if let Ok(servers) = serde_json::to_string(&servers) {
            let _ = self.db.execute(
                "INSERT OR REPLACE INTO chat_mcp_servers(chat,turn,servers) VALUES(?,?,?)",
                params![self.chat.to_string(), self.turn.to_string(), servers],
            );
        }
    }

    /// Whether the event told something new.
    fn takes(&mut self, provider: Provider, e: &Value) -> bool {
        match (provider, e["type"].as_str()) {
            (Provider::Claude, Some("system")) if e["subtype"] == "init" => {
                let Some(told) = e["mcp_servers"].as_array() else {
                    return false;
                };
                self.servers = claude(told, &e["tools"]);
                true
            }
            (Provider::Codex, Some(REPORT)) => self.keep(codex(e)),
            (Provider::Codex, Some("item.started" | "item.completed"))
                if e["item"]["type"] == "mcp_tool_call" =>
            {
                self.keep(named(&e["item"]["server"], Status::Used))
            }
            _ => false,
        }
    }

    fn keep(&mut self, server: Option<Server>) -> bool {
        let Some(server) = server else { return false };
        let full = self.servers.len() == SERVERS;
        match self.servers.iter_mut().find(|s| s.name == server.name) {
            Some(known) if server.status == Status::Used || *known == server => return false,
            Some(known) => *known = server,
            None if full => return false,
            None => self.servers.push(server),
        }
        true
    }
}

fn named(name: &Value, status: Status) -> Option<Server> {
    Some(Server {
        name: line(name.as_str()?, NAME)?,
        status,
        source: None,
        tools: None,
        error: None,
    })
}

fn claude(told: &[Value], tools: &Value) -> Vec<Server> {
    let told: Vec<_> = told.iter().take(SERVERS).collect();
    let mut owners: HashMap<String, usize> = HashMap::new();
    let prefixes: Vec<_> = told.iter().map(|s| tool_prefix(&s["name"])).collect();
    for tool in tools.as_array().into_iter().flatten() {
        let tool = tool.as_str().unwrap_or("");
        // `a` does not own the tools of `a__b`.
        let owner = prefixes.iter().filter(|p| tool.starts_with(p.as_str()));
        if let Some(owner) = owner.max_by_key(|prefix| prefix.len()) {
            *owners.entry(owner.clone()).or_default() += 1;
        }
    }
    let servers = told.iter().zip(&prefixes).filter_map(|(told, prefix)| {
        let status = match told["status"].as_str() {
            Some("connected") => Status::Connected,
            Some("pending") => Status::Connecting,
            Some("needs-auth") => Status::NeedsSignIn,
            Some("failed") => Status::Failed,
            Some("disabled") => Status::Disabled,
            _ => Status::Unknown,
        };
        let shared = prefixes.iter().filter(|p| *p == prefix).count() > 1;
        // None of its tools listed can also mean that Claude may not use them.
        let tools = owners.get(prefix).copied().filter(|_| !shared);
        Some(Server {
            source: told["source"].as_str().and_then(|s| line(s, NAME)),
            tools: tools.filter(|_| status == Status::Connected),
            error: told["error"].as_str().and_then(|e| line(&scrub(e), ERROR)),
            ..named(&told["name"], status)?
        })
    });
    servers.collect()
}

/// What the names of a server's tools start with in Claude's list.
fn tool_prefix(server: &Value) -> String {
    let server = server.as_str().unwrap_or("");
    let part = server.replace(
        |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')),
        "_",
    );
    // Claude also folds and trims the `_` of its own connectors.
    let part = if server.starts_with("claude.ai ") {
        let words: Vec<_> = part.split('_').filter(|word| !word.is_empty()).collect();
        words.join("_")
    } else {
        part
    };
    format!("mcp__{part}__")
}

fn codex(told: &Value) -> Option<Server> {
    let error = told["error"].as_str();
    let status = match told["status"].as_str() {
        Some("ready") => Status::Connected,
        Some("starting") => Status::Connecting,
        // Codex has no word for a server nobody signed in to yet, only this advice.
        Some("failed")
            if told["failureReason"] == "reauthenticationRequired"
                || error.is_some_and(|e| e.contains("codex mcp login")) =>
        {
            Status::NeedsSignIn
        }
        Some("failed" | "cancelled") => Status::Failed,
        _ => Status::Unknown,
    };
    Some(Server {
        error: error.and_then(|e| line(&scrub(e), ERROR)),
        ..named(&told["name"], status)?
    })
}

/// One plain line of at most `limit` characters, with no more of a URL than its host: the rest
/// can hold a token. None if nothing is left.
pub(super) fn line(text: &str, limit: usize) -> Option<String> {
    let between = |c: char| {
        // The last two turn the direction of the text after them.
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let mut plain = String::new();
    // Every word whole: a URL cut short can end in a password, which then looks like its host.
    for word in text.split(between).filter(|word| !word.is_empty()) {
        if plain.len() > limit * 4 {
            break;
        }
        if !plain.is_empty() {
            plain.push(' ');
        }
        let Some((scheme, rest)) = word.split_once("://") else {
            plain.push_str(word);
            continue;
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = host.rsplit('@').next().unwrap_or("");
        plain.extend([scheme, "://", host]);
    }
    let mut chars = plain.chars();
    let mut line: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        line.push('…');
    }
    (!line.is_empty()).then_some(line)
}

impl Chats {
    /// None until the agent reported on the chat's latest turn. Empty if it has no servers.
    pub fn mcp_servers(&self, chat: Uuid) -> io::Result<Option<Vec<Server>>> {
        let servers: Option<String> = self
            .db
            .query_row(
                "SELECT servers FROM chat_mcp_servers WHERE chat=?1 AND turn=
                 (SELECT session FROM turns WHERE chat=?1 ORDER BY number DESC LIMIT 1)",
                [chat.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(servers.map(|s| serde_json::from_str(&s)).transpose()?)
    }
}

#[cfg(test)]
mod tests;
