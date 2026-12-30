use super::{Chats, Uuid, db_err, invalid, now};
use ruca_workspace::diagnostics;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{io, path::Path};

/// Validate a temporary image without associating it with a chat or reading a clipboard.
pub fn temporary_image_suffix(bytes: &[u8]) -> io::Result<&'static str> {
    let (format, extension) = match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => (image::ImageFormat::Png, ".png"),
        Ok(image::ImageFormat::Jpeg) => (image::ImageFormat::Jpeg, ".jpg"),
        _ => return Err(invalid("Choose a PNG or JPEG image")),
    };
    super::images::check_image(bytes, format)?;
    Ok(extension)
}

pub const CHUNK: usize = 64 * 1024;
pub const WRITE_CHUNK: usize = 384 * 1024;
pub const READ_CHUNK: usize = 256 * 1024;
pub const MAX_BYTES: u64 = 50 * 1024 * 1024;
/// The most pictures that go with one message, which may have 8 MiB together.
pub const MAX_IMAGES: usize = 10;
/// What attachments leave free on the disk, for the messages themselves and for other programs.
pub(super) const SPARE: u64 = 256 * 1024 * 1024;
const MAX_UPLOADS: u64 = 4096;
/// Why a file that is not stored, or not any more, cannot be read.
pub const UNKNOWN: &str = "Unknown attachment in this chat";
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: Uuid,
    pub name: String,
    pub size: u64,
    pub received: u64,
    pub ready: bool,
    pub sha256: Option<String>,
}
const FIELDS: &str = "id,name,size,received,ready,sha";
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Attachment> {
    let id: String = r.get(0)?;
    Ok(Attachment {
        id: Uuid::parse_str(&id).map_err(|_| rusqlite::Error::InvalidQuery)?,
        name: r.get(1)?,
        size: r.get(2)?,
        received: r.get(3)?,
        ready: r.get(4)?,
        sha256: r.get(5)?,
    })
}
pub(super) fn get(db: &Connection, chat: Uuid, id: Uuid) -> io::Result<Attachment> {
    db.query_row(
        &format!("SELECT {FIELDS} FROM chat_attachments WHERE chat=?1 AND id=?2"),
        params![chat.to_string(), id.to_string()],
        row,
    )
    .optional()
    .map_err(db_err)?
    .ok_or_else(|| invalid(UNKNOWN))
}
/// Read the original bytes without applying any provider's format rules.
/// Check lengths before allocating and borrow each SQLite blob in place.
pub(super) fn verified_bytes(db: &Connection, item: &Attachment) -> io::Result<Vec<u8>> {
    if !item.ready || item.received != item.size || item.size > MAX_BYTES {
        return Err(invalid(
            "Attachment is incomplete or exceeds the storage limit.",
        ));
    }
    let expected = item.size as usize;
    let mut bytes = Vec::with_capacity(expected);
    let mut query = db
        .prepare("SELECT pos,data FROM chat_attachment_chunks WHERE id=? ORDER BY pos")
        .map_err(db_err)?;
    let mut rows = query.query([item.id.to_string()]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let offset: usize = row.get(0).map_err(db_err)?;
        let chunk = row
            .get_ref(1)
            .map_err(db_err)?
            .as_blob()
            .map_err(io::Error::other)?;
        if offset != bytes.len() || chunk.is_empty() || chunk.len() > expected - bytes.len() {
            return Err(invalid("Invalid stored attachment chunks"));
        }
        bytes.extend_from_slice(chunk);
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    if bytes.len() != expected || item.sha256 != Some(hex::encode(digest)) {
        return Err(invalid("Stored attachment integrity check failed"));
    }
    Ok(bytes)
}

pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS chat_attachments(id TEXT PRIMARY KEY,chat TEXT NOT NULL,name TEXT NOT NULL,size INTEGER NOT NULL,received INTEGER NOT NULL DEFAULT 0,ready INTEGER NOT NULL DEFAULT 0,sha TEXT,updated INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS attachments_by_chat ON chat_attachments(chat,id);
        CREATE TABLE IF NOT EXISTS chat_attachment_chunks(id TEXT NOT NULL,pos INTEGER NOT NULL,data BLOB NOT NULL,PRIMARY KEY(id,pos));").map_err(db_err)
}

/// What `added_schema` adds. `turns_steered`: the turns that messages were sent into, which have
/// those in their steps. `chat_unsent_files`: what was stored for a message that Ruca sends next,
/// and what a draft took in since, which stays.
pub(super) fn added(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS turns_steered ON turns(chat) WHERE instr(steps,'\"steer\":');
         CREATE TABLE IF NOT EXISTS chat_unsent_files(
            id TEXT PRIMARY KEY,drafted INTEGER NOT NULL DEFAULT 0);
         CREATE TRIGGER IF NOT EXISTS chat_unsent_file_gone AFTER DELETE ON chat_attachments
         BEGIN DELETE FROM chat_unsent_files WHERE id=OLD.id; END;",
    )
    .map_err(db_err)
}
#[cfg(test)]
thread_local! {
    /// Stands in for the free space of the real disk.
    pub(super) static DISK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn available(db: &Connection) -> u64 {
    #[cfg(test)]
    if let Some(bytes) = DISK.get() {
        return bytes;
    }
    let folder = db.path().and_then(|path| Path::new(path).parent());
    // Where the space cannot be read, a full disk refuses the write itself.
    folder
        .and_then(diagnostics::disk_space_at)
        .map_or(u64::MAX, |disk| disk.available)
}

/// The bytes that can still be stored: what the disk has, without what unfinished uploads claim.
pub(super) fn free(db: &Connection) -> io::Result<u64> {
    let sql = "SELECT coalesce(sum(size-received),0) FROM chat_attachments WHERE ready=0";
    let claimed: u64 = db.query_row(sql, [], |r| r.get(0)).map_err(db_err)?;
    Ok(available(db).saturating_sub(SPARE + claimed))
}

/// The bytes of all attachments of all chats.
pub(super) fn stored(db: &Connection) -> io::Result<u64> {
    let sql = "SELECT coalesce(sum(size),0) FROM chat_attachments";
    db.query_row(sql, [], |r| r.get(0)).map_err(db_err)
}

/// Removes the uploads that nobody went on with for a day.
pub(super) fn drop_stale(tx: &Connection) -> io::Result<()> {
    let stale = now().saturating_sub(24 * 3600 * 1000);
    tx.execute("DELETE FROM chat_attachment_chunks WHERE id IN (SELECT id FROM chat_attachments WHERE ready=0 AND updated<?1)",[stale]).map_err(db_err)?;
    tx.execute(
        "DELETE FROM chat_attachments WHERE ready=0 AND updated<?1",
        [stale],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Makes room for one file in the caller's transaction.
fn reserve(
    tx: &Connection,
    chat: Uuid,
    name: &str,
    size: u64,
    expected: Option<&str>,
) -> io::Result<Attachment> {
    if size > MAX_BYTES
        || name.trim() != name
        || name.is_empty()
        || matches!(name, "." | "..")
        || name.len() > 255
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || expected.is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid(
            "Choose a filename up to 255 bytes and an attachment up to 50 MiB; optional SHA-256 must have 64 hex digits",
        ));
    }
    drop_stale(tx)?;
    let uploads: u64 = tx
        .query_row(
            "SELECT count(*) FROM chat_attachments WHERE ready=0",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if uploads >= MAX_UPLOADS {
        return Err(invalid(
            "Too many uploads are unfinished. Finish or abort one, then try again.",
        ));
    }
    if free(tx)? < size {
        return Err(invalid(
            "The disk is nearly full, so the attachment was not saved. Free up disk space, then try again.",
        ));
    }
    let id = Uuid::new_v4();
    tx.execute(
        "INSERT INTO chat_attachments(id,chat,name,size,sha,updated) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            id.to_string(),
            chat.to_string(),
            name,
            size,
            expected.map(str::to_ascii_lowercase),
            now()
        ],
    )
    .map_err(db_err)?;
    get(tx, chat, id)
}

/// Keeps a whole file in the caller's transaction, so a rollback leaves nothing of it.
pub(super) fn store(tx: &Connection, chat: Uuid, name: &str, bytes: &[u8]) -> io::Result<Uuid> {
    let sha = hex::encode(ring::digest::digest(&ring::digest::SHA256, bytes));
    let size = bytes.len() as u64;
    let id = reserve(tx, chat, name, size, Some(&sha))?.id;
    for (index, chunk) in bytes.chunks(WRITE_CHUNK).enumerate() {
        tx.execute(
            "INSERT INTO chat_attachment_chunks(id,pos,data) VALUES(?1,?2,?3)",
            params![id.to_string(), index * WRITE_CHUNK, chunk],
        )
        .map_err(db_err)?;
    }
    tx.execute(
        "UPDATE chat_attachments SET received=size,ready=1 WHERE id=?",
        [id.to_string()],
    )
    .map_err(db_err)?;
    Ok(id)
}

/// Whether a message or an answer has a stored file: with `history` any, else one that is queued
/// or running.
pub(super) fn in_use(db: &Connection, chat: Uuid, id: Uuid, history: bool) -> io::Result<bool> {
    db.prepare_cached(
        // The turns come last, as a chat has many. Of their steps, which can be long, only those
        // of turns that a message was sent into are read.
        "SELECT EXISTS(SELECT 1 FROM chat_asks a JOIN turns t ON t.session=a.session
        WHERE a.chat=?1 AND (?3 OR t.state IN ('queued','running')) AND instr(a.said,?2)
        UNION ALL SELECT 1 FROM chat_steers
        WHERE chat=?1 AND (instr(prompt,?2) OR instr(image_ids,?2))
        UNION ALL SELECT 1 FROM chat_prompts
        WHERE chat=?1 AND (instr(prompt,?2) OR instr(image_ids,?2))
        UNION ALL SELECT 1 FROM turns t INDEXED BY turns_steered
        WHERE t.chat=?1 AND instr(t.steps,'\"steer\":')
        AND (?3 OR t.state IN ('queued','running')) AND instr(t.steps,?2)
        AND EXISTS(SELECT 1 FROM json_each(t.steps) s
            WHERE json_extract(s.value,'$.steer') IS NOT NULL
            AND (instr(json_extract(s.value,'$.target'),?2)
                OR instr(json_extract(s.value,'$.steer.images'),?2)))
        UNION ALL SELECT 1 FROM turns t WHERE t.chat=?1
        AND (?3 OR t.state IN ('queued','running'))
        AND (instr(t.prompt,?2) OR instr(t.image_ids,?2)))",
    )
    .and_then(|mut q| {
        q.query_row(params![chat.to_string(), id.to_string(), history], |r| {
            r.get(0)
        })
    })
    .map_err(db_err)
}

/// Removes a stored file in the caller's transaction, unless it is `in_use`. Says whether it is
/// gone.
pub(super) fn forget(
    tx: &Connection,
    chat: Uuid,
    id: Uuid,
    keep_history: bool,
) -> io::Result<bool> {
    get(tx, chat, id)?;
    if in_use(tx, chat, id, keep_history)? {
        return Ok(false);
    }
    remove(tx, &id.to_string())?;
    Ok(true)
}

/// Removes a stored file in the caller's transaction, whatever still has it.
pub(super) fn remove(tx: &Connection, id: &str) -> io::Result<()> {
    for sql in [
        "DELETE FROM chat_attachment_chunks WHERE id=?",
        "DELETE FROM chat_attachments WHERE id=?",
    ] {
        tx.execute(sql, [id]).map_err(db_err)?;
    }
    Ok(())
}

impl Chats {
    pub fn attachment_start(
        &self,
        chat: Uuid,
        name: &str,
        size: u64,
        expected: Option<&str>,
    ) -> io::Result<Attachment> {
        self.start(chat, name, size, expected, false)
    }

    /// The same for a message that is sent as soon as its files are stored. `tidy_unsent_files`
    /// removes the file when that message never came.
    pub fn attachment_to_send(&self, chat: Uuid, name: &str, size: u64) -> io::Result<Attachment> {
        self.start(chat, name, size, None, true)
    }

    /// For a draft that takes in the text of a stored file. The clean-up of files whose message
    /// never came leaves it alone from now on.
    pub fn attachment_drafted(&self, chat: Uuid, id: Uuid) -> io::Result<()> {
        if in_use(&self.db, chat, id, true)? {
            return Ok(());
        }
        let sql = "INSERT INTO chat_unsent_files(id,drafted)
            SELECT id,1 FROM chat_attachments WHERE chat=? AND id=?
            ON CONFLICT(id) DO UPDATE SET drafted=1";
        let place = params![chat.to_string(), id.to_string()];
        match self.db.execute(sql, place).map_err(db_err)? {
            0 => Err(invalid(UNKNOWN)),
            _ => Ok(()),
        }
    }

    /// For the files of a message that goes out now. Ruca can have stored them long ago, as when the
    /// computer slept since, and what is a day old without a message is cleaned up.
    pub fn renew_attachments(&self, chat: Uuid, ids: &[Uuid]) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let sql = "UPDATE chat_attachments SET updated=? WHERE chat=?
            AND id IN (SELECT value FROM json_each(?))";
        let place = params![now(), chat.to_string(), serde_json::to_string(ids)?];
        if self.db.execute(sql, place).map_err(db_err)? != ids.len() {
            return Err(invalid("An attached file is no longer stored. Try again."));
        }
        Ok(())
    }

    fn start(
        &self,
        chat: Uuid,
        name: &str,
        size: u64,
        expected: Option<&str>,
        to_send: bool,
    ) -> io::Result<Attachment> {
        if self.info(chat)?.imported.is_some() {
            return Err(invalid("Imported conversations are read-only"));
        }
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let item = reserve(&tx, chat, name, size, expected)?;
        if to_send {
            let sql = "INSERT INTO chat_unsent_files(id) VALUES(?)";
            tx.execute(sql, [item.id.to_string()]).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(item)
    }
    pub fn attachment_append(
        &self,
        chat: Uuid,
        id: Uuid,
        offset: u64,
        bytes: &[u8],
    ) -> io::Result<Attachment> {
        if bytes.len() > WRITE_CHUNK {
            return Err(invalid("Choose a chunk up to 384 KiB"));
        }
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let old = get(&tx, chat, id)?;
        if bytes.is_empty() {
            return if offset == 0 && old.size == 0 && !old.ready {
                Ok(old)
            } else {
                Err(invalid("Unexpected empty attachment chunk"))
            };
        }
        if offset < old.received {
            let prior: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT data FROM chat_attachment_chunks WHERE id=?1 AND pos=?2",
                    params![id.to_string(), offset],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if prior.as_deref() == Some(bytes) {
                return Ok(old);
            }
            return Err(invalid("Upload offset already contains different bytes"));
        }
        if old.ready || offset != old.received || offset + bytes.len() as u64 > old.size {
            return Err(invalid("Unexpected chunk offset or size"));
        }
        let count: u32 = tx
            .query_row(
                "SELECT count(*) FROM chat_attachment_chunks WHERE id=?",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if count >= 2048 {
            return Err(invalid("Upload exceeds 2048 chunks"));
        }
        tx.execute(
            "INSERT INTO chat_attachment_chunks(id,pos,data) VALUES(?1,?2,?3)",
            params![id.to_string(), offset, bytes],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE chat_attachments SET received=received+?1,updated=?2 WHERE id=?3",
            params![bytes.len(), now(), id.to_string()],
        )
        .map_err(db_err)?;
        let item = get(&tx, chat, id)?;
        tx.commit().map_err(db_err)?;
        Ok(item)
    }
    pub fn attachment_commit(&self, chat: Uuid, id: Uuid) -> io::Result<Attachment> {
        self.attachment_commit_verified(chat, id, None)
    }
    pub fn attachment_commit_verified(
        &self,
        chat: Uuid,
        id: Uuid,
        expected: Option<&str>,
    ) -> io::Result<Attachment> {
        self.commit_attachment(chat, id, expected, false)
    }

    /// Record that this upload, rather than a local draft or an agent's
    /// output, came through a paired chat's upload grant.
    pub fn attachment_commit_from_peer(
        &self,
        chat: Uuid,
        id: Uuid,
        expected: Option<&str>,
    ) -> io::Result<Attachment> {
        self.commit_attachment(chat, id, expected, true)
    }

    fn commit_attachment(
        &self,
        chat: Uuid,
        id: Uuid,
        expected: Option<&str>,
        paired: bool,
    ) -> io::Result<Attachment> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let old = get(&tx, chat, id)?;
        if old.ready {
            if expected.is_some_and(|s| old.sha256.as_deref() != Some(s)) {
                return Err(invalid("Attachment SHA-256 does not match"));
            }
            return Ok(old);
        }
        if old.size != old.received {
            return Err(invalid("Upload is incomplete"));
        }
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        {
            let mut s = tx
                .prepare("SELECT data FROM chat_attachment_chunks WHERE id=?1 ORDER BY pos")
                .map_err(db_err)?;
            let mut rows = s.query([id.to_string()]).map_err(db_err)?;
            while let Some(r) = rows.next().map_err(db_err)? {
                digest.update(
                    r.get_ref(0)
                        .map_err(db_err)?
                        .as_blob()
                        .map_err(io::Error::other)?,
                );
            }
        }
        let sha = hex::encode(digest.finish());
        if old.sha256.is_some_and(|v| v != sha) || expected.is_some_and(|v| v != sha) {
            return Err(invalid("Attachment SHA-256 does not match"));
        }
        tx.execute(
            "UPDATE chat_attachments SET ready=1,sha=?1,updated=?2 WHERE id=?3",
            params![sha, now(), id.to_string()],
        )
        .map_err(db_err)?;
        if paired {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS paired_file_uploads(id TEXT PRIMARY KEY);
                 CREATE TRIGGER IF NOT EXISTS paired_file_upload_gone AFTER DELETE ON chat_attachments
                 BEGIN DELETE FROM paired_file_uploads WHERE id=OLD.id; END;",
            ).map_err(db_err)?;
            tx.execute(
                "INSERT INTO paired_file_uploads(id) VALUES(?)",
                [id.to_string()],
            )
            .map_err(db_err)?;
        }
        let item = get(&tx, chat, id)?;
        tx.commit().map_err(db_err)?;
        Ok(item)
    }
    pub fn attachments(&self, chat: Uuid) -> io::Result<Vec<Attachment>> {
        self.info(chat)?;
        let mut s = self
            .db
            .prepare(&format!(
                "SELECT {FIELDS} FROM chat_attachments WHERE chat=?1 ORDER BY updated,id"
            ))
            .map_err(db_err)?;
        s.query_map([chat.to_string()], row)
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)
    }
    /// Abort an incomplete upload without touching messages, running turns, or committed rows.
    pub fn abort_attachment(&self, chat: Uuid, id: Uuid) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if tx
            .execute(
                "DELETE FROM chat_attachments WHERE chat=? AND id=? AND ready=0",
                params![chat.to_string(), id.to_string()],
            )
            .map_err(db_err)?
            != 1
        {
            return Err(invalid("No incomplete upload with this ID in this chat"));
        }
        tx.execute(
            "DELETE FROM chat_attachment_chunks WHERE id=?",
            [id.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
    pub fn remove_attachment(&self, chat: Uuid, id: Uuid, abort: bool) -> io::Result<()> {
        if abort {
            return self.abort_attachment(chat, id);
        }
        self.reconcile(chat)?;
        self.delete_attachment(chat, id, false)
    }

    /// Roll back only a fresh upload that no turn or queue entry references.
    /// A worker can fail after a saved turn has already claimed the image.
    pub fn discard_unused_attachment(&self, chat: Uuid, id: Uuid) -> io::Result<()> {
        self.delete_attachment(chat, id, true)
    }

    /// The same for several, once their message is gone. One that cannot go now, goes later.
    pub fn discard_unused_attachments(&self, chat: Uuid, ids: impl IntoIterator<Item = Uuid>) {
        for id in ids {
            let _ = self.discard_unused_attachment(chat, id);
        }
    }

    fn delete_attachment(&self, chat: Uuid, id: Uuid, keep_history: bool) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if !forget(&tx, chat, id, keep_history)? {
            if keep_history {
                return Ok(());
            }
            return Err(invalid(
                "Remove the queued prompt or wait for the active turn before removing its attachment",
            ));
        }
        tx.commit().map_err(db_err)?;
        self.tidy_files();
        Ok(())
    }
    /// A local viewer may support formats that are not eligible for turns.
    /// Read one completed attachment in a single, chat-scoped snapshot.
    pub fn verified_attachment(
        &self,
        chat: Uuid,
        id: Uuid,
        limit: u64,
    ) -> io::Result<(Attachment, Vec<u8>)> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let item = get(&tx, chat, id)?;
        if item.size > limit {
            return Err(invalid("Attachment exceeds the preview size limit."));
        }
        let bytes = verified_bytes(&tx, &item)?;
        tx.commit().map_err(db_err)?;
        Ok((item, bytes))
    }

    pub fn read_attachment(
        &self,
        chat: Uuid,
        id: Uuid,
        offset: u64,
        length: usize,
    ) -> io::Result<(Attachment, Vec<u8>)> {
        if length == 0 || length > READ_CHUNK {
            return Err(invalid("Read length must be 1 to 262144 bytes"));
        }
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let item = get(&tx, chat, id)?;
        if !item.ready || offset > item.size {
            return Err(invalid("Attachment is pending or offset exceeds its size"));
        }
        let end = item.size.min(offset + length as u64);
        let mut data = Vec::new();
        {
            let mut s=tx.prepare("SELECT pos,data FROM chat_attachment_chunks WHERE id=?1 AND pos<?2 AND pos+length(data)>?3 ORDER BY pos").map_err(db_err)?;
            let mut rows = s
                .query(params![id.to_string(), end, offset])
                .map_err(db_err)?;
            while let Some(r) = rows.next().map_err(db_err)? {
                let pos: u64 = r.get(0).map_err(db_err)?;
                let part = r
                    .get_ref(1)
                    .map_err(db_err)?
                    .as_blob()
                    .map_err(io::Error::other)?;
                data.extend_from_slice(
                    &part
                        [offset.saturating_sub(pos) as usize..part.len().min((end - pos) as usize)],
                );
            }
        }
        if data.len() as u64 != end - offset {
            return Err(io::Error::other("Incomplete attachment storage"));
        }
        Ok((item, data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, chat::Provider};

    #[test]
    fn only_a_nearly_full_disk_refuses_an_attachment() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let chat = chats.create(root.path(), Provider::Codex)?;
        // What many chats sent over time: 5,000 pictures of 1 MiB.
        chats
            .db
            .execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<5000)
                 INSERT INTO chat_attachments(id,chat,name,size,received,ready,updated)
                 SELECT 'sent-'||i,?,'a.png',1048576,1048576,1,1 FROM n",
                [chat.to_string()],
            )
            .map_err(db_err)?;
        let start = |size| chats.attachment_start(chat, "a.png", size, None);
        DISK.set(Some(SPARE + 15));
        let first = start(9)?;
        // The rest of the first upload is still to come.
        let refused = start(9).err().unwrap().to_string();
        assert!(refused.contains("Free up disk space"), "{refused}");
        chats.abort_attachment(chat, first.id)?;
        start(9)?;
        let sent = "SELECT count(*) FROM chat_attachments WHERE ready=1";
        let sent: u64 = chats.db.query_row(sent, [], |r| r.get(0)).map_err(db_err)?;
        assert_eq!(sent, 5000);
        Ok(())
    }
}
