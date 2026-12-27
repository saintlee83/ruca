//! Read-only archive import. Provider identity is provenance, never an executable resume handle.
mod journal;
mod opencode;
mod sqlite;
mod transcript;
pub use opencode::visible_text as opencode_text;

use super::*;
use serde_json::Value;

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_RECORD: usize = 4 * 1024 * 1024;
const MAX_TURNS: usize = 50_000;

#[derive(Debug, Clone, Serialize)]
pub struct Source {
    pub format: String,
    pub session_id: String,
    pub provider_session_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lineage: Vec<Origin>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    Fork {
        parent_session_id: String,
        boundary: ForkBoundary,
    },
    Child {
        parent_session_id: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ForkBoundary {
    #[serde(rename = "type")]
    pub cut: ForkCut,
    #[serde(rename = "messageID")]
    pub message_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ForkCut {
    Before,
    Through,
}

/// The role of what the agent says as a plan.
const PLAN: &str = "plan";

#[derive(Default)]
struct Exchange {
    prompt: String,
    answer: String,
    /// The answer as an earlier Ruca read it, which left out the plans, if there is one.
    planless: Option<String>,
    at: u64,
}

fn join(answer: &mut String, text: &str) -> io::Result<()> {
    let separator = if answer.is_empty() { "" } else { "\n\n" };
    if answer.len() + text.len() + separator.len() > RESULT_LIMIT {
        return Err(invalid("imported answer exceeds 1 MiB"));
    }
    answer.push_str(separator);
    answer.push_str(text);
    Ok(())
}

struct Archive {
    provider: Provider,
    source: Source,
    title: Option<String>,
    created: Option<u64>,
    turns: Vec<Exchange>,
    bytes: usize,
}

impl Archive {
    fn new(provider: Provider, format: &str) -> Self {
        Self {
            provider,
            source: Source {
                format: format.into(),
                session_id: String::new(),
                provider_session_id: None,
                lineage: vec![],
            },
            title: None,
            created: None,
            turns: vec![],
            bytes: 0,
        }
    }

    fn add(&mut self, role: &str, text: String, at: u64) -> io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.bytes += text.len();
        if self.bytes > MAX_BYTES {
            return Err(invalid("transcript text exceeds 64 MiB"));
        }
        if role == "user" || self.turns.is_empty() {
            if self.turns.len() == MAX_TURNS {
                return Err(invalid("transcript exceeds 50000 turns"));
            }
            self.turns.push(Exchange {
                at,
                ..Default::default()
            });
        }
        let turn = self.turns.last_mut().unwrap();
        if role == "user" {
            if text.len() > PROMPT_LIMIT {
                return Err(invalid("imported prompt exceeds 128 KiB"));
            }
            turn.prompt = text;
        } else {
            if role == PLAN {
                turn.planless.get_or_insert_with(|| turn.answer.clone());
            } else if let Some(planless) = &mut turn.planless {
                join(planless, &text)?;
            }
            join(&mut turn.answer, &text)?;
        }
        Ok(())
    }
}

// Copy only human-readable text fields, leaving attachments, tools, model metadata and thoughts behind.
fn content(value: &Value, gemini: bool) -> io::Result<String> {
    if let Some(s) = value.as_str() {
        return Ok(s.to_owned());
    }
    let parts = value
        .as_array()
        .ok_or_else(|| invalid("invalid transcript message content"))?;
    let mut text = Vec::new();
    for part in parts {
        let part = part
            .as_object()
            .ok_or_else(|| invalid("invalid transcript content block"))?;
        let kind = part.get("type").and_then(Value::as_str);
        if matches!(kind, Some("text" | "Text" | "input_text" | "output_text"))
            || (gemini
                && kind.is_none()
                && part.contains_key("text")
                && part.get("thought") != Some(&Value::Bool(true)))
        {
            text.push(
                part.get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("invalid transcript text block"))?,
            );
        }
    }
    Ok(text.join("\n"))
}

fn timestamp(v: &Value) -> io::Result<u64> {
    if let Some(ms) = v.as_u64().filter(|n| *n <= i64::MAX as u64) {
        return Ok(ms);
    }
    v.as_str()
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        .and_then(|t| t.as_millisecond().try_into().ok())
        .ok_or_else(|| invalid("invalid transcript timestamp"))
}

impl Chats {
    pub fn import(
        &self,
        path: &Path,
        provider: Option<Provider>,
        journal_session: Option<&str>,
        cwd: &Path,
    ) -> io::Result<Uuid> {
        self.import_source(path, provider, journal_session, None, cwd)
    }

    pub fn import_source(
        &self,
        path: &Path,
        provider: Option<Provider>,
        journal_session: Option<&str>,
        source_session: Option<&str>,
        cwd: &Path,
    ) -> io::Result<Uuid> {
        let cwd = cwd.canonicalize()?;
        if !cwd.is_dir() {
            return Err(invalid("import workspace must be a directory"));
        }
        let archive = match (provider, journal_session, source_session) {
            (Some(Provider::OpenCode), None, Some(id)) => opencode::read(path, id)?,
            (Some(Provider::OpenCode), None, None) => {
                return Err(invalid(
                    "OpenCode SQLite import requires --source-session ID",
                ));
            }
            (Some(p), None, None) => transcript::read(path, p)?,
            (None, Some(s), None) => journal::read(path, s)?,
            _ => {
                return Err(invalid(
                    "use --source-session only with --provider opencode, or select an Orca journal with --journal-session",
                ));
            }
        };
        if archive.turns.is_empty() {
            return Err(invalid("no readable user or assistant text in transcript"));
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_err)?;
        let lineage = if archive.source.lineage.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&archive.source.lineage)?)
        };
        let prior: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT c.id,c.provider,i.provider_id FROM chat_imports i JOIN chats c
                 ON c.id=i.chat WHERE i.format=? AND i.source_id=?",
                params![archive.source.format, archive.source.session_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let chat = if let Some((id, provider, native_id)) = prior {
            if provider != archive.provider.name()
                || native_id != archive.source.provider_session_id
            {
                return Err(invalid("source session identity changed"));
            }
            let saved: Option<String> = tx
                .query_row(
                    "SELECT lineage FROM chat_import_lineage WHERE chat=?",
                    [&id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if saved != lineage {
                return Err(invalid("source session lineage changed"));
            }
            id
        } else {
            let id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO chats(id,cwd,provider,created) VALUES(?,?,?,?)",
                params![
                    id,
                    serde_json::to_vec(cwd.as_os_str())?,
                    archive.provider.name(),
                    archive.created.unwrap_or(archive.turns[0].at)
                ],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT INTO chat_imports(chat,format,source_id,provider_id,title) VALUES(?,?,?,?,?)",
                params![id, archive.source.format, archive.source.session_id,
                        archive.source.provider_session_id, archive.title],
            ).map_err(db_err)?;
            if let Some(lineage) = &lineage {
                tx.execute(
                    "INSERT INTO chat_import_lineage(chat,lineage) VALUES(?,?)",
                    params![id, lineage],
                )
                .map_err(db_err)?;
            }
            id
        };
        let mut old = tx
            .prepare("SELECT number,prompt,answer,created FROM turns WHERE chat=? ORDER BY number")
            .map_err(db_err)?;
        let mut rows = old.query([&chat]).map_err(db_err)?;
        let mut index = 0;
        let mut updates = vec![];
        let mut extended = false;
        while let Some(row) = rows.next().map_err(db_err)? {
            let change = || invalid("source history diverges from the imported archive");
            let turn = archive.turns.get(index).ok_or_else(change)?;
            let (number, prompt, answer, created): (i64, String, String, u64) = (
                row.get(0).map_err(db_err)?,
                row.get(1).map_err(db_err)?,
                row.get(2).map_err(db_err)?,
                row.get(3).map_err(db_err)?,
            );
            let same = |new: &String| new.starts_with(&answer);
            if extended
                || turn.prompt != prompt
                || turn.at != created
                || !same(&turn.answer) && !turn.planless.as_ref().is_some_and(same)
            {
                return Err(change());
            }
            if turn.answer != answer {
                // Direct OpenCode snapshots only publish completed turns.
                if source_session.is_some() {
                    return Err(change());
                }
                // Only the plans that an earlier Ruca left out can come to any turn.
                extended = turn.planless.as_ref() != Some(&answer);
                updates.push((number, &turn.answer));
            }
            index += 1;
        }
        drop(rows);
        drop(old);
        for (number, text) in updates {
            tx.execute(
                "UPDATE turns SET answer=? WHERE number=?",
                params![text, number],
            )
            .map_err(db_err)?;
        }
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO turns(chat,session,prompt,answer,state,created)
                 VALUES(?,?,?,?,'imported',?)",
                )
                .map_err(db_err)?;
            for turn in &archive.turns[index..] {
                insert
                    .execute(params![
                        chat,
                        Uuid::new_v4().to_string(),
                        turn.prompt,
                        turn.answer,
                        turn.at
                    ])
                    .map_err(db_err)?;
            }
        }
        if matches!(archive.source.format.as_str(), "claude" | "codex") {
            tx.execute(
                "UPDATE chat_imports SET title=?1 WHERE chat=?2 AND title IS NOT ?1",
                params![archive.title, chat],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        chat.parse().map_err(io::Error::other)
    }
}
