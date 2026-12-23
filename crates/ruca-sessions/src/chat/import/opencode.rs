//! OpenCode SQLite archives. Select one physical session and copy only its visible text.
mod lineage;

use super::*;
use rusqlite::Row;
use std::collections::{HashMap, HashSet};

const MAX_ROWS: usize = 100_000;
const INCOMPLETE: &str =
    "incomplete or overlapping OpenCode turn; use a backup of a completed session";

#[derive(Default)]
struct Budget {
    rows: usize,
    bytes: usize,
}
impl Budget {
    fn raw<'r>(&mut self, row: &'r Row<'_>, col: usize) -> io::Result<&'r str> {
        self.rows += 1;
        if self.rows > MAX_ROWS {
            return Err(invalid("OpenCode session exceeds 100000 rows"));
        }
        let data = row
            .get_ref(col)
            .map_err(db_err)?
            .as_str()
            .map_err(|_| invalid("OpenCode row is missing, too large, or not JSON text"))?;
        self.bytes += data.len();
        if data.len() > MAX_RECORD || self.bytes > MAX_BYTES {
            return Err(invalid("OpenCode transcript exceeds its raw data limit"));
        }
        Ok(data)
    }
    fn record(&mut self, row: &Row<'_>, col: usize) -> io::Result<Value> {
        let record: Value = serde_json::from_str(self.raw(row, col)?)?;
        if !record.is_object() {
            return Err(invalid("invalid OpenCode message object"));
        }
        Ok(record)
    }
}
fn id(row: &Row<'_>, col: usize) -> io::Result<String> {
    let value = row
        .get_ref(col)
        .map_err(db_err)?
        .as_str()
        .map_err(|_| invalid("invalid OpenCode message ID"))?;
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(invalid("invalid OpenCode message ID"));
    }
    Ok(value.into())
}
fn regular(db: &Connection, table: &str) -> io::Result<bool> {
    let kind: Option<String> = db
        .query_row(
            "SELECT type FROM pragma_table_list WHERE schema='main' AND name=?",
            [table],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    match kind.as_deref() {
        Some("table") => Ok(true),
        None => Ok(false),
        _ => Err(invalid("expected an ordinary OpenCode SQLite table")),
    }
}
fn session_exists(db: &Connection, table: &str, session: &str) -> io::Result<bool> {
    if !regular(db, table)? {
        return Ok(false);
    }
    let matches: i64 = db
        .query_row(
            &format!(
                "SELECT count(*) FROM (SELECT 1 FROM {table} WHERE id COLLATE BINARY=? LIMIT 2)"
            ),
            [session],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    match matches {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid("duplicate OpenCode session ID")),
    }
}
fn hidden(v: &Value) -> bool {
    ["synthetic", "ignored", "hidden", "summary", "thought"]
        .iter()
        .any(|key| v[*key] == true)
}
fn text_part(v: &Value) -> io::Result<Option<&str>> {
    if v["type"] != "text" || hidden(v) {
        return Ok(None);
    }
    v["text"]
        .as_str()
        .map(Some)
        .ok_or_else(|| invalid("invalid OpenCode text part"))
}
fn append_text(text: &mut String, part: &str, max: usize) -> io::Result<()> {
    if part.is_empty() {
        return Ok(());
    }
    let sep = if text.is_empty() { "" } else { "\n" };
    if text.len() + sep.len() + part.len() > max {
        return Err(invalid("OpenCode message exceeds the turn limit"));
    }
    text.push_str(sep);
    text.push_str(part);
    Ok(())
}
/// The text a message shows, without its hidden blocks, tools and thoughts.
pub fn visible_text(value: &Value, max: usize) -> io::Result<String> {
    if hidden(value) {
        return Ok(String::new());
    }
    let mut text = String::new();
    if let Some(content) = value.get("content") {
        for block in content
            .as_array()
            .ok_or_else(|| invalid("invalid OpenCode content blocks"))?
        {
            if let Some(s) = text_part(block)? {
                append_text(&mut text, s, max)?;
            }
        }
    } else if let Some(s) = value.get("text") {
        append_text(
            &mut text,
            s.as_str().ok_or_else(|| invalid("invalid OpenCode text"))?,
            max,
        )?;
    }
    Ok(text)
}
fn consistent(v: &Value, key: &str, expected: &str) -> io::Result<()> {
    if v.get(key).is_some_and(|v| v.as_str() != Some(expected)) {
        return Err(invalid("inconsistent OpenCode session or message identity"));
    }
    Ok(())
}

fn parent_id(data: &Value) -> io::Result<Option<&str>> {
    data.get("parentID")
        .map(|p| {
            p.as_str()
                .filter(|id| !id.is_empty() && id.len() <= 256)
                .ok_or_else(|| invalid("invalid OpenCode assistant parent"))
        })
        .transpose()
}

struct Conversation {
    archive: Archive,
    pending: Option<(String, bool)>,
    saw_assistant: bool,
}
impl Conversation {
    fn user(&mut self, id: String, text: String, at: u64) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(invalid(INCOMPLETE));
        }
        self.pending = Some((id, !text.is_empty()));
        self.saw_assistant = false;
        self.archive.add("user", text, at)
    }
    fn assistant(&mut self, source_parent: Option<&str>, text: String, at: u64) -> io::Result<()> {
        let Some((parent, visible)) = &self.pending else {
            return Err(invalid(INCOMPLETE));
        };
        if source_parent.is_some_and(|id| id != parent) {
            return Err(invalid("inconsistent OpenCode assistant parent"));
        }
        self.saw_assistant = true;
        if *visible {
            self.archive.add("assistant", text, at)?;
        }
        Ok(())
    }
    fn end(&mut self) -> io::Result<()> {
        if self.pending.is_none() || !self.saw_assistant {
            return Err(invalid(INCOMPLETE));
        }
        self.pending = None;
        Ok(())
    }
}

fn read_v2(
    db: &Connection,
    sid: &str,
    fork_cutoff: Option<i64>,
    chat: &mut Conversation,
    budget: &mut Budget,
) -> io::Result<()> {
    let mut stmt = db
        .prepare(
            "SELECT seq,id,type,time_created,CASE WHEN length(CAST(data AS BLOB))<=?2 THEN data END
        FROM session_message WHERE session_id COLLATE BINARY=?1 ORDER BY seq LIMIT ?3",
        )
        .map_err(db_err)?;
    let mut rows = stmt
        .query(params![sid, MAX_RECORD, MAX_ROWS + 1])
        .map_err(db_err)?;
    let mut previous = None;
    let mut seen = HashSet::new();
    let mut previous_inherited = false;
    while let Some(row) = rows.next().map_err(db_err)? {
        let seq = row.get::<_, u64>(0).map_err(db_err)?;
        if previous.is_some_and(|prev| seq <= prev) {
            return Err(invalid("ambiguous OpenCode message ordering"));
        }
        previous = Some(seq);
        let msg = id(row, 1)?;
        let inherited = fork_cutoff.is_some_and(|end| end >= 0 && seq <= end as u64);
        if previous_inherited && !inherited && chat.pending.is_some() {
            return Err(invalid("OpenCode fork boundary splits an incomplete turn"));
        }
        previous_inherited = inherited;
        if inherited != lineage::copied_id(&msg).is_some() {
            return Err(invalid(
                "copied OpenCode message outside its verified fork boundary",
            ));
        }
        if !seen.insert(msg.clone()) {
            return Err(invalid("duplicate OpenCode message ID"));
        }
        let role = row
            .get_ref(2)
            .map_err(db_err)?
            .as_str()
            .map_err(io::Error::other)?;
        let at = row.get::<_, u64>(3).map_err(db_err)?;
        let v = budget.record(row, 4)?;
        consistent(&v, "sessionID", sid)?;
        consistent(&v, "id", &msg)?;
        match role {
            "user" => chat.user(msg, visible_text(&v, PROMPT_LIMIT)?, at)?,
            "assistant" => {
                if !v["error"].is_null()
                    || v["time"]
                        .get("completed")
                        .is_some_and(|t| t.as_u64().is_none())
                {
                    return Err(invalid(INCOMPLETE));
                }
                chat.assistant(parent_id(&v)?, visible_text(&v, RESULT_LIMIT)?, at)?;
            }
            "idle" if v["outcome"] == "succeeded" => chat.end()?,
            "idle" => {
                return Err(invalid(
                    "OpenCode session contains an unsuccessful or incomplete turn",
                ));
            }
            "system" => (),
            _ => return Err(invalid("unsupported OpenCode session message type")),
        }
    }
    Ok(())
}

enum ClassicRole {
    User,
    Assistant {
        parent: Option<String>,
        terminal: bool,
    },
    System,
}
impl ClassicRole {
    fn read(data: &Value) -> io::Result<Self> {
        match data["role"].as_str() {
            Some("user") => Ok(Self::User),
            Some("system") => Ok(Self::System),
            Some("assistant") => {
                if !data["error"].is_null() || data["time"]["completed"].as_u64().is_none() {
                    return Err(invalid(INCOMPLETE));
                }
                let terminal = match data["finish"].as_str() {
                    Some("tool-calls") => false,
                    Some("stop" | "length" | "content-filter") => true,
                    _ => return Err(invalid("unsupported classic OpenCode completion state")),
                };
                Ok(Self::Assistant {
                    parent: parent_id(data)?.map(str::to_owned),
                    terminal,
                })
            }
            _ => Err(invalid("unsupported classic OpenCode message role")),
        }
    }
}

struct ClassicMessage {
    id: String,
    role: ClassicRole,
    visible: bool,
    at: u64,
    text: String,
}

fn read_classic(
    db: &Connection,
    sid: &str,
    chat: &mut Conversation,
    budget: &mut Budget,
) -> io::Result<()> {
    if !regular(db, "message")? || !regular(db, "part")? {
        return Err(invalid("missing classic OpenCode message or part table"));
    }
    let mut messages = Vec::new();
    let mut positions = HashMap::new();
    let mut stmt = db
        .prepare(
            "SELECT id,time_created,CASE WHEN length(CAST(data AS BLOB))<=?2 THEN data END
        FROM message WHERE session_id COLLATE BINARY=?1 ORDER BY rowid LIMIT ?3",
        )
        .map_err(db_err)?;
    let mut rows = stmt
        .query(params![sid, MAX_RECORD, MAX_ROWS + 1])
        .map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let msg = id(row, 0)?;
        let at = row.get::<_, u64>(1).map_err(db_err)?;
        let data = budget.record(row, 2)?;
        consistent(&data, "sessionID", sid)?;
        consistent(&data, "id", &msg)?;
        if positions.insert(msg.clone(), messages.len()).is_some() {
            return Err(invalid("duplicate classic OpenCode message ID"));
        }
        messages.push(ClassicMessage {
            id: msg,
            role: ClassicRole::read(&data)?,
            visible: !hidden(&data),
            at,
            text: String::new(),
        });
    }
    let mut stmt = db
        .prepare(
            "SELECT message_id,CASE WHEN length(CAST(data AS BLOB))<=?2 THEN data END
        FROM part WHERE session_id COLLATE BINARY=?1 ORDER BY rowid LIMIT ?3",
        )
        .map_err(db_err)?;
    let mut rows = stmt
        .query(params![sid, MAX_RECORD, MAX_ROWS + 1 - budget.rows])
        .map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let key = id(row, 0)?;
        let msg = &mut messages[*positions
            .get(&key)
            .ok_or_else(|| invalid("classic OpenCode part is missing its message"))?];
        let data = budget.record(row, 1)?;
        consistent(&data, "sessionID", sid)?;
        consistent(&data, "messageID", &key)?;
        if msg.visible
            && let Some(part) = text_part(&data)?
        {
            let limit = match msg.role {
                ClassicRole::User => PROMPT_LIMIT,
                ClassicRole::Assistant { .. } => RESULT_LIMIT,
                ClassicRole::System => continue,
            };
            append_text(&mut msg.text, part, limit)?;
        }
    }
    for msg in messages {
        match msg.role {
            ClassicRole::User => chat.user(msg.id, msg.text, msg.at)?,
            ClassicRole::Assistant { parent, terminal } => {
                chat.assistant(parent.as_deref(), msg.text, msg.at)?;
                if terminal {
                    chat.end()?;
                }
            }
            ClassicRole::System => (),
        }
    }
    Ok(())
}

pub(super) fn read(path: &Path, sid: &str) -> io::Result<Archive> {
    if !super::super::opencode::session_id(sid) {
        return Err(invalid("invalid OpenCode source session ID"));
    }
    super::sqlite::read_snapshot(path, |db| {
        let v2 = session_exists(db, "session_v2", sid)?;
        let classic = session_exists(db, "session", sid)?;
        let (table, branch_check) = match (v2, classic) {
            (true, false) => ("session_v2", "0"),
            (false, true) => ("session", "parent_id IS NOT NULL OR revert IS NOT NULL"),
            (false, false) => return Err(invalid("OpenCode source session was not found")),
            (true, true) => {
                return Err(invalid("ambiguous session in both OpenCode SQLite layouts"));
            }
        };
        let query = format!(
            "SELECT time_created, substr(title,1,512), {branch_check}
             FROM {table} WHERE id COLLATE BINARY=?"
        );
        let (created, title, branched): (u64, Option<String>, bool) = db
            .query_row(&query, [sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|_| invalid("unsupported OpenCode session metadata schema"))?;
        if branched {
            return Err(invalid(
                "forked, child and reverted OpenCode sessions require lineage reconstruction",
            ));
        }
        let mut a = Archive::new(Provider::OpenCode, "opencode-sqlite");
        a.source.session_id = sid.into();
        a.source.provider_session_id = Some(sid.into());
        a.title = title;
        a.created = Some(created);
        let mut chat = Conversation {
            archive: a,
            pending: None,
            saw_assistant: false,
        };
        let mut budget = Budget::default();
        if v2 {
            let timing_columns: i64 = db.query_row(
                "SELECT count(*) FROM pragma_table_info('session_v2') WHERE name IN ('time_busy','time_idle')",
                [], |r| r.get(0),
            ).map_err(db_err)?;
            if timing_columns != 0 {
                if timing_columns != 2 {
                    return Err(invalid("unsupported OpenCode session timing metadata"));
                }
                let busy: bool = db.query_row(
                    "SELECT time_busy IS NOT NULL AND (time_idle IS NULL OR time_busy > time_idle)
                     FROM session_v2 WHERE id COLLATE BINARY=?", [sid], |r| r.get(0),
                ).map_err(db_err)?;
                if busy {
                    return Err(invalid(INCOMPLETE));
                }
            }
            if !regular(db, "session_message")? {
                return Err(invalid("missing OpenCode 2 session_message table"));
            }
            let (lineage, cutoff) = lineage::read(db, sid, &mut budget)?;
            chat.archive.source.lineage = lineage;
            read_v2(db, sid, cutoff, &mut chat, &mut budget)?;
        } else {
            read_classic(db, sid, &mut chat, &mut budget)?;
        }
        if chat.pending.is_some() {
            return Err(invalid(INCOMPLETE));
        }
        Ok(chat.archive)
    })
}
