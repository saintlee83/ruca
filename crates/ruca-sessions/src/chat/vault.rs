//! Owner-only search and handoff of text already stored in this profile.
pub mod handoff;
pub mod lifecycle;
pub mod listing;
pub mod outside;
pub mod runtime_search;
mod search_control;
use super::*;
use rusqlite::Transaction;
use serde::ser::{Error as _, SerializeSeq};
use unicode_normalization::{UnicodeNormalization, is_nfc};

fn scope_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(target_os = "macos")]
    for (short, real) in [
        ("/var", "/private/var"),
        ("/tmp", "/private/tmp"),
        ("/etc", "/private/etc"),
    ] {
        // Only resolve fixed system links, never a directory supplied by a remote caller.
        if let Ok(tail) = path.strip_prefix(short)
            && std::fs::canonicalize(short).is_ok_and(|p| p == Path::new(real))
        {
            return Path::new(real).join(tail).into();
        }
    }
    #[cfg(windows)]
    let path = dunce::simplified(path);
    path.into()
}

fn scope_directories(paths: &[String]) -> Vec<std::borrow::Cow<'_, Path>> {
    paths
        .iter()
        .map(Path::new)
        .filter(|p| {
            p.is_absolute() && !p.components().any(|c| c == std::path::Component::ParentDir)
        })
        .map(scope_path)
        .collect()
}

#[derive(Serialize)]
pub struct Hit {
    pub chat: Uuid,
    pub turn: u64,
    pub provider: String,
    pub state: String,
    pub created_ms: u64,
    pub excerpt: String,
}

#[derive(Serialize)]
pub struct Page {
    pub hits: Vec<Hit>,
    pub next_before: Option<u64>,
}

#[derive(Serialize)]
pub struct IndexStatus {
    pub initialized: bool,
    pub dirty_turns: u64,
}

/// Hangul and accents in one character each, as they are typed. A name from a Mac's disk can have
/// them in parts, which are other letters to SQLite.
fn composed(text: String) -> String {
    if is_nfc(&text) {
        return text;
    }
    text.nfc().collect()
}

/// Keep punctuation and FTS operators literal. Only the final word is a prefix.
fn phrase(query: &str) -> String {
    let query = composed(query.trim().chars().take(512).collect());
    format!("\"{}\"*", query.replace('"', "\"\""))
}

/// `sql` with the time of chat `c`'s last message as `:updated`. A fork with none of its own is as
/// old as it is, not as the turns that came along.
fn dated(sql: &str) -> String {
    let last = format!(
        "coalesce((SELECT max(created) FROM turns t WHERE t.chat=c.id AND NOT {}),c.created)",
        rewind::COPIED
    );
    sql.replace(":updated", &last)
}

fn index_exists(db: &Connection) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='chat_search_fts' AND type='table')",
        [],
        |r| r.get(0),
    )
    .map_err(db_err)
}

/// Ends the index at once. Its texts go in steps, the first of them here: a large one is too much
/// for one transaction. [`Chats::index_messages`] takes the others.
fn drop_index(tx: &Transaction<'_>) -> io::Result<()> {
    tx.execute_batch(
        "
            DROP TRIGGER IF EXISTS chat_search_insert;
            DROP TRIGGER IF EXISTS chat_search_update;
            DROP TRIGGER IF EXISTS chat_search_delete;
            DROP TABLE IF EXISTS chat_search_dirty;
        ",
    )
    .map_err(db_err)?;
    if index_exists(tx)? {
        // The one before can still be on its way out.
        let sql = format!(
            "ALTER TABLE chat_search_fts RENAME TO chat_search_gone_{}",
            Uuid::new_v4().simple()
        );
        tx.execute_batch(&sql).map_err(db_err)?;
    }
    remove_old(tx, REMOVAL)?;
    search_control::changed(tx, None)
}

/// How long one transaction removes the texts of an index that was ended.
const REMOVAL: Duration = Duration::from_millis(50);

/// An index that was ended and is not all removed.
fn old_index(db: &Connection) -> io::Result<Option<String>> {
    db.query_row(
        "SELECT name FROM sqlite_schema WHERE name GLOB 'chat_search_gone_*'
         AND sql LIKE 'CREATE VIRTUAL TABLE%' LIMIT 1",
        [],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_err)
}

/// Freed space in the file must not keep what the index had copied. For this connection.
fn overwrite_freed(db: &Connection) -> io::Result<()> {
    db.execute_batch("PRAGMA secure_delete=ON").map_err(db_err)
}

/// Removes what is left of ended indexes, for about as long as `limit`. True if that was all.
fn remove_old(tx: &Transaction<'_>, limit: Duration) -> io::Result<bool> {
    overwrite_freed(tx)?;
    let begun = Instant::now();
    while let Some(old) = old_index(tx)? {
        for part in ["content", "data"] {
            let sql = format!(
                r#"DELETE FROM "{old}_{part}" WHERE id IN (SELECT id FROM "{old}_{part}" LIMIT 16)"#
            );
            while tx.execute(&sql, []).map_err(db_err)? > 0 {
                if begun.elapsed() >= limit {
                    return Ok(false);
                }
            }
        }
        tx.execute_batch(&format!(r#"DROP TABLE "{old}""#))
            .map_err(db_err)?;
    }
    Ok(true)
}

/// The most text and the most turns that one transaction brings into the index: the write lock is
/// then held for a moment, and an agent, another window or a command gets its turn.
const STEP_BYTES: u64 = 512 << 10;
const STEP_TURNS: usize = 1000;

/// From which turn on, the newest first, one step takes in what the index lacks, and whether that
/// is all of it. None if it lacks nothing.
fn next_step(db: &Connection) -> io::Result<Option<(u64, bool)>> {
    // Only the lengths are read here, not the texts. A turn at work does not count: it is written
    // again and again, and a long one would fill every step.
    let mut query = db
        .prepare(
            "SELECT turn,CASE WHEN state='running' THEN 0 ELSE
               coalesce(octet_length(prompt)+octet_length(answer)+octet_length(steps),0) END
             FROM chat_search_dirty LEFT JOIN turns ON number=turn ORDER BY turn DESC",
        )
        .map_err(db_err)?;
    let mut rows = query.query([]).map_err(db_err)?;
    let (mut from, mut turns, mut bytes) = (None, 0, 0);
    while let Some(row) = rows.next().map_err(db_err)? {
        let size: u64 = row.get(1).map_err(db_err)?;
        bytes += size;
        turns += 1;
        // The first that counts is taken in whatever its size.
        let full = turns > STEP_TURNS || bytes > STEP_BYTES && bytes > size;
        if let Some(from) = from.filter(|_| full) {
            return Ok(Some((from, false)));
        }
        from = Some(row.get(0).map_err(db_err)?);
    }
    Ok(from.map(|from| (from, true)))
}

/// Brings one step of what the index lacks into it. True if it lacks nothing afterwards. A new
/// index begins with every turn still to come, so one that was left half built says so itself.
fn refresh_index(tx: &Transaction<'_>) -> io::Result<bool> {
    search_control::refresh_allowed(tx)?;
    overwrite_freed(tx)?;
    let new = !index_exists(tx)?;
    if new {
        tx.execute_batch(
            "
            CREATE VIRTUAL TABLE chat_search_fts USING fts5(prompt,answer,tokenize='unicode61');
            CREATE TABLE chat_search_dirty(turn INTEGER PRIMARY KEY);
            CREATE TRIGGER chat_search_insert AFTER INSERT ON turns BEGIN
                INSERT OR IGNORE INTO chat_search_dirty VALUES(new.number); END;
            CREATE TRIGGER chat_search_update AFTER UPDATE OF prompt,answer ON turns BEGIN
                INSERT OR IGNORE INTO chat_search_dirty VALUES(new.number); END;
            CREATE TRIGGER chat_search_delete AFTER DELETE ON turns BEGIN
                INSERT OR IGNORE INTO chat_search_dirty VALUES(old.number); END;
        ",
        )
        .map_err(db_err)?;
    }
    // Old indexes contain the original spelling. Give the normalized index its own
    // cursor identity and bring in old turns in the same bounded steps as new ones.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_search_identity(id INTEGER PRIMARY KEY CHECK(id=1), token TEXT NOT NULL);",
    ).map_err(db_err)?;
    let current: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM chat_search_identity WHERE id=1 AND token GLOB 'nfc-*')",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    if new || !current {
        tx.execute_batch(
            "INSERT OR REPLACE INTO chat_search_identity VALUES(1,'nfc-'||lower(hex(randomblob(16))));
             INSERT OR IGNORE INTO chat_search_dirty SELECT number FROM turns ORDER BY number;",
        ).map_err(db_err)?;
    }
    let step = next_step(tx)?;
    if let Some((from, _)) = step {
        // Workers may stream the same answer repeatedly. Index its latest text once. A plain join
        // could read every turn from here on instead of the few that are to be indexed.
        tx.execute(
            "DELETE FROM chat_search_fts WHERE rowid IN
               (SELECT turn FROM chat_search_dirty WHERE turn>=?)",
            [from],
        )
        .map_err(db_err)?;
        index_as_shown(tx, from)?;
        tx.execute("DELETE FROM chat_search_dirty WHERE turn>=?", [from])
            .map_err(db_err)?;
    } else if !new {
        return Ok(true);
    }
    let complete = step.is_none_or(|(_, last)| last);
    search_control::changed(tx, complete.then(now))?;
    Ok(complete)
}

/// Index the words the user sees, including messages sent during a turn. The
/// original messages keep their spelling and the private context of mentions.
fn index_as_shown(tx: &Transaction<'_>, from: u64) -> io::Result<()> {
    let mut query = tx
        .prepare(
            r#"SELECT number,prompt,answer,
               CASE WHEN instr(steps,'"steer"') THEN (
                   SELECT json_group_array(json_extract(value,'$.target')) FROM json_each(steps)
                   WHERE json_extract(value,'$.steer') IS NOT NULL
               ) END
           FROM chat_search_dirty CROSS JOIN turns ON number=turn WHERE turn>=? ORDER BY turn"#,
        )
        .map_err(db_err)?;
    let mut insert = tx
        .prepare("INSERT INTO chat_search_fts(rowid,prompt,answer) VALUES(?,?,?)")
        .map_err(db_err)?;
    let mut rows = query.query([from]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let number: u64 = row.get(0).map_err(db_err)?;
        let mut prompt: String = row.get(1).map_err(db_err)?;
        let answer: String = row.get(2).map_err(db_err)?;
        if prompt.contains("[Ruca ") {
            prompt = mentions::shown(&prompt).into_owned();
        }
        if let Some(extra) = row.get::<_, Option<String>>(3).map_err(db_err)? {
            for message in serde_json::from_str::<Vec<String>>(&extra)? {
                prompt.push_str("\n\n");
                prompt.push_str(&mentions::shown(&message));
            }
        }
        insert
            .execute(params![number, composed(prompt), composed(answer)])
            .map_err(db_err)?;
    }
    Ok(())
}

pub enum HandoffScope {
    Recent(u16),
    Full,
}

#[derive(Serialize)]
pub struct Handoff {
    pub chat: Uuid,
    #[serde(serialize_with = "crate::serialize_path")]
    pub snapshot: PathBuf,
    pub included_turns: u64,
    pub omitted_older_turns: u64,
    pub omitted_unfinished_turns: u64,
    pub prompt: String,
}

impl Chats {
    pub fn search_status(&self) -> io::Result<IndexStatus> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let initialized = index_exists(&tx)?;
        let dirty_turns = if initialized {
            tx.query_row("SELECT count(*) FROM chat_search_dirty", [], |r| r.get(0))
                .map_err(db_err)?
        } else {
            0
        };
        Ok(IndexStatus {
            initialized,
            dirty_turns,
        })
    }

    /// Takes the index off the profile until the next search, and the copy of the sessions outside
    /// Ruca until the user wants that again.
    pub fn clear_search_index(&self) -> io::Result<()> {
        self.search_outside(false)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if index_exists(&tx)? {
            drop_index(&tx)?;
        }
        tx.commit().map_err(db_err)?;
        self.empty_log()
    }

    pub fn search(
        &self,
        query: &str,
        provider: Option<Provider>,
        cwd: Option<&Path>,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Page> {
        let query = query.trim();
        if query.len() > 512
            || !query.chars().any(char::is_alphanumeric)
            || query.chars().any(char::is_control)
        {
            return Err(invalid(
                "Enter a search phrase of up to 512 bytes containing a letter or digit",
            ));
        }
        if !(1..=100).contains(&limit) || before.is_some_and(|n| n == 0 || n > i64::MAX as u64) {
            return Err(invalid("Use a limit of 1–100 and a positive turn cursor"));
        }
        let cwd = cwd
            .map(|p| {
                let p = p.canonicalize()?;
                if !p.is_dir() {
                    return Err(invalid("Select a workspace directory"));
                }
                Ok(serde_json::to_vec(p.as_os_str())?)
            })
            .transpose()?;
        let phrase = phrase(query);
        let tx = loop {
            let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                .map_err(db_err)?;
            if refresh_index(&tx)? {
                break tx;
            }
            tx.commit().map_err(db_err)?;
            self.index_messages(|_, _| true)?;
        };
        let mut statement = tx.prepare("SELECT c.id,t.number,c.provider,t.state,t.created,
            substr(snippet(chat_search_fts,-1,'','','…',16),1,320)
            FROM chat_search_fts JOIN turns t ON t.number=chat_search_fts.rowid JOIN chats c ON c.id=t.chat
            WHERE chat_search_fts MATCH ?1 AND (?2 IS NULL OR c.provider=?2) AND (?3 IS NULL OR c.cwd=?3)
            AND (?4 IS NULL OR t.number<?4) ORDER BY t.number DESC LIMIT ?5").map_err(db_err)?;
        let mut rows = statement
            .query(params![
                phrase,
                provider.map(Provider::name),
                cwd,
                before,
                u32::from(limit) + 1
            ])
            .map_err(db_err)?;
        let mut hits = Vec::new();
        while let Some(r) = rows.next().map_err(db_err)? {
            hits.push(Hit {
                chat: r
                    .get::<_, String>(0)
                    .map_err(db_err)?
                    .parse()
                    .map_err(io::Error::other)?,
                turn: r.get(1).map_err(db_err)?,
                provider: r.get(2).map_err(db_err)?,
                state: r.get(3).map_err(db_err)?,
                created_ms: r.get(4).map_err(db_err)?,
                excerpt: r.get(5).map_err(db_err)?,
            });
        }
        drop(rows);
        drop(statement);
        tx.commit().map_err(db_err)?;
        let next_before = if hits.len() > usize::from(limit) {
            hits.pop();
            hits.last().map(|h| h.turn)
        } else {
            None
        };
        Ok(Page { hits, next_before })
    }

    pub fn handoff_snapshot(&self, chat: Uuid, scope: HandoffScope) -> io::Result<Handoff> {
        self.write_handoff(chat, scope, None)
    }

    fn write_handoff(
        &self,
        chat: Uuid,
        scope: HandoffScope,
        shared_folder: Option<&Path>,
    ) -> io::Result<Handoff> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let header = self.info(chat)?;
        let (settled,unfinished):(u64,u64)=tx.query_row(
            "SELECT count(*) FILTER (WHERE state IN ('completed','imported')),count(*) FILTER (WHERE state NOT IN ('completed','imported')) FROM turns WHERE chat=?",
            [chat.to_string()], |r| Ok((r.get(0)?,r.get(1)?))).map_err(db_err)?;
        let (included, omitted, unfinished, full) = match scope {
            HandoffScope::Recent(limit) => {
                if !(1..=32).contains(&limit) {
                    return Err(invalid(
                        "Use a handoff limit of 1–32 completed or imported turns",
                    ));
                }
                let included = settled.min(u64::from(limit));
                (included, settled - included, unfinished, false)
            }
            HandoffScope::Full => {
                let included = settled + unfinished;
                if included > 50_000 {
                    return Err(invalid("Full handoff exceeds 50,000 turns"));
                }
                let bytes:u64=tx.query_row("SELECT coalesce(sum(length(CAST(prompt AS BLOB))+length(CAST(answer AS BLOB))),0) FROM turns WHERE chat=?",
                    [chat.to_string()],|r|r.get(0)).map_err(db_err)?;
                if bytes > 64 * 1024 * 1024 {
                    return Err(invalid(
                        "Full handoff exceeds 64 MiB of stored conversation text",
                    ));
                }
                (included, 0, 0, true)
            }
        };
        if included == 0 {
            return Err(invalid("No eligible turns are available to hand off"));
        }
        let dir = shared_folder
            .map(Path::to_owned)
            .unwrap_or_else(|| self.store.root.join("handoffs"));
        private::directory(&dir)?;
        let name = if shared_folder.is_some() {
            chat
        } else {
            Uuid::new_v4()
        };
        let path = dir.join(format!("{name}.json"));
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        let snapshot = Snapshot {
            version: 1,
            chat,
            provider: header.provider,
            scope: if full { "full" } else { "recent" },
            omitted_older_turns: omitted,
            omitted_unfinished_turns: unfinished,
            turns: SnapshotTurns {
                db: &tx,
                chat,
                full,
                included,
            },
        };
        serde_json::to_writer(file.as_file_mut(), &snapshot)?;
        tx.commit().map_err(db_err)?;
        file.as_file().sync_all()?;
        if shared_folder.is_some() {
            file.persist(&path).map_err(|e| e.error)?;
        } else {
            file.persist_noclobber(&path).map_err(|e| e.error)?;
        }
        let location = path.to_str().map_or_else(
            || "named in the snapshot field".into(),
            |s| format!("at {s}"),
        );
        Ok(Handoff {
            chat,
            included_turns: included,
            omitted_older_turns: omitted,
            omitted_unfinished_turns: unfinished,
            prompt: format!(
                "Read the conversation snapshot {location} for background, then ask the owner for the next task."
            ),
            snapshot: path,
        })
    }
}

#[derive(Serialize)]
struct Snapshot<'a> {
    version: u8,
    chat: Uuid,
    provider: Provider,
    scope: &'static str,
    omitted_older_turns: u64,
    omitted_unfinished_turns: u64,
    turns: SnapshotTurns<'a>,
}

struct SnapshotTurns<'a> {
    db: &'a Connection,
    chat: Uuid,
    full: bool,
    included: u64,
}

// Stream in chronological order inside the same SQLite snapshot used to count the turns.
impl Serialize for SnapshotTurns<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let sql = if self.full {
            "SELECT number,state,prompt,answer,steps FROM turns WHERE chat=?1 ORDER BY number LIMIT ?2"
        } else {
            "SELECT number,state,prompt,answer,steps FROM turns WHERE number IN
                (SELECT number FROM turns WHERE chat=?1 AND state IN ('completed','imported') ORDER BY number DESC LIMIT ?2) ORDER BY number"
        };
        let mut q = self.db.prepare(sql).map_err(S::Error::custom)?;
        let message = |role: &str, mut text: String| {
            let cut = if self.full {
                None
            } else {
                text.char_indices().nth(2048).map(|(i, _)| i)
            };
            if let Some(end) = cut {
                text.truncate(end)
            }
            serde_json::json!({"role":role,"text":text,"truncated":cut.is_some()})
        };
        let turns = q
            .query_map(params![self.chat.to_string(), self.included], |r| {
                let steps: Vec<steps::Step> =
                    serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
                let shown = |text: String| mentions::shown(&text).into_owned();
                let mut messages = vec![message("user", shown(r.get(2)?))];
                let answer: String = r.get(3)?;
                let mut said = 0;
                for step in steps {
                    let Some(steer) = step.steer else { continue };
                    // What the agent had said when it read the message.
                    let until = steer.after.clamp(said, answer.len());
                    if let Some(part) = answer.get(said..until) {
                        said = until;
                        let part = part.trim_matches('\n');
                        if !part.is_empty() {
                            messages.push(message("assistant", part.into()));
                        }
                    }
                    messages.push(message("user", shown(step.target)));
                }
                let rest = match said {
                    0 => &*answer,
                    _ => answer[said..].trim_start_matches('\n'),
                };
                if said == 0 || !rest.is_empty() {
                    messages.push(message("assistant", rest.into()));
                }
                Ok(serde_json::json!({
                    "turn":r.get::<_,u64>(0)?,"state":r.get::<_,String>(1)?,"messages":messages
                }))
            })
            .map_err(S::Error::custom)?;
        let mut sequence = serializer.serialize_seq(Some(self.included as usize))?;
        for item in turns {
            sequence.serialize_element(&item.map_err(S::Error::custom)?)?
        }
        sequence.end()
    }
}
