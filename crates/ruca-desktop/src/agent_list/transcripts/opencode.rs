//! The sessions in OpenCode's own SQLite database, read without writing anything beside it.
use super::{File, home_folder, parse};
use ruca_sessions::chat::{
    import::opencode_text,
    opencode_store::{Database, beside},
};
use rusqlite::{OptionalExtension, Row};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The newest messages looked through for the preview; many hold only tools.
const MESSAGES: usize = 30;
/// A message or part of more bytes is left out of the preview.
pub(super) const PART: usize = 1024 * 1024;
const TEXT: usize = 16 * 1024;
/// The newest messages read for a chat. An answer has one for each of its steps.
const CHAT: usize = 400;
/// The most text of them.
const TOTAL: usize = 16 * PART;
/// The newest messages read for the search.
const SEARCHED: usize = 10_000;

/// One session of the database's list.
pub(super) struct Stored {
    database: Rc<Database>,
    /// In the tables of OpenCode 2.
    second: bool,
    pub(super) id: String,
    pub(super) directory: Option<String>,
    pub(super) title: Option<String>,
    pub(super) model: Option<String>,
    pub(super) created: u64,
    pub(super) updated: u64,
}

/// OpenCode's database, where one can be.
pub(crate) fn database() -> Option<PathBuf> {
    let database = home_folder(Some("XDG_DATA_HOME"), ".local/share")?.join("opencode/opencode.db");
    let named = std::env::var_os("OPENCODE_DB").filter(|name| !name.is_empty() && !cfg!(test));
    // As OpenCode reads it: a name in its folder, or a path.
    Some(match named {
        Some(name) => database.with_file_name(name),
        None => database,
    })
}

/// The size of the database with its log, and when something was last written to either.
pub(crate) fn written(path: &Path) -> io::Result<(u64, Option<SystemTime>)> {
    let meta = path.metadata()?;
    let log = fs::metadata(beside(path, "-wal")).ok();
    let log = log.map_or((0, None), |log| (log.len(), log.modified().ok()));
    Ok((meta.len() + log.0, meta.modified().ok().max(log.1)))
}

/// The messages of a session of OpenCode with their parts, from the newest `count` prompts on,
/// and whether these are too many or too long to read them all.
// shortcut: what the user took back with /undo stays until the next prompt. Follow the session's
// `revert` when someone misses it.
pub(crate) fn messages(path: &Path, id: String, count: usize) -> io::Result<(Vec<Value>, bool)> {
    let database = Rc::new(Database::open(path)?);
    let second = database.second(&id).map_err(io::Error::other)?;
    if !second {
        database
            .sqlite
            .query_row("SELECT 1 FROM session WHERE id = ?1", [&id], |_| Ok(()))
            .optional()
            .map_err(io::Error::other)?
            .ok_or(io::ErrorKind::NotFound)?;
    }
    let session = Stored {
        database,
        second,
        id,
        directory: None,
        title: None,
        model: None,
        created: 0,
        updated: 0,
    };
    let (mut messages, mut prompts, mut size) = (Vec::new(), 0, 0);
    let long = |part: &Value| {
        let texts = [&part["text"], &part["state"]["output"]];
        texts.map(|text| text.as_str().map_or(0, str::len))
    };
    let parts = "'text', 'tool', 'compaction'";
    let read = session.each(false, CHAT, parts, |user, mut message| {
        // The second schema stores the role beside the JSON body.
        if second && message.is_object() {
            message["role"] = if user { "user" } else { "assistant" }.into();
        }
        prompts += usize::from(user);
        let parts = message["content"].as_array().into_iter().flatten();
        size += parts.flat_map(long).sum::<usize>();
        messages.push(message);
        prompts < count && size < TOTAL
    });
    read.map_err(io::Error::other)?;
    session.database.check()?;
    messages.reverse();
    let cut = prompts < count && (messages.len() == CHAT || size >= TOTAL);
    Ok((messages, cut))
}

/// A column's text; none for another kind of value.
fn text(row: &Row, column: usize) -> Option<String> {
    row.get(column).ok()
}

fn value(row: &Row, column: usize) -> Option<Value> {
    serde_json::from_str(row.get_ref(column).ok()?.as_str().ok()?).ok()
}

fn number(row: &Row, column: usize) -> u64 {
    row.get::<_, i64>(column)
        .ok()
        .and_then(|number| number.try_into().ok())
        .unwrap_or_default()
}

/// Every session ID the database holds, and its newest sessions that OpenCode lists itself: one
/// more than the `limit` when there are more.
pub(super) fn sessions(path: &Path, limit: usize) -> io::Result<(HashSet<String>, Vec<File>)> {
    // SQLite takes a negative number for no limit.
    let limit = i64::try_from(limit).map_or(-1, |limit| limit.saturating_add(1));
    let database = Rc::new(Database::open(path)?);
    let read = || -> rusqlite::Result<_> {
        let mut held = HashSet::new();
        let mut files = Vec::new();
        let second = database.has("session_v2", "id")?;
        for (table, count) in [
            (
                "session_v2",
                "session_message WHERE type IN ('user', 'assistant') AND",
            ),
            ("session", "message WHERE"),
        ] {
            if !database.has(table, "id")? {
                continue;
            }
            let mut ids = database
                .sqlite
                .prepare(&format!("SELECT id FROM {table}"))?;
            let mut rows = ids.query([])?;
            while let Some(row) = rows.next()? {
                held.extend(text(row, 0));
            }
            let model = if database.has(table, "model")? {
                "CASE WHEN json_valid(model) THEN json_extract(model, '$.id') ELSE model END"
            } else {
                "NULL"
            };
            // OpenCode 2 copies the sessions into its own table and leaves the old ones. One it
            // no longer has was deleted, unless OpenCode 1 wrote it after the copy.
            let mut left = String::new();
            if table == "session" && second {
                left += "AND NOT EXISTS (SELECT 1 FROM session_v2 WHERE id = s.id)";
                if database.has("kv", "time_updated")? {
                    left += " AND max(time_created, time_updated) > coalesce((SELECT time_updated
                        FROM kv WHERE key = 'migration.v1-v2'
                        AND json_extract(value, '$.phase') = 'completed'), -1)";
                }
            }
            let mut list = database.sqlite.prepare(&format!(
                "SELECT id, directory, title, {model}, time_created, time_updated,
                    (SELECT count(*) FROM {count} session_id = s.id)
                FROM {table} s WHERE parent_id IS NULL AND time_archived IS NULL {left}
                ORDER BY time_updated DESC LIMIT {limit}"
            ))?;
            let mut rows = list.query([])?;
            while let Some(row) = rows.next()? {
                let Some(id) = text(row, 0).filter(|id| parse::plain_id(id)) else {
                    continue;
                };
                let (created, updated) = (number(row, 4), number(row, 5));
                let updated = updated.max(created);
                files.push(File {
                    agent: "opencode",
                    path: path.join(&id),
                    size: number(row, 6),
                    modified: UNIX_EPOCH
                        .checked_add(Duration::from_millis(updated))
                        .unwrap_or(UNIX_EPOCH),
                    stored: Some(Stored {
                        database: database.clone(),
                        second: table == "session_v2",
                        id,
                        directory: text(row, 1),
                        title: text(row, 2),
                        model: text(row, 3),
                        created,
                        updated,
                    }),
                });
            }
        }
        Ok((held, files))
    };
    let found = read().map_err(io::Error::other)?;
    database.check()?;
    Ok(found)
}

impl Stored {
    pub(super) fn database(&self) -> &Path {
        &self.database.path
    }

    /// A few texts from the start of the conversation, or from its end, the last one first:
    /// whether the user said it, and what.
    pub(super) fn said(&self, start: bool) -> io::Result<Vec<(bool, String)>> {
        let read = self.read(start, MESSAGES, parse::PREVIEW, TEXT);
        let said = read.map_err(io::Error::other)?;
        self.database.check()?;
        Ok(said)
    }

    /// All texts of the conversation, up to what is searched of one.
    pub(super) fn whole(&self) -> io::Result<Vec<(bool, String)>> {
        let mut said = Vec::new();
        let mut size = 0;
        let read = self.each(false, SEARCHED, "'text'", |user, message| {
            let text = opencode_text(&message, usize::MAX).unwrap_or_default();
            size += text.len();
            said.push((user, text));
            size < parse::SAID
        });
        read.map_err(io::Error::other)?;
        self.database.check()?;
        said.reverse();
        Ok(said)
    }

    /// Looks through `limit` messages for `count` with a text, of which it takes `length` characters.
    fn read(
        &self,
        start: bool,
        limit: usize,
        count: usize,
        length: usize,
    ) -> rusqlite::Result<Vec<(bool, String)>> {
        let mut said = Vec::new();
        self.each(start, limit, "'text'", |user, message| {
            // The rule of the import, which refuses what it does not know.
            let text = opencode_text(&message, usize::MAX).unwrap_or_default();
            if !text.trim().is_empty() {
                said.push((user, text.chars().take(length).collect()));
            }
            said.len() < count
        })?;
        Ok(said)
    }

    /// Hands over up to `limit` messages with their parts of these `types`, and whether the user
    /// wrote each, until `take` has enough.
    fn each(
        &self,
        start: bool,
        limit: usize,
        types: &str,
        mut take: impl FnMut(bool, Value) -> bool,
    ) -> rusqlite::Result<()> {
        let order = if start { "ASC" } else { "DESC" };
        // Neither a huge nor a broken value is parsed.
        let json = "CASE WHEN octet_length(data) <= ?2 AND json_valid(data) THEN data END";
        let (messages, parts) = if self.second {
            (
                format!(
                    "SELECT id, type, {json} FROM session_message
                    WHERE session_id = ?1 AND type IN ('user', 'assistant')
                    ORDER BY seq {order} LIMIT {limit}"
                ),
                // OpenCode 2.4 moved the parts of an answer from the message to a table.
                self.database.has("session_part", "ordinal")?.then(|| {
                    format!(
                        "SELECT {json} FROM session_part
                        WHERE message_id = ?1 AND type IN ({types}) ORDER BY ordinal"
                    )
                }),
            )
        } else {
            (
                format!(
                    "SELECT id, json_extract(data, '$.role'), data
                    FROM (SELECT id, time_created, {json} AS data FROM message
                        WHERE id IN (SELECT id FROM message WHERE session_id = ?1
                            ORDER BY time_created {order}, id {order} LIMIT {limit}))
                    ORDER BY time_created {order}, id {order}"
                ),
                Some(format!(
                    // Its calls are told apart by the part, which has its ID beside the rest.
                    "SELECT json_set(data, '$.id', id)
                    FROM (SELECT id, {json} AS data FROM part WHERE message_id = ?1)
                    WHERE json_extract(data, '$.type') IN ({types}) ORDER BY id"
                )),
            )
        };
        let sqlite = &self.database.sqlite;
        // Tables of another release than these: the session is listed without its messages.
        let (Ok(mut messages), Ok(mut parts)) = (
            sqlite.prepare_cached(&messages),
            parts.map(|sql| sqlite.prepare_cached(&sql)).transpose(),
        ) else {
            return Ok(());
        };
        let mut rows = messages.query((&self.id, PART))?;
        while let Some(row) = rows.next()? {
            let user = match text(row, 1).as_deref() {
                Some("user") => true,
                Some("assistant") => false,
                _ => continue,
            };
            let (Some(id), Some(mut message)) = (text(row, 0), value(row, 2)) else {
                continue;
            };
            let bare = match message.get("content") {
                Some(content) => content.as_array().is_some_and(Vec::is_empty),
                None => message.get("text").is_none(),
            };
            if bare
                && message.is_object()
                && let Some(parts) = &mut parts
            {
                let mut content = Vec::new();
                let mut size = 0;
                let mut rows = parts.query((id, PART))?;
                while let Some(row) = rows.next()?
                    && size < PART
                {
                    size += row.get_ref(0)?.as_str().map_or(0, str::len);
                    content.extend(value(row, 0));
                }
                message["content"] = content.into();
            }
            if !take(user, message) {
                break;
            }
        }
        Ok(())
    }
}
