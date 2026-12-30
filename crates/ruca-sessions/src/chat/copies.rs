//! An owner can add files to an item comment or an automation. Store the
//! selected bytes in the same transaction as that exact revision. An
//! automation has no permission to read the original file again later.
mod scheduled;

pub use scheduled::Changes;

use super::{
    Chats, Connection, Uuid, attachments, db_err, files, invalid,
    items::{Change, Receipt},
};
use ring::digest::{SHA256, digest};
use rusqlite::{Transaction, TransactionBehavior, params};
use std::{io, sync::Arc};

pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS owner_file_copies(
            kind TEXT NOT NULL, owner TEXT NOT NULL, id TEXT PRIMARY KEY,
            name TEXT NOT NULL, sha BLOB NOT NULL, body BLOB NOT NULL);
         CREATE INDEX IF NOT EXISTS owner_copy_list ON owner_file_copies(kind,owner);
         CREATE TRIGGER IF NOT EXISTS item_copy_removed AFTER DELETE ON bot_item_events
         BEGIN DELETE FROM owner_file_copies WHERE kind='item' AND owner=OLD.request; END;
         CREATE TABLE IF NOT EXISTS schedule_copy_destinations(
            schedule TEXT PRIMARY KEY, destination_hash TEXT NOT NULL);
         CREATE TRIGGER IF NOT EXISTS schedule_copy_removed AFTER DELETE ON bot_schedules
         BEGIN DELETE FROM owner_file_copies WHERE kind='schedule' AND owner=OLD.id;
               DELETE FROM schedule_copy_destinations WHERE schedule=OLD.id;
               DELETE FROM schedule_copy_reviews WHERE run IN
                   (SELECT chat FROM scheduled_work WHERE schedule=OLD.id); END;
         CREATE TABLE IF NOT EXISTS schedule_copy_reviews(
            run TEXT PRIMARY KEY, copies TEXT NOT NULL);
         CREATE TRIGGER IF NOT EXISTS schedule_copy_review_removed AFTER DELETE ON scheduled_work
         BEGIN DELETE FROM schedule_copy_reviews WHERE run=OLD.chat; END;",
    )
    .map_err(db_err)
}

pub struct Upload {
    pub name: String,
    pub bytes: Arc<[u8]>,
}

/// A reference issued by a local item or automation read, never by the
/// text of a comment or prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    id: Uuid,
    name: String,
    size: u64,
    sha: Vec<u8>,
}

impl Saved {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    fn matches(&self, upload: &Upload) -> bool {
        self.name == upload.name
            && self.size == upload.bytes.len() as u64
            && self.sha == digest(&SHA256, &upload.bytes).as_ref()
    }
}

fn changed() -> io::Error {
    invalid("An attached copy changed. Reload the item or automation and review its files.")
}

pub(super) fn stored(db: &Connection, kind: &str, owner: &str) -> io::Result<Vec<Saved>> {
    let mut query = db
        .prepare_cached(
            "SELECT id,name,length(body),sha FROM owner_file_copies
         WHERE kind=?1 AND owner=?2 ORDER BY rowid LIMIT ?3",
        )
        .map_err(db_err)?;
    let mut rows = query
        .query(params![kind, owner, files::MAX + 1])
        .map_err(db_err)?;
    let mut files = vec![];
    while let Some(row) = rows.next().map_err(db_err)? {
        let copy = Saved {
            id: row
                .get::<_, String>(0)
                .map_err(db_err)?
                .parse()
                .map_err(io::Error::other)?,
            name: row.get(1).map_err(db_err)?,
            size: row.get(2).map_err(db_err)?,
            sha: row.get(3).map_err(db_err)?,
        };
        if files.len() == files::MAX || copy.size > attachments::MAX_BYTES || copy.sha.len() != 32 {
            return Err(changed());
        }
        files.push(copy);
    }
    Ok(files)
}

fn put(db: &Connection, kind: &str, owner: Uuid, uploads: &[Upload]) -> io::Result<()> {
    if uploads.len() > files::MAX {
        return Err(invalid("Choose up to 16 different files"));
    }
    if uploads.is_empty() {
        return Ok(());
    }
    let mut available = attachments::free(db)?;
    for file in uploads {
        let name = &file.name;
        let size = file.bytes.len() as u64;
        if name.trim().is_empty()
            || name.len() > 255
            || name.contains(['/', '\\', ':'])
            || matches!(name.as_str(), "." | "..")
            || files::name(name) != *name
            || size > attachments::MAX_BYTES
        {
            return Err(invalid(
                "Choose a regular file up to 50 MB with a readable name.",
            ));
        }
        available = available
            .checked_sub(size)
            .ok_or_else(|| invalid("Free up disk space before attaching these files."))?;
        db.execute(
            "INSERT INTO owner_file_copies(kind,owner,id,name,sha,body) VALUES(?,?,?,?,?,?)",
            params![
                kind,
                owner.to_string(),
                Uuid::new_v4().to_string(),
                name,
                digest(&SHA256, &file.bytes).as_ref(),
                &*file.bytes
            ],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

impl Chats {
    /// Only a previously issued reference can be used for preview.
    pub fn read_copy(&self, copy: &Saved) -> io::Result<Vec<u8>> {
        let bytes: Vec<u8> = self
            .db
            .query_row(
                "SELECT body FROM owner_file_copies
             WHERE id=?1 AND name=?2 AND length(body)=?3 AND sha=?4",
                params![copy.id.to_string(), copy.name, copy.size, copy.sha],
                |r| r.get(0),
            )
            .map_err(|_| changed())?;
        if digest(&SHA256, &bytes).as_ref() != copy.sha {
            return Err(changed());
        }
        Ok(bytes)
    }

    /// Saving a comment does not start a turn or change the item's status.
    pub fn comment_with_files(
        &self,
        bot: Uuid,
        number: u64,
        expected: u64,
        request: Uuid,
        text: String,
        files: &[Upload],
    ) -> io::Result<Receipt> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let known: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_item_events WHERE request=?)",
                [request.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let change = Change::OwnerComment { number, text };
        let result = self.apply_item(&tx, bot, request, Some(expected), change, None)?;
        if known {
            let kept = stored(&tx, "item", &request.to_string())?;
            if kept.len() != files.len()
                || !kept
                    .iter()
                    .zip(files)
                    .all(|(copy, file)| copy.matches(file))
            {
                return Err(invalid(
                    "Request ID already belongs to a different comment.",
                ));
            }
        } else {
            put(&tx, "item", request, files)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
