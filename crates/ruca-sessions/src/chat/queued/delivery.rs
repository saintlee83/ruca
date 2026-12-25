//! Pause only delivery from the saved queue. The SQLite admission guard
//! also covers an older desktop and readers that predate a concurrent pause.
use super::{
    Chats, Connection, EditHold, OptionalExtension, Queued, Uuid, db_err, invalid, io, now, params,
};
use crate::chat::codex::has_table;
use ring::digest::{SHA256, digest};
use rusqlite::{Transaction, TransactionBehavior};
use serde::Serialize;

#[derive(Debug)]
struct Paused;
impl std::fmt::Display for Paused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Queue delivery is paused. Review the pending messages and resume this queue.")
    }
}
impl std::error::Error for Paused {}

pub fn is_delivery_paused(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock && error.get_ref().is_some_and(|e| e.is::<Paused>())
}

pub(super) fn busy() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, Paused)
}

#[derive(Debug, Serialize)]
pub struct Delivery {
    pub paused: bool,
    pub pending: usize,
    /// Binds a decision to one chat, delivery generation and ordered queue.
    pub version: String,
}

#[derive(Serialize)]
pub struct Review {
    pub queue: Vec<Queued>,
    pub holds: Vec<EditHold>,
    pub delivery: Delivery,
    /// Binds a combined send to this exact queue, provider and chat settings.
    #[serde(rename = "batchVersion")]
    pub batch_version: String,
    #[serde(rename = "pendingRecoveries", skip_serializing_if = "Vec::is_empty")]
    pub pending_recoveries: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct Change {
    pub delivery: Delivery,
    pub changed: bool,
    pub resumed: bool,
    pub replayed: bool,
}

#[derive(Default)]
struct Record {
    generation: String,
    paused: bool,
    previous: Option<String>,
}

fn read(db: &Connection, chat: Uuid) -> io::Result<Record> {
    let installed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='chat_queue_delivery')",
        [], |row| row.get(0),
    ).map_err(db_err)?;
    if !installed {
        return Ok(Record::default());
    }
    Ok(db
        .query_row(
            "SELECT generation,paused,previous FROM chat_queue_delivery WHERE chat=?",
            [chat.to_string()],
            |r| {
                Ok(Record {
                    generation: r.get(0)?,
                    paused: r.get(1)?,
                    previous: r.get(2)?,
                })
            },
        )
        .optional()
        .map_err(db_err)?
        .unwrap_or_default())
}

pub(super) fn paused(db: &Connection, chat: Uuid) -> io::Result<bool> {
    Ok(read(db, chat)?.paused)
}

pub(super) fn install(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS chat_queue_delivery(
            chat TEXT PRIMARY KEY, generation TEXT NOT NULL,
            paused INTEGER NOT NULL CHECK(paused IN (0,1)), previous TEXT NOT NULL);
        CREATE TRIGGER IF NOT EXISTS defer_paused_queue BEFORE INSERT ON turns
        WHEN EXISTS(SELECT 1 FROM chat_queue_delivery d JOIN chat_prompts p ON p.chat=d.chat
                    WHERE d.chat=NEW.chat AND d.paused=1 AND p.id=NEW.session)
        BEGIN SELECT RAISE(IGNORE); END;
        CREATE TRIGGER IF NOT EXISTS drop_queue_delivery AFTER DELETE ON chats
        BEGIN DELETE FROM chat_queue_delivery WHERE chat=OLD.id; END;
    ",
    )
    .map_err(db_err)
}

/// The latest turn's session and state.
fn latest_turn(db: &Connection, chat: Uuid) -> io::Result<(String, String)> {
    db.query_row(
        "SELECT session,state FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
        [chat.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(db_err)?
    .ok_or_else(|| invalid("The active turn changed. Review the queue again."))
}

/// Whether a turn was stopped, or is being stopped, for a message that goes in its place.
fn makes_way(db: &Connection, turn: &str) -> io::Result<bool> {
    if !has_table(db, "chat_send_now")? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_send_now WHERE session=?)",
        [turn],
        |row| row.get(0),
    )
    .map_err(db_err)
}

/// Puts a message before the others, also before those a running turn has yet to read: they come
/// back to the queue when it is stopped.
fn first_in_queue(tx: &Transaction<'_>, chat: Uuid, item: Uuid) -> io::Result<()> {
    super::upcoming::keep_times(tx, chat)?;
    let moved = tx
        .execute(
            "UPDATE chat_prompts SET created=min(created,coalesce((SELECT min(created)-1 FROM (
                SELECT created FROM chat_prompts WHERE chat=?1 AND id!=?2
                UNION ALL SELECT created FROM chat_steers WHERE chat=?1)),created))
             WHERE chat=?1 AND id=?2",
            [chat.to_string(), item.to_string()],
        )
        .map_err(db_err)?;
    if moved != 1 {
        return Err(invalid("The message is no longer queued."));
    }
    Ok(())
}

impl Chats {
    fn writable_queue(&self, chat: Uuid) -> io::Result<()> {
        self.check_manual(chat)?;
        let info = self.info(chat)?;
        if info.imported.is_some() || info.account.is_some_and(|a| !a.active) {
            return Err(invalid("Select an active, writable conversation"));
        }
        Ok(())
    }

    pub(super) fn reviewed_queue(&self, chat: Uuid, expected: &str) -> io::Result<Delivery> {
        self.writable_queue(chat)?;
        let current = self.delivery_in_snapshot(chat, &read(&self.db, chat)?)?;
        if current.version != expected {
            return Err(invalid("Queue changed. Review the pending messages again."));
        }
        if !self.queue_holds(chat)?.is_empty() {
            return Err(super::holds::busy());
        }
        Ok(current)
    }

    /// Clear precisely the set the user reviewed. Never remove a prefix
    /// when a different window has edited or claimed one of the messages. The caller discards their
    /// attachments, as after `queue_delete`.
    pub fn clear_reviewed_queue(&self, chat: Uuid, expected: &str) -> io::Result<()> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let delivery = self.reviewed_queue(chat, expected)?;
        let count = tx
            .execute("DELETE FROM chat_prompts WHERE chat=?", [chat.to_string()])
            .map_err(super::holds::edit_error)?;
        if count != delivery.pending {
            return Err(invalid("Queue changed. Review the pending messages again."));
        }
        tx.commit().map_err(db_err)
    }

    /// Prioritize a particular saved prompt and interrupt only the turn
    /// displayed when Send now was pressed. Normal queue admission still
    /// waits for that turn to stop, and rechecks pauses and edit holds.
    pub fn queue_send_next(
        &self,
        chat: Uuid,
        expected: &str,
        item: Uuid,
        active_session: Uuid,
    ) -> io::Result<()> {
        self.not_in_cli(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if self.reviewed_queue(chat, expected)?.paused {
            return Err(busy());
        }
        let (latest, state) = latest_turn(&tx, chat)?;
        if latest != active_session.to_string() || !matches!(&*state, "queued" | "running") {
            return Err(invalid("The active turn changed. Review the queue again."));
        }
        let rows = self.queue_revisions(chat)?;
        let key = item.to_string();
        let (_, revision) = rows
            .iter()
            .find(|(id, _)| id == &key)
            .ok_or_else(|| invalid("The selected prompt is no longer queued."))?;
        if rows[0].0 != key {
            let first = rows[0].0.parse().map_err(io::Error::other)?;
            Self::move_in(&tx, chat, item, *revision, Some(first))?;
        }
        first_in_queue(&tx, chat, item)?;
        self.make_way(&tx, active_session, &state)?;
        tx.commit().map_err(db_err)
    }

    /// The turn that a new message can stop to go next. As in Orca, not one of Claude or Codex,
    /// which have the same key put the message into the turn. Nor one that is being stopped for a
    /// message already: a second one would go before it.
    pub fn interruptible(&self, chat: Uuid) -> io::Result<Option<Uuid>> {
        if self.check_manual(chat).is_err() || paused(&self.db, chat)? {
            return Ok(None);
        }
        let turn: Option<String> = self
            .db
            .query_row(
                "SELECT t.session FROM turns t JOIN chats c ON c.id=t.chat
                 WHERE t.chat=? AND t.state IN ('queued','running')
                    AND c.provider IN ('gemini','opencode','copilot')",
                [chat.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(turn) = turn else { return Ok(None) };
        (!makes_way(&self.db, &turn)?)
            .then(|| turn.parse().map_err(io::Error::other))
            .transpose()
    }

    /// Puts a message that was just queued before all others and stops the turn `active` for it.
    /// If that turn is over by now, the message goes all the same, however it ended. False when
    /// another turn began since, which goes on: the message is the next after it.
    ///
    /// Two windows can offer this for the same turn. The one that comes second leaves its message
    /// where it was queued, as `interruptible` has the composer do.
    ///
    /// The others keep their revisions, so one that is being edited is not in the way.
    pub fn queue_interrupt(&self, chat: Uuid, item: Uuid, active: Uuid) -> io::Result<bool> {
        self.not_in_cli(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.writable_queue(chat)?;
        if paused(&tx, chat)? {
            return Err(busy());
        }
        // The turn ended, and the message was the next in the queue.
        if self.queue_receipt(chat, item)?.is_some() {
            return Ok(true);
        }
        let (latest, state) = latest_turn(&tx, chat)?;
        let current = latest == active.to_string();
        if current && makes_way(&tx, &latest)? {
            return Ok(true);
        }
        first_in_queue(&tx, chat, item)?;
        if current {
            self.make_way(&tx, active, &state)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(current)
    }

    /// The next message could not go while the agent's own CLI goes on with the chat.
    fn not_in_cli(&self, chat: Uuid) -> io::Result<()> {
        if self.linked_cli(chat, &self.info(chat)?.cwd)? {
            return Err(invalid(
                "This chat is open in its CLI. Exit the CLI there first.",
            ));
        }
        Ok(())
    }

    /// Stops a turn unless it is over. The first message goes next even if nobody looks at the
    /// chat by the time the turn has stopped.
    fn make_way(&self, tx: &Transaction<'_>, turn: Uuid, state: &str) -> io::Result<()> {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_send_now(session TEXT PRIMARY KEY, asked INTEGER NOT NULL)",
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO chat_send_now(session,asked) VALUES(?,?)",
            params![turn.to_string(), now()],
        )
        .map_err(db_err)?;
        match state {
            "queued" => {
                tx.execute(
                    "UPDATE turns SET state='canceled',error='Stopped to send another message' WHERE session=? AND state='queued'",
                    [turn.to_string()],
                )
                .map_err(db_err)?;
            }
            "running" => self.store.open(turn)?.stop()?,
            _ => {}
        }
        Ok(())
    }

    fn delivery_in_snapshot(&self, chat: Uuid, r: &Record) -> io::Result<Delivery> {
        let rows = self.queue_revisions(chat)?;
        let fingerprint = serde_json::to_vec(&(chat, &r.generation, r.paused, &rows))?;
        let version = digest(&SHA256, &fingerprint)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Delivery {
            paused: r.paused,
            pending: rows.len(),
            version,
        })
    }

    /// An observation needs the pause state, never the prompt text.
    pub fn queue_delivery_paused(&self, chat: Uuid) -> io::Result<bool> {
        paused(&self.db, chat)
    }

    /// Return the delivery version and the messages it describes in one snapshot.
    pub fn queue_review(&self, chat: Uuid) -> io::Result<Review> {
        self.reconcile_queue_batch(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Deferred).map_err(db_err)?;
        let (review, _) = self.queue_review_in_snapshot(chat)?;
        tx.commit().map_err(db_err)?;
        Ok(review)
    }

    pub(super) fn queue_review_in_snapshot(
        &self,
        chat: Uuid,
    ) -> io::Result<(Review, Option<Vec<u8>>)> {
        let queue = self.queue_list(chat)?;
        let holds = self.queue_holds(chat)?;
        let delivery = self.delivery_in_snapshot(chat, &read(&self.db, chat)?)?;
        let (batch_version, binding) =
            self.queue_batch_snapshot(chat, &delivery.version, &queue)?;
        let pending_recoveries = self.pending_queue_recoveries(chat)?;
        Ok((
            Review {
                queue,
                holds,
                delivery,
                batch_version,
                pending_recoveries,
            },
            binding,
        ))
    }

    /// A resume only opens the gate. It never starts a worker or clears an edit hold.
    pub fn set_queue_paused(&self, chat: Uuid, paused: bool, expected: &str) -> io::Result<Change> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.writable_queue(chat)?;
        let record = read(&tx, chat)?;
        let current = self.delivery_in_snapshot(chat, &record)?;
        let replayed = record.paused == paused && record.previous.as_deref() == Some(expected);
        if !replayed && current.version != expected {
            return Err(invalid(
                "Queue changed. Review pending messages before changing delivery.",
            ));
        }
        if current.paused == paused {
            return Ok(Change {
                delivery: current,
                changed: false,
                resumed: false,
                replayed,
            });
        }
        install(&tx)?;
        tx.execute(
            "INSERT INTO chat_queue_delivery(chat,generation,paused,previous) VALUES(?,?,?,?)
             ON CONFLICT(chat) DO UPDATE SET generation=excluded.generation,paused=excluded.paused,previous=excluded.previous",
            params![chat.to_string(),Uuid::new_v4().to_string(),paused,expected],
        ).map_err(db_err)?;
        let delivery = self.delivery_in_snapshot(chat, &read(&tx, chat)?)?;
        tx.commit().map_err(db_err)?;
        Ok(Change {
            delivery,
            changed: true,
            resumed: !paused,
            replayed: false,
        })
    }
}

#[cfg(test)]
mod interrupt_tests;

#[cfg(test)]
mod reviewed_tests {
    use super::*;
    use crate::{
        Store,
        chat::{
            Provider,
            queued::{EditAction, is_edit_held},
        },
    };

    #[test]
    fn send_now_preserves_order_and_only_interrupts_the_reviewed_turn() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let sessions = Store::at(tmp.path())?;
        let chats = sessions.chats()?;
        let chat = chats.create_queued_workspace(
            tmp.path(),
            Provider::Codex,
            "ask",
            vec!["first".into(), "second".into(), "third".into()],
        )?;
        let active = Uuid::new_v4();
        chats.db.execute(
            "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'queued','working',?)",
            params![chat.to_string(),active.to_string(),crate::now()],
        ).map_err(db_err)?;
        let review = chats.queue_review(chat)?;
        let last = review.queue[2].id;
        let first = &review.delivery.version;
        assert!(
            chats
                .queue_send_next(chat, first, last, Uuid::new_v4())
                .is_err()
        );
        assert!(
            chats
                .queue_send_next(chat, first, Uuid::new_v4(), active)
                .is_err()
        );
        let paused = chats.set_queue_paused(chat, true, first)?.delivery;
        assert!(chats.queue_send_next(chat, first, last, active).is_err());
        assert!(is_delivery_paused(
            &chats
                .queue_send_next(chat, &paused.version, last, active)
                .unwrap_err()
        ));
        let resumed = chats
            .set_queue_paused(chat, false, &paused.version)?
            .delivery;
        assert_eq!(chats.history(chat, None, 1)?[0].state, "queued");
        chats.queue_send_next(chat, &resumed.version, last, active)?;
        assert_eq!(chats.history(chat, None, 1)?[0].state, "canceled");
        let now = chats.queue_review(chat)?;
        assert_eq!(
            now.queue
                .iter()
                .map(|q| q.prompt.as_str())
                .collect::<Vec<_>>(),
            ["third", "first", "second"]
        );
        assert!(now.queue.iter().all(|q| q.revision == 2));
        assert!(
            chats
                .queue_send_next(chat, &now.delivery.version, last, active)
                .is_err()
        );
        assert!(sessions.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn clearing_a_stale_or_held_queue_never_removes_a_prefix() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let sessions = Store::at(tmp.path())?;
        let chats = sessions.chats()?;
        let chat = chats.create_queued_workspace(
            tmp.path(),
            Provider::Codex,
            "ask",
            vec!["first".into(), "second".into()],
        )?;
        let view = chats.queue_review(chat)?;
        let last = &view.queue[1];
        let other = sessions.chats()?;
        other.queue_edit(chat, last.id, last.revision, Some("revised".into()))?;
        assert!(
            chats
                .clear_reviewed_queue(chat, &view.delivery.version)
                .is_err()
        );
        let fresh = chats.queue_review(chat)?;
        assert_eq!(fresh.queue.len(), 2);
        assert_eq!(fresh.queue[1].prompt, "revised");
        let editor = Uuid::new_v4();
        other.queue_hold(
            chat,
            last.id,
            fresh.queue[1].revision,
            editor,
            EditAction::Acquire,
        )?;
        assert!(is_edit_held(
            &chats
                .clear_reviewed_queue(chat, &fresh.delivery.version)
                .unwrap_err()
        ));
        assert_eq!(other.queue_list(chat)?.len(), 2);
        other.queue_hold(
            chat,
            last.id,
            fresh.queue[1].revision,
            editor,
            EditAction::Release,
        )?;
        chats.clear_reviewed_queue(chat, &fresh.delivery.version)?;
        assert!(other.queue_list(chat)?.is_empty());
        assert!(sessions.list()?.is_empty());
        Ok(())
    }
}
