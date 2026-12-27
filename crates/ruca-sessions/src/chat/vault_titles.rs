//! Titles of sessions already stored in the owner's profile.
use super::*;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TitleRequest {
    pub agent: String,
    pub session_id: String,
    #[serde(default)]
    pub transcript_path: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTitle<'a> {
    agent: &'a str,
    session_id: &'a str,
    title: String,
    kind: &'static str,
}

/// Codex is told of a skill by `[$name](its file)`. A title needs no path.
fn named_skills(text: &str) -> String {
    let mut parts = text.split("[$");
    let mut told = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let link = part
            .split_once("](")
            .filter(|(name, _)| !name.contains(|c: char| c == ']' || c.is_whitespace()));
        match link.and_then(|(name, rest)| Some((name, rest.split_once(')')?.1))) {
            Some((name, rest)) => told.extend(["$", name, rest]),
            None => told.extend(["[$", part]),
        }
    }
    told
}

/// One bounded line without the markup providers wrap around injected context.
pub fn display_title(value: &str) -> Option<String> {
    display_text(value, 96)
}

pub(super) fn display_text(value: &str, max: usize) -> Option<String> {
    let value = super::mentions::authored(value);
    let mut visible = String::new();
    let lower = value.to_ascii_lowercase();
    let mut offset = 0;
    let mut hidden = Vec::new();
    // Match nested provider blocks. An unfinished block stays hidden to the end.
    while let Some(i) = lower[offset..].find('<') {
        let start = offset + i;
        if hidden.is_empty() {
            visible.push_str(&value[offset..start]);
        }
        let tail = &lower[start + 1..];
        let closing = tail.starts_with('/');
        let name = tail.strip_prefix('/').unwrap_or(tail);
        let tag = [
            "system-reminder",
            "codex_internal_context",
            "goal_context",
            "current_datetime",
        ]
        .into_iter()
        .find(|tag| {
            name.strip_prefix(tag)
                .and_then(|s| s.chars().next())
                .is_some_and(|c| c == '>' || c.is_ascii_whitespace())
        });
        match tag {
            Some(tag) => {
                let Some(end) = tail.find('>') else {
                    offset = value.len();
                    break;
                };
                if !closing {
                    hidden.push(tag);
                } else if hidden.last() == Some(&tag) {
                    hidden.pop();
                }
                if hidden.is_empty() {
                    visible.push(' ');
                }
                offset = start + end + 2;
            }
            None => {
                if hidden.is_empty() {
                    visible.push('<');
                }
                offset = start + 1;
            }
        }
    }
    if hidden.is_empty() {
        visible.push_str(&value[offset..]);
    }
    let clean = named_skills(&visible)
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let lower = clean.to_ascii_lowercase();
    if clean.is_empty()
        || lower.starts_with("# agents.md instructions")
        || lower.starts_with("<instructions>")
    {
        return None;
    }
    if clean.encode_utf16().count() <= max {
        return Some(clean);
    }
    let mut units = 0;
    let mut short: String = clean
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max - 3
        })
        .collect();
    short.push_str("...");
    Some(short)
}

impl Chats {
    pub fn session_titles<'a>(
        &self,
        requests: &'a [TitleRequest],
        grants: Option<&[Uuid]>,
    ) -> io::Result<Vec<SessionTitle<'a>>> {
        if requests.len() > 64 {
            return Err(invalid("At most 64 session titles can be requested"));
        }
        let allowed = grants.map(serde_json::to_string).transpose()?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let mut lookup = tx
            .prepare(&titles::select(
                &tx,
                "SELECT c.id, coalesce(:native_title,nullif(i.title,''),
                 (SELECT title FROM bot_work WHERE chat=c.id),
                 (SELECT name FROM bot_threads WHERE chat=c.id))
             FROM chats c LEFT JOIN chat_imports i ON i.chat=c.id
             WHERE c.provider=?1 AND (?3 IS NULL OR c.id IN (SELECT value FROM json_each(?3)))
             AND (c.id=?2 OR c.thread=?2 OR i.provider_id=?2 OR i.source_id=?2)
             ORDER BY (c.id=?2) DESC LIMIT 2",
            )?)
            .map_err(db_err)?;
        // Bound preview reads when a granted archive contains only injected context.
        let mut prompts = tx
            .prepare(
                "SELECT substr(prompt,1,65536) FROM turns
             WHERE chat=?1 AND prompt<>'' ORDER BY number LIMIT 16",
            )
            .map_err(db_err)?;
        let mut seen = HashSet::new();
        let mut titles = Vec::new();
        for req in requests {
            if !matches!(req.agent.as_str(), "codex" | "claude")
                || req.session_id.is_empty()
                || req.session_id.encode_utf16().count() > 512
                || req
                    .transcript_path
                    .as_ref()
                    .is_some_and(|s| s.is_empty() || s.encode_utf16().count() > 32768)
            {
                return Err(invalid("Invalid session title request"));
            }
            let session_id = req.session_id.trim();
            if session_id.is_empty() || !seen.insert((req.agent.as_str(), session_id)) {
                continue;
            }
            let mut rows = lookup
                .query(params![req.agent, session_id, allowed])
                .map_err(db_err)?;
            let Some(row) = rows.next().map_err(db_err)? else {
                continue;
            };
            let chat: String = row.get(0).map_err(db_err)?;
            let name: Option<String> = row.get(1).map_err(db_err)?;
            if chat != session_id && rows.next().map_err(db_err)?.is_some() {
                continue;
            }
            let (kind, title) = if let Some(name) = name.as_deref().and_then(display_title) {
                ("named", name)
            } else {
                let mut candidates = prompts.query([&chat]).map_err(db_err)?;
                let fallback = loop {
                    let Some(row) = candidates.next().map_err(db_err)? else {
                        break None;
                    };
                    let prompt: String = row.get(0).map_err(db_err)?;
                    if let Some(s) = display_title(&prompt) {
                        break Some(s);
                    }
                };
                let Some(title) = fallback else { continue };
                ("fallback", title)
            };
            titles.push(SessionTitle {
                agent: &req.agent,
                session_id,
                title,
                kind,
            });
        }
        Ok(titles)
    }
}
