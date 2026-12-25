//! Deliver one reviewed plain-text queue as one provider turn. The turn,
//! the batch and per-card receipts, and removing the originals commit together.
use super::{
    BatchItem, Chats, Connection, OptionalExtension, Queued, Uuid, db_err, delivery, holds,
    invalid, io, now, params,
};
use crate::chat::{Conversation, bots::inbox::has, options::Options};
use ring::digest::{Context, SHA256, digest};
use rusqlite::{Transaction, TransactionBehavior};
use serde::Serialize;
use std::path::Path;

mod body;
mod storage;
#[cfg(test)]
mod tests;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchReceipt {
    pub client_message_id: Uuid,
    pub turn: u64,
    pub message_ids: Vec<Uuid>,
    pub state: String,
    pub replayed: bool,
    pub recovered: bool,
    pub recovery_pending: bool,
}

fn changed() -> io::Error {
    invalid("Review the complete current queue and chat settings before sending")
}

fn valid_version(version: &str) -> bool {
    version.len() == 64
        && version
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn installed(db: &Connection) -> io::Result<bool> {
    has(db, "chat_queue_batches")
}

pub(super) fn request_used(db: &Connection, request: Uuid) -> io::Result<bool> {
    if !installed(db)? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_queue_batches WHERE request=?)",
        [request.to_string()],
        |r| r.get(0),
    )
    .map_err(db_err)
}

pub(super) fn item_receipt(db: &Connection, chat: Uuid, item: Uuid) -> io::Result<Option<u64>> {
    if !installed(db)? {
        return Ok(None);
    }
    db.query_row(
        "SELECT b.turn FROM chat_queue_batch_items i JOIN chat_queue_batches b ON b.request=i.request
         JOIN turns t ON t.chat=b.chat AND t.session=b.session AND t.number=b.turn
         WHERE b.chat=? AND i.item=?",
        params![chat.to_string(),item.to_string()], |r|r.get(0)
    ).optional().map_err(db_err)
}

// Ruca applies a single chat-wide configuration to each queued turn. Bind
// even reasoning effort, which the public Options JSON intentionally omits.
fn target(
    chats: &Chats,
    info: &Conversation,
    previous: Option<&str>,
    options: &Options,
) -> io::Result<Vec<u8>> {
    if info.imported.is_some()
        || info.account.as_ref().is_some_and(|a| !a.active)
        || previous.is_some_and(|id| {
            !info.provider.valid_session(id) || id.parse::<Uuid>().is_ok_and(|u| u.is_nil())
        })
        || !info.cwd.is_dir()
        || info.cwd.canonicalize()? != info.cwd
    {
        return Err(changed());
    }
    let directory = crate::control::file_id(&crate::control::open_directory(&info.cwd)?)?;
    // A label can be reused after revocation. Bind the actual account row
    // and its directory identity, using the same checks as host grants.
    let account = if let Some(registered) = &info.account {
        let selected = chats.select_agent_account(info.provider, &registered.name)?;
        if !selected.bound(chats, info.id)? {
            return Err(changed());
        }
        Some(selected.binding()?)
    } else {
        None
    };
    let mut input = serde_json::to_vec(&(
        info.id,
        info.provider,
        info.cwd.as_os_str(),
        directory.as_slice(),
        &info.account,
        account,
        previous,
        options,
        &options.reasoning_effort,
    ))?;
    // Apart, so that what an earlier Ruca reviewed without it still counts.
    if options.fast {
        input.extend(b"fast");
    }
    Ok(digest(&SHA256, &input).as_ref().to_vec())
}

impl Chats {
    fn batch_target(&self, chat: Uuid) -> io::Result<Vec<u8>> {
        self.check_batch_owner(chat)?;
        target(
            self,
            &self.info(chat)?,
            self.thread(chat)?.as_deref(),
            &self.stored_options(chat)?,
        )
    }

    pub(super) fn queue_batch_snapshot(
        &self,
        chat: Uuid,
        version: &str,
        queue: &[Queued],
    ) -> io::Result<(String, Option<Vec<u8>>)> {
        // Preserve ordinary Review on a missing workspace or revoked account.
        if !(2..=128).contains(&queue.len()) {
            return Ok((String::new(), None));
        }
        let Ok(binding) = self.batch_target(chat) else {
            return Ok((String::new(), None));
        };
        let latest: Option<(u64, String, String)> = self
            .db
            .query_row(
                "SELECT number,session,state FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
                [chat.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let mut hash = Context::new(&SHA256);
        hash.update(&serde_json::to_vec(&(version, &binding, latest))?);
        for card in queue {
            hash.update(&(card.prompt.len() as u64).to_le_bytes());
            hash.update(card.prompt.as_bytes());
            hash.update(&serde_json::to_vec(&card.image_attachments)?);
        }
        Ok((hex::encode(hash.finish()), Some(binding)))
    }

    pub(super) fn reconcile_queue_batch(&self, chat: Uuid) -> io::Result<()> {
        if installed(&self.db)? && self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t JOIN chat_queue_batches b ON b.session=t.session
             WHERE t.chat=? AND t.state IN ('queued','running'))",
            [chat.to_string()],|r|r.get::<_,bool>(0)
        ).map_err(db_err)? {
            self.reconcile(chat)?;
        }
        Ok(())
    }

    fn check_batch_owner(&self, chat: Uuid) -> io::Result<()> {
        self.check_manual(chat)?;
        if self
            .db
            .query_row(
                "SELECT EXISTS(
            SELECT 1 FROM bot_work WHERE chat=?1 UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
            UNION ALL SELECT 1 FROM chat_imports WHERE chat=?1)",
                [chat.to_string()],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Err(invalid(
                "Choose an independent native chat for a combined send",
            ));
        }
        Ok(())
    }

    fn check_batch_idle(&self, chat: Uuid) -> io::Result<()> {
        self.check_batch_owner(chat)?;
        if self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('running','queued'))",
                [chat.to_string()],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Wait for the current turn to end",
            ));
        }
        Ok(())
    }

    /// This guard runs in the detached worker before any provider is launched.
    pub(in crate::chat) fn check_queue_batch_target(
        &self,
        sid: Uuid,
        info: &Conversation,
        previous: Option<&str>,
        options: &Options,
    ) -> io::Result<()> {
        if !installed(&self.db)? {
            return Ok(());
        }
        let binding: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT target FROM chat_queue_batches WHERE session=?",
                [sid.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(expected) = binding {
            self.check_batch_owner(info.id)?;
            if expected != target(self, info, previous, options)?
                || Path::new(".").canonicalize()? != info.cwd
            {
                return Err(changed());
            }
        }
        Ok(())
    }

    /// Exact, whole-queue admission. A retry can only observe its original
    /// turn, including after a provider error or a later edit to a replacement.
    pub fn queue_send_all(
        &self,
        chat: Uuid,
        version: &str,
        items: &[BatchItem],
        request_id: Uuid,
        worker: &Path,
    ) -> io::Result<BatchReceipt> {
        body::check_ids(items, request_id)?;
        if !valid_version(version) {
            return Err(changed());
        }
        let signature = digest(&SHA256, &serde_json::to_vec(&(chat, version, items))?);
        self.check_manual(chat)?;
        self.reconcile(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if let Some(saved) = storage::receipt(&tx, chat, request_id, Some(signature.as_ref()))? {
            return Ok(saved);
        }
        if has(&tx, "paired_queue_receipts")?
            && tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM paired_queue_receipts WHERE request=?)",
                    [request_id.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            return Err(invalid(
                "The request UUID already belongs to a queued message",
            ));
        }
        self.check_batch_idle(chat)?;
        let (review, binding) = self.queue_review_in_snapshot(chat)?;
        if review.delivery.paused {
            return Err(delivery::busy());
        }
        if !review.holds.is_empty() {
            return Err(holds::busy());
        }
        if review.queue.iter().any(|row| row.plan) {
            return Err(invalid("Send messages written in Plan mode one at a time"));
        }
        if review.batch_version != version
            || review.queue.len() != items.len()
            || review
                .queue
                .iter()
                .zip(items)
                .any(|(row, expected)| row.id != expected.id || row.revision != expected.revision)
        {
            return Err(changed());
        }
        if installed(&tx)?
            && tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_prompts p JOIN chat_queue_batch_items i
             ON p.id=i.replacement WHERE p.chat=?)",
                    [chat.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            return Err(invalid("Review and send recovered messages separately"));
        }
        let body = body::compose(&review.queue, self.stored_options(chat)?.goal.as_deref())?;
        let info = self.info(chat)?;
        let binding = binding.ok_or_else(changed)?;
        info.provider.executable()?;
        let worker = worker.canonicalize()?;
        let (sid, receipt) = storage::reserve(
            &tx,
            chat,
            request_id,
            signature.as_ref(),
            &binding,
            &review.queue,
            &body,
        )?;
        tx.commit().map_err(db_err)?;
        self.start_provider_turn(sid, &info.cwd, info.provider, &worker)?;
        Ok(receipt)
    }
}
