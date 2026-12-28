//! A short, exclusive edit protects a saved message even in a second
//! process that read the old queue before the editor acquired the hold.
use super::*;
use ring::digest::{SHA256, digest};
use rusqlite::{Transaction, TransactionBehavior};

const DURATION_MS: u64 = 45_000;

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum EditAction {
    Acquire,
    Renew,
    Release,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditHold {
    pub id: Uuid,
    pub revision: u32,
    pub expires_ms: u64,
}

#[derive(Debug)]
struct Held;
impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This queued message is being edited. Retry after the edit ends.")
    }
}
impl std::error::Error for Held {}
/// Distinguish a verified editor hold from other transient I/O failures.
pub fn is_edit_held(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock && error.get_ref().is_some_and(|e| e.is::<Held>())
}
pub(super) fn busy() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, Held)
}
pub(super) fn edit_error(error: rusqlite::Error) -> io::Error {
    if matches!(&error,rusqlite::Error::SqliteFailure(_,Some(text)) if text=="queue edit in progress")
    {
        busy()
    } else {
        db_err(error)
    }
}

fn installed(db: &Connection) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='chat_edit_holds')",
        [],
        |r| r.get(0),
    )
    .map_err(db_err)
}

// A side table and triggers keep existing v8 desktop and headless clients
// compatible. Install only on first use, in the same transaction as the hold.
// IGNORE is the admission path's existing zero-row (WouldBlock) response.
// ABORT also rolls back older multi-row reorder implementations on conflict.
fn install(db: &Connection) -> io::Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS chat_edit_holds(
            item TEXT PRIMARY KEY,chat TEXT NOT NULL,revision INTEGER NOT NULL,
            editor BLOB NOT NULL,expires INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS held_by_chat ON chat_edit_holds(chat);
        CREATE TRIGGER IF NOT EXISTS defer_held_prompt BEFORE INSERT ON turns
        WHEN EXISTS(SELECT 1 FROM chat_edit_holds WHERE item=NEW.session AND chat=NEW.chat
                    AND expires>unixepoch('subsec')*1000)
        BEGIN SELECT RAISE(IGNORE); END;
        CREATE TRIGGER IF NOT EXISTS protect_held_edit BEFORE UPDATE ON chat_prompts
        WHEN (OLD.revision!=NEW.revision OR OLD.prompt!=NEW.prompt OR OLD.image_ids!=NEW.image_ids)
          AND EXISTS(SELECT 1 FROM chat_edit_holds WHERE item=OLD.id AND expires>unixepoch('subsec')*1000)
        BEGIN SELECT RAISE(ABORT,'queue edit in progress'); END;
        CREATE TRIGGER IF NOT EXISTS protect_held_removal BEFORE DELETE ON chat_prompts
        WHEN EXISTS(SELECT 1 FROM chat_edit_holds WHERE item=OLD.id AND expires>unixepoch('subsec')*1000)
        BEGIN SELECT RAISE(ABORT,'queue edit in progress'); END;
        CREATE TRIGGER IF NOT EXISTS release_consumed_edit AFTER DELETE ON chat_prompts
        BEGIN DELETE FROM chat_edit_holds WHERE item=OLD.id; END;
    ").map_err(db_err)
}
fn key(edit: Uuid) -> io::Result<ring::digest::Digest> {
    if edit.get_version_num() != 4 || edit.get_variant() != uuid::Variant::RFC4122 {
        return Err(invalid("Supply a fresh random v4 edit UUID"));
    }
    Ok(digest(&SHA256, edit.as_bytes()))
}
fn changed() -> io::Error {
    invalid("Queued message or edit hold changed. Read the queue again.")
}
impl Chats {
    /// Active hold deadlines are public to chat readers. Only the holder knows the edit UUID.
    pub fn queue_holds(&self, chat: Uuid) -> io::Result<Vec<EditHold>> {
        if !installed(&self.db)? {
            return Ok(vec![]);
        }
        let mut q = self
            .db
            .prepare_cached(
                "SELECT h.item,h.revision,h.expires FROM chat_edit_holds h JOIN chat_prompts p
                ON p.id=h.item AND p.chat=h.chat AND p.revision=h.revision
              WHERE h.chat=?1 AND h.expires>?2 ORDER BY p.created,p.id",
            )
            .map_err(db_err)?;
        q.query_map(params![chat.to_string(), now()], |row| {
            let id: String = row.get(0)?;
            Ok(EditHold {
                id: id.parse().map_err(|_| rusqlite::Error::InvalidQuery)?,
                revision: row.get(1)?,
                expires_ms: row.get(2)?,
            })
        })
        .map_err(db_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db_err)
    }

    pub fn queue_hold(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        editor: Uuid,
        action: EditAction,
    ) -> io::Result<Option<EditHold>> {
        self.check_manual(chat)?;
        let key = key(editor)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        install(&tx)?;
        let current = now();
        let expires = current + DURATION_MS;
        let args = params![
            id.to_string(),
            chat.to_string(),
            revision,
            key.as_ref(),
            expires,
            current
        ];
        let changed_rows = match action {
            EditAction::Acquire => tx.execute(
                "INSERT INTO chat_edit_holds(item,chat,revision,editor,expires)
                 SELECT ?1,?2,?3,?4,?5 WHERE EXISTS(
                    SELECT 1 FROM chat_prompts WHERE id=?1 AND chat=?2 AND revision=?3)
                 ON CONFLICT(item) DO UPDATE SET editor=?4,revision=?3,expires=?5
                   WHERE chat=?2 AND (expires<=?6 OR (editor=?4 AND revision=?3))",
                args,
            ),
            EditAction::Renew => tx.execute(
                "UPDATE chat_edit_holds SET expires=?5
                 WHERE item=?1 AND chat=?2 AND revision=?3 AND editor=?4 AND expires>?6",
                args,
            ),
            EditAction::Release => tx.execute(
                "DELETE FROM chat_edit_holds
                 WHERE item=?1 AND chat=?2 AND revision=?3 AND editor=?4 AND expires>?5",
                params![
                    id.to_string(),
                    chat.to_string(),
                    revision,
                    key.as_ref(),
                    current
                ],
            ),
        }
        .map_err(db_err)?;
        if changed_rows != 1 {
            if self
                .queue_holds(chat)?
                .iter()
                .any(|row| row.id == id && row.revision == revision)
            {
                return Err(busy());
            }
            return Err(changed());
        }
        tx.commit().map_err(db_err)?;
        Ok(
            (!matches!(action, EditAction::Release)).then_some(EditHold {
                id,
                revision,
                expires_ms: expires,
            }),
        )
    }

    /// Save or delete and release the hold in a single commit. Invalid text,
    /// a stale revision or an expired lease cannot consume another editor's hold.
    pub fn queue_edit_held(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        editor: Uuid,
        prompt: Option<String>,
    ) -> io::Result<()> {
        self.queue_edit_held_with(chat, id, revision, editor, prompt, None)
    }

    /// The same, and the message then has these `images`, if there are any to be said.
    pub fn queue_edit_held_with(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        editor: Uuid,
        prompt: Option<String>,
        images: Option<&[Uuid]>,
    ) -> io::Result<()> {
        self.check_manual(chat)?;
        super::super::images::validate(&self.db, chat, images.unwrap_or_default())?;
        let key = key(editor)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if !installed(&tx)? {
            return Err(changed());
        }
        let deleted = tx
            .execute(
                "DELETE FROM chat_edit_holds
             WHERE item=?1 AND chat=?2 AND revision=?3 AND editor=?4 AND expires>?5",
                params![
                    id.to_string(),
                    chat.to_string(),
                    revision,
                    key.as_ref(),
                    now()
                ],
            )
            .map_err(db_err)?;
        if deleted != 1 {
            return Err(changed());
        }
        let files = self.change_queued(chat, id, revision, prompt, images)?;
        self.note_draft(&tx)?;
        tx.commit().map_err(db_err)?;
        self.discard_unused_attachments(chat, files);
        Ok(())
    }
}
