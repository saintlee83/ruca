//! Pause only delivery from the saved queue. The SQLite admission guard
//! also covers an older desktop and readers that predate a concurrent pause.
use super::{
    Chats, Connection, EditHold, OptionalExtension, Queued, Uuid, db_err, invalid, io, params,
};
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

fn install(db: &Connection) -> io::Result<()> {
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

impl Chats {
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
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Deferred).map_err(db_err)?;
        let queue = self.queue_list(chat)?;
        let holds = self.queue_holds(chat)?;
        let delivery = self.delivery_in_snapshot(chat, &read(&tx, chat)?)?;
        tx.commit().map_err(db_err)?;
        Ok(Review {
            queue,
            holds,
            delivery,
        })
    }

    /// A resume only opens the gate. It never starts a worker or clears an edit hold.
    pub fn set_queue_paused(&self, chat: Uuid, paused: bool, expected: &str) -> io::Result<Change> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.check_manual(chat)?;
        let info = self.info(chat)?;
        if info.imported.is_some() || info.account.is_some_and(|a| !a.active) {
            return Err(invalid("Select an active, writable conversation"));
        }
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
