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
}

pub enum Change {
    Rename(String),
    Regenerate,
    Clear,
}

fn present(db: &Connection) -> io::Result<bool> {
    db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='native_chat_titles')")
        .and_then(|mut q|q.query_row([],|r|r.get(0))).map_err(db_err)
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
    let (title, revision) = label.unwrap_or((None, 0));
    Ok(Title {
        title,
        revision,
        editable,
    })
}

fn derive(db: &Connection, id: Uuid) -> io::Result<String> {
    let mut q=db.prepare("SELECT substr(prompt,1,65536) FROM turns WHERE chat=?1 AND prompt!='' ORDER BY number LIMIT 16").map_err(db_err)?;
    let mut prompts = q.query([id.to_string()]).map_err(db_err)?;
    while let Some(row) = prompts.next().map_err(db_err)? {
        let text: String = row.get(0).map_err(db_err)?;
        if let Some(title) = vault_titles::display_title(&text) {
            return Ok(title);
        }
    }
    Err(invalid(
        "No visible user prompt is available to name this chat",
    ))
}

impl Chats {
    pub fn chat_title(&self, id: Uuid) -> io::Result<Title> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        read(&tx, id)
    }
    pub fn change_title(&self, id: Uuid, expected: u64, change: Change) -> io::Result<Title> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let old = read(&tx, id)?;
        if !old.editable {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if old.revision != expected {
            return Err(invalid(
                "The conversation title changed. Read its revision again.",
            ));
        }
        let title = match change {
            Change::Clear => None,
            Change::Regenerate => Some(derive(&tx, id)?),
            Change::Rename(name) => {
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
        if old.title == title {
            return Ok(old);
        }
        let revision = old
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Title revision exhausted"))?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS native_chat_titles(
                chat TEXT PRIMARY KEY,label TEXT,revision INTEGER NOT NULL CHECK(revision>0)
             )",
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO native_chat_titles(chat,label,revision) VALUES(?1,?2,?3)
             ON CONFLICT(chat) DO UPDATE SET label=excluded.label,revision=excluded.revision",
            params![id.to_string(), title, revision],
        )
        .map_err(db_err)?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='chat_search_control')",[],|row|row.get::<_,bool>(0)).map_err(db_err)?{
            tx.execute("UPDATE chat_search_control SET generation=generation+1 WHERE enabled=1",[]).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(Title {
            title,
            revision,
            editable: true,
        })
    }
}
