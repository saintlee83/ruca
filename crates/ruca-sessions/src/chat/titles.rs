//! Owner labels for native conversations. A side table keeps v8 profiles
//! readable by clients which predate naming. Clearing a label retains its
//! revision so an old writer cannot mistake it for an unlabeled new chat.
use super::*;
use rusqlite::{Transaction, TransactionBehavior};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Title {
    pub title: Option<String>,
    pub revision: u64,
    pub editable: bool,
    /// A name someone typed, which naming by an agent leaves alone. Clients need no new field.
    #[serde(skip)]
    pub typed: bool,
}

pub enum Change {
    Rename(String),
    /// A name an agent wrote. It never takes the place of a typed one.
    Generated(String),
    Regenerate,
    Clear,
}

fn has(db: &Connection, table: &str) -> io::Result<bool> {
    db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)")
        .and_then(|mut q| q.query_row([table], |r| r.get(0)))
        .map_err(db_err)
}

fn present(db: &Connection) -> io::Result<bool> {
    has(db, "native_chat_titles")
}

/// The revision whose label was generated. An older client that renames the chat only moves
/// the label's revision, so its name still counts as typed.
fn generated(db: &Connection, id: Uuid) -> io::Result<Option<u64>> {
    if !has(db, "native_chat_generated_titles")? {
        return Ok(None);
    }
    db.query_row(
        "SELECT revision FROM native_chat_generated_titles WHERE chat=?",
        [id.to_string()],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_err)
}

/// All read paths use the same optional projection against the chats alias c.
/// No user data enters this SQL fragment.
pub(super) fn select(db: &Connection, sql: &str) -> io::Result<String> {
    Ok(sql.replace(
        ":native_title",
        if present(db)? {
            "(SELECT n.label FROM native_chat_titles n WHERE n.chat=c.id)"
        } else {
            "NULL"
        },
    ))
}

fn editable(db: &Connection, id: Uuid) -> io::Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM chat_imports WHERE chat=?1
              UNION ALL SELECT 1 FROM bot_work WHERE chat=?1
              UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
              UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=?1
              UNION ALL SELECT 1 FROM run_workers WHERE chat=?1)
         FROM chats WHERE id=?1",
        [id.to_string()],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_err)?
    .ok_or_else(|| io::ErrorKind::NotFound.into())
}

fn read(db: &Connection, id: Uuid) -> io::Result<Title> {
    let editable = editable(db, id)?;
    let label = if present(db)? {
        db.query_row(
            "SELECT label,revision FROM native_chat_titles WHERE chat=?",
            [id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_err)?
    } else {
        None
    };
    let (title, revision): (Option<String>, u64) = label.unwrap_or((None, 0));
    Ok(Title {
        typed: title.is_some() && generated(db, id)? != Some(revision),
        title,
        revision,
        editable,
    })
}

fn first_prompt(db: &Connection, id: Uuid, max: usize) -> io::Result<String> {
    let mut q=db.prepare("SELECT substr(prompt,1,65536) FROM turns WHERE chat=?1 AND prompt!='' ORDER BY number LIMIT 16").map_err(db_err)?;
    let mut prompts = q.query([id.to_string()]).map_err(db_err)?;
    while let Some(row) = prompts.next().map_err(db_err)? {
        let text: String = row.get(0).map_err(db_err)?;
        if let Some(title) = vault_titles::display_text(&text, max) {
            return Ok(title);
        }
    }
    Err(invalid(
        "No visible user prompt is available to name this chat",
    ))
}

fn write(db: &Connection, id: Uuid, label: Option<&str>, revision: u64) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_chat_titles(
            chat TEXT PRIMARY KEY,label TEXT,revision INTEGER NOT NULL CHECK(revision>0)
         )",
    )
    .map_err(db_err)?;
    db.execute(
        "INSERT INTO native_chat_titles(chat,label,revision) VALUES(?1,?2,?3)
         ON CONFLICT(chat) DO UPDATE SET label=excluded.label,revision=excluded.revision",
        params![id.to_string(), label, revision],
    )
    .map_err(db_err)?;
    Ok(())
}

/// A search over the chats reads them again.
fn relisted(db: &Connection) -> io::Result<()> {
    if has(db, "chat_search_control")? {
        db.execute(
            "UPDATE chat_search_control SET generation=generation+1 WHERE enabled=1",
            [],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

/// Names a chat that loses the bot or group its name came from. One it was given stays.
/// Caller holds the transaction.
pub(super) fn keep(db: &Connection, id: Uuid, name: &str) -> io::Result<()> {
    let old = read(db, id)?;
    if old.title.is_none()
        && let Some(name) = vault_titles::display_text(name, 96)
    {
        write(db, id, Some(&name), old.revision + 1)?;
        relisted(db)?;
    }
    Ok(())
}

/// What the lists call one of the user's own chats: its label, or else its first message.
pub(super) fn shown(db: &Connection, id: Uuid) -> io::Result<Option<String>> {
    let label = read(db, id)?.title;
    Ok(label.or_else(|| first_prompt(db, id, 60).ok()))
}

/// Names a fork as Orca does: after its source, behind a mark. An agent may name it later.
/// Caller holds the transaction.
pub(super) fn fork(db: &Connection, source: Uuid, id: Uuid) -> io::Result<()> {
    const MARK: &str = "Fork · ";
    let Some(name) = shown(db, source)? else {
        return Ok(());
    };
    let name = format!("{MARK}{}", name.strip_prefix(MARK).unwrap_or(&name));
    found(db, id, &name)
}

/// Gives a new chat the name of what it was made from. An agent may name it later.
/// Caller holds the transaction.
pub(super) fn found(db: &Connection, id: Uuid, name: &str) -> io::Result<()> {
    if let Some(name) = vault_titles::display_title(name) {
        write(db, id, Some(&name), 1)?;
        mark_generated(db, id, 1)?;
        relisted(db)?;
    }
    Ok(())
}

fn mark_generated(db: &Connection, id: Uuid, revision: u64) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_chat_generated_titles(
            chat TEXT PRIMARY KEY,revision INTEGER NOT NULL
         )",
    )
    .map_err(db_err)?;
    db.execute(
        "INSERT INTO native_chat_generated_titles(chat,revision) VALUES(?1,?2)
         ON CONFLICT(chat) DO UPDATE SET revision=excluded.revision",
        params![id.to_string(), revision],
    )
    .map_err(db_err)?;
    Ok(())
}

/// How many messages of a chat are looked through for what the work is.
const LOOKED_THROUGH: usize = 16;

/// What the user wrote of a prompt, as an agent is asked to name something after it.
fn written(prompt: &str) -> Option<String> {
    vault_titles::display_text(prompt, 4000)
}

impl Chats {
    pub fn chat_title(&self, id: Uuid) -> io::Result<Title> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        read(&tx, id)
    }
    /// What an agent names the chat from, as in Orca its first message alone, and the title's
    /// revision to give the name with. `first` asks for a chat never named, on its first
    /// message, and finds none otherwise.
    pub fn naming_prompt(&self, id: Uuid, first: bool) -> io::Result<Option<(String, u64)>> {
        let title = self.chat_title(id)?;
        if first {
            if !title.editable || title.revision != 0 || self.history(id, None, 2)?.len() != 1 {
                return Ok(None);
            }
        } else if !title.editable {
            return Err(invalid("This chat's name comes from its source."));
        } else if title.typed {
            return Err(invalid("You named this chat, so its name was kept."));
        }
        Ok(Some((first_prompt(&self.db, id, 4000)?, title.revision)))
    }
    /// The message just sent to this chat, if it is the first that says what the work is: its
    /// last one, or the one its queue starts with. None in a chat too long to be looked through.
    pub fn work_prompt(
        &self,
        id: Uuid,
        tells: impl Fn(&str) -> bool,
    ) -> io::Result<Option<String>> {
        let mut said = self.opening(id)?;
        if said.len() > LOOKED_THROUGH {
            return Ok(None);
        }
        let telling = |text: String| written(&text).filter(|text| tells(text));
        let last = said.pop().and_then(telling);
        Ok(last.filter(|_| !said.into_iter().any(|text| telling(text).is_some())))
    }
    /// The first message of the chats in `cwd` that says what the work is, from the oldest chat
    /// on. `cwd` is spelled as for [`Self::list_in`].
    pub fn first_work_in(
        &self,
        cwd: &Path,
        tells: impl Fn(&str) -> bool,
    ) -> io::Result<Option<String>> {
        for chat in self.list_in(cwd)?.iter().rev() {
            let said = self.opening(chat.id)?.into_iter().take(LOOKED_THROUGH);
            if let Some(first) = said
                .filter_map(|text| written(&text))
                .find(|text| tells(text))
            {
                return Ok(Some(first));
            }
        }
        Ok(None)
    }
    /// The messages a chat begins with, up to one more than are looked through, or before the
    /// first of them the one its queue starts with.
    fn opening(&self, id: Uuid) -> io::Result<Vec<String>> {
        let read = |sql: &str, most: usize| -> io::Result<Vec<String>> {
            let mut q = self.db.prepare(sql).map_err(db_err)?;
            let rows = q
                .query_map(params![id.to_string(), most], |r| r.get(0))
                .map_err(db_err)?;
            rows.collect::<Result<_, _>>().map_err(db_err)
        };
        let said = read(
            "SELECT substr(prompt,1,65536) FROM turns WHERE chat=?1 ORDER BY number LIMIT ?2",
            LOOKED_THROUGH + 1,
        )?;
        if !said.is_empty() {
            return Ok(said);
        }
        read(
            "SELECT substr(prompt,1,65536) FROM chat_prompts WHERE chat=?1 ORDER BY created,id LIMIT ?2",
            1,
        )
    }
    pub fn change_title(&self, id: Uuid, expected: u64, change: Change) -> io::Result<Title> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let old = read(&tx, id)?;
        if !old.editable {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let written = matches!(change, Change::Generated(_));
        if old.revision != expected || (written && old.typed) {
            return Err(invalid(if written {
                "The chat was renamed meanwhile, so its new name was kept."
            } else {
                "The conversation title changed. Read its revision again."
            }));
        }
        let generated = written || matches!(change, Change::Regenerate);
        let title = match change {
            Change::Clear => None,
            Change::Regenerate => Some(first_prompt(&tx, id, 96)?),
            Change::Rename(name) | Change::Generated(name) => {
                if name.chars().any(char::is_control) || name.encode_utf16().count() > 96 {
                    return Err(invalid("Use a single-line title of up to 96 UTF-16 units"));
                }
                let clean = name.split_whitespace().collect::<Vec<_>>().join(" ");
                if vault_titles::display_title(&clean).as_deref() != Some(&clean) {
                    return Err(invalid(
                        "Supply a visible conversation title without provider markup",
                    ));
                }
                Some(clean)
            }
        };
        // Typing the very name an agent gave still makes it the user's.
        if old.title == title && (old.typed || generated || title.is_none()) {
            return Ok(old);
        }
        let revision = old
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Title revision exhausted"))?;
        write(&tx, id, title.as_deref(), revision)?;
        if generated {
            mark_generated(&tx, id, revision)?;
        }
        relisted(&tx)?;
        tx.commit().map_err(db_err)?;
        Ok(Title {
            typed: title.is_some() && !generated,
            title,
            revision,
            editable: true,
        })
    }
}
