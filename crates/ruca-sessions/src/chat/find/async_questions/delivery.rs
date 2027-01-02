//! Admission, a successful write to the provider pipe, and a reply from
//! another agent are not evidence the person's message was delivered.
use super::*;
use crate::chat::{continuation, limits};
use rusqlite::Result;

// Batch recovery gives each message a fresh operation ID. Recoveries
// never change who sent it. An ambiguous/missing receipt must abort the
// decision for the whole delivery, even if a different item looks human.
struct Origin<'a> {
    db: &'a Connection,
    chat: &'a str,
    agents: bool,
    batches: bool,
}

fn check(known: bool) -> Result<()> {
    known.then_some(()).ok_or(rusqlite::Error::InvalidQuery)
}

impl<'a> Origin<'a> {
    fn new(db: &'a Connection, chat: &'a str) -> Result<Self> {
        let agents = db.table_exists(None, "chat_agent_sends")?;
        let batches = db.table_exists(None, "chat_queue_batches")?;
        check(batches == db.table_exists(None, "chat_queue_batch_items")?)?;
        if batches {
            // If a fragment is missing entirely, even its replacement ID
            // looks like a new, original message. Do not infer authorship.
            check(db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM chat_queue_batches b
                   WHERE b.chat=? AND b.recovery='restored' AND b.size!=(
                   SELECT count(*) FROM chat_queue_batch_items i WHERE i.request=b.request))",
                [chat],
                |r| r.get(0),
            )?)?;
        }
        Ok(Self {
            db,
            chat,
            agents,
            batches,
        })
    }

    fn human(&self, operation: &str, mut before: u64, text: &str) -> Result<bool> {
        let mut id = operation.to_owned();
        // Strictly decreasing turn numbers rule out a cycle. Also bound
        // work on a damaged journal and never follow an edge across chats.
        for _ in 0..128 {
            check(Uuid::parse_str(&id).is_ok_and(|u| !u.is_nil() && u.to_string() == id))?;
            let agent = self.agents
                && self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_agent_sends WHERE operation=?)",
                    [&id],
                    |r| r.get::<_, bool>(0),
                )?;
            if self.batches {
                let mut statement = self.db.prepare_cached(
                    "SELECT i.item,b.turn,b.chat=?1 AND b.recovery='restored'
                        AND i.position>=0 AND i.position<b.size AND b.size BETWEEN 2 AND 128
                        AND t.state IN ('failed','interrupted','canceled','cancelled','stopped')
                     FROM chat_queue_batch_items i
                     LEFT JOIN chat_queue_batches b ON b.request=i.request
                     LEFT JOIN turns t ON t.chat=b.chat AND t.session=b.session AND t.number=b.turn
                     WHERE i.replacement=?2 LIMIT 2",
                )?;
                let mut rows = statement.query([self.chat, &id])?;
                if let Some(row) = rows.next()? {
                    let parent: String = row.get(0)?;
                    let turn: u64 = row.get(1)?;
                    check(
                        !agent
                            && turn > 0
                            && turn < before
                            && row.get(2)?
                            && rows.next()?.is_none(),
                    )?;
                    id = parent;
                    before = turn;
                    continue;
                }
            }
            return Ok(!agent
                && !text.trim().is_empty()
                && ![continuation::MESSAGE, limits::MESSAGE, "/compact"].contains(&text));
        }
        Err(rusqlite::Error::InvalidQuery)
    }

    fn delivered(&self, worker: &str, number: u64, prompt: &str) -> Result<bool> {
        if self.batches {
            let batch:Option<(String,usize,bool)>=self.db.query_row(
                "SELECT request,size,chat=? AND turn=? AND recovery='none' FROM chat_queue_batches WHERE session=?",
                params![self.chat,number,worker], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))
            ).optional()?;
            if let Some((request, size, matched)) = batch {
                check(matched && (2..=128).contains(&size))?;
                let mut statement = self.db.prepare(
                    "SELECT item,start_byte,size,position FROM chat_queue_batch_items
                     WHERE request=? ORDER BY position LIMIT 129",
                )?;
                let mut rows = statement.query([request])?;
                let mut seen = std::collections::BTreeSet::new();
                let mut human = false;
                let mut end = 0;
                while let Some(row) = rows.next()? {
                    let id: String = row.get(0)?;
                    let start: usize = row.get(1)?;
                    let bytes: usize = row.get(2)?;
                    let position: usize = row.get(3)?;
                    check(
                        position == seen.len()
                            && start >= end
                            && bytes > 0
                            && seen.insert(id.clone()),
                    )?;
                    end = start
                        .checked_add(bytes)
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                    let text = prompt
                        .get(start..end)
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                    human |= self.human(&id, number, text)?;
                }
                check(seen.len() == size && end == prompt.len())?;
                return Ok(human);
            }
        }
        self.human(worker, number, prompt)
    }
}

fn retire(db: &Connection, chat: &str, through: u64) -> Result<()> {
    db.execute(
        "UPDATE chat_async_questions SET state='retired',questions='[]'
          WHERE chat=? AND number<=? AND state!='retired'",
        params![chat, through],
    )?;
    Ok(())
}

fn completed(db: &Connection, worker: &str) -> Result<()> {
    let row: Option<(String, u64, String)> = db
        .query_row(
            &format!(
        "SELECT t.chat,t.number,t.prompt FROM turns t JOIN chat_async_questions q ON q.chat=t.chat
         WHERE t.session=? AND t.state='completed' AND q.state!='retired' AND q.state='open' AND q.number<t.number
         AND NOT {COPIED}"),
            [worker],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((chat, number, prompt)) = row
        && Origin::new(db, &chat)?.delivered(worker, number, &prompt)?
    {
        retire(db, &chat, number - 1)?;
    }
    Ok(())
}

/// Keep the acknowledgement in the same commit as successful completion.
/// An unavailable optional question record must not fail a provider turn.
pub(in crate::chat) fn complete(db: &Connection, session: Uuid, now: u64) -> Result<()> {
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let worker = session.to_string();
    let changed = tx.execute(
        "UPDATE turns SET state='completed',finished=? WHERE session=? AND state='running'",
        params![now, worker],
    )?;
    if changed == 1 {
        let _ = completed(&tx, &worker);
    }
    tx.commit()
}

/// Called only when the provider has identified a steer which this worker
/// sent, and the existing delivery code consumed that exact row.
pub(in crate::chat) fn steered(db: &Connection, session: Uuid, id: &str, text: &str) -> Result<()> {
    let row: Option<(String, u64)> = db
        .query_row(
            "SELECT t.chat,t.number FROM turns t JOIN chat_async_questions q ON q.chat=t.chat
         WHERE t.session=? AND t.state='running' AND q.state!='retired' AND q.state='open' AND q.number<=t.number",
            [session.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((chat, number)) = row
        && Origin::new(db, &chat)?.human(id, number, text)?
    {
        retire(db, &chat, number)?;
    }
    Ok(())
}
