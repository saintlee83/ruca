//! What the user wrote in one chat, with the start of each reply: for the list beside the chat,
//! and for the message box to bring back.
use super::{Chats, Uuid, continuation, db_err, limits, mentions, steps::Step};
use rusqlite::params;
use std::{
    collections::{HashMap, HashSet},
    io, mem,
};

/// How many characters of a reply are kept.
const START: usize = 600;
const SINCE: &str = "SELECT number,created,prompt,image_ids<>'[]',
        CASE WHEN instr(steps,'\"steer\"') THEN steps ELSE '[]' END,answer,session
     FROM turns WHERE chat=? AND number>=? ORDER BY number";
/// The turns that an automation, a bot, a group or a run began. An event or a run of an earlier
/// Ruca is known by its chat alone, which it began.
const OTHERS: &str = "SELECT turn FROM schedule_run_turns WHERE chat=?1
     UNION ALL SELECT turn FROM bot_handoffs WHERE child=?1
     UNION ALL SELECT min(number) FROM turns WHERE chat=?1 AND EXISTS(
        SELECT 1 FROM bot_events WHERE chat=?1
        UNION ALL SELECT 1 FROM scheduled_work w WHERE w.chat=?1
            AND NOT EXISTS(SELECT 1 FROM schedule_run_turns WHERE run=?1))
     UNION ALL SELECT number FROM turns WHERE chat=?1 AND EXISTS(
        SELECT 1 FROM bot_group_chats WHERE chat=?1
        UNION ALL SELECT 1 FROM run_workers WHERE chat=?1)";

#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub turn: u64,
    /// Its place among the messages of the turn. The first one began it. Those that the queue
    /// sent as one share it.
    pub part: usize,
    pub at_ms: u64,
    /// As the agent got it.
    pub text: String,
    pub pictures: bool,
    /// The start of what the agent wrote before it read the next message, or before it ended.
    pub reply: String,
}

/// How far a list goes: its last turn, and how many come before that one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reach {
    last: u64,
    before: u64,
}

/// What was read of a list. It takes the place of everything from the turn `from` on.
#[derive(Debug)]
pub struct Read {
    pub from: u64,
    pub said: Vec<Said>,
    pub reach: Reach,
}

/// The messages of a queue batch: which one, where it starts in the turn's prompt, and its size.
type Batch = Vec<(String, usize, usize)>;

fn start(reply: &str) -> String {
    reply.trim_start().chars().take(START).collect()
}

/// A message of a queue batch without the line that numbers it, and what parts it from the last.
fn unnumbered(part: &str) -> &str {
    let part = part.strip_prefix("\n\n---\n\n").unwrap_or(part);
    part.strip_prefix("Queued #")
        .and_then(|rest| rest.split_once("\n\n"))
        .map_or(part, |(_, said)| said)
}

impl Chats {
    /// The user's messages, oldest first, from the last turn of `reach` on. That turn may still
    /// run, and those it has not read yet come last. All of them if the turns before it are not
    /// those that were read. What an automation, a bot, another agent or Ruca itself sent is left
    /// out.
    ///
    /// shortcut: a message that a fork copied, or that is queued again after its batch failed, has
    /// lost who sent it and counts as the user's, note the sender with the turn once it matters. A
    /// copied batch is only known by how it reads.
    pub fn said(&self, id: Uuid, reach: Reach) -> io::Result<Read> {
        let snapshot = self.db.unchecked_transaction().map_err(db_err)?;
        let chat = id.to_string();
        let before: u64 = snapshot
            .query_row(
                "SELECT count(*) FROM turns WHERE chat=? AND number<?",
                params![chat, reach.last],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        // A rewind takes turns off the end, and no number is given twice.
        let from = if before == reach.before {
            reach.last
        } else {
            0
        };
        let others = self.begun_by_others(&chat)?;
        let agents = self.sent_by_agents(&chat)?;
        let batches = self.batches(&chat, from)?;
        // Only the last time Ruca compacted the chat by itself is known, so none of these count.
        let compacts: bool = snapshot
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_prompt_cache WHERE chat=? AND compacted IS NOT NULL)",
                [&chat],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let ours = |prompt: &str| {
            [continuation::MESSAGE, limits::MESSAGE].contains(&prompt)
                || compacts && prompt == "/compact"
        };
        let mut query = snapshot.prepare_cached(SINCE).map_err(db_err)?;
        let mut rows = query.query(params![chat, from]).map_err(db_err)?;
        let (mut said, mut turns, mut last, mut part) = (vec![], 0, from, 0);
        while let Some(row) = rows.next().map_err(db_err)? {
            let text = |i: usize| {
                let text = row.get_ref(i).map_err(db_err)?;
                text.as_str().map_err(io::Error::other)
            };
            last = row.get(0).map_err(db_err)?;
            turns += 1;
            let (steps, answer): (Vec<Step>, _) = (serde_json::from_str(text(4)?)?, text(5)?);
            let created = row.get(1).map_err(db_err)?;
            let (prompt, session) = (text(2)?, text(6)?);
            let prompts = match batches.get(session) {
                _ if others.contains(&last) || ours(prompt) => vec![],
                Some(batch) => {
                    let own = batch.iter().filter(|(item, ..)| !agents.contains(item));
                    own.filter_map(|(_, start, size)| prompt.get(*start..start + size))
                        .collect()
                }
                None if agents.contains(session) => vec![],
                None => match mentions::parts(prompt)[..] {
                    [one] => vec![one],
                    ref parts => parts.iter().map(|part| unnumbered(part)).collect(),
                },
            };
            let mut add = |part, (at_ms, texts, pictures): (_, Vec<&str>, _), reply: Option<_>| {
                let reply = start(reply.unwrap_or_default());
                said.extend(texts.into_iter().map(|text| Said {
                    turn: last,
                    part,
                    at_ms,
                    text: text.to_owned(),
                    pictures,
                    reply: reply.clone(),
                }));
            };
            let mut read = 0;
            let mut message = (created, prompts, row.get(3).map_err(db_err)?);
            part = 0;
            for step in &steps {
                let Some(steer) = &step.steer else { continue };
                let until = steer.after.clamp(read, answer.len());
                let at = step.started_ms.unwrap_or(created);
                let own = !step.id.as_ref().is_some_and(|id| agents.contains(id));
                let texts = Vec::from_iter(own.then_some(&*step.target));
                let next = (at, texts, !steer.images.is_empty());
                add(
                    part,
                    mem::replace(&mut message, next),
                    answer.get(read..until),
                );
                (part, read) = (part + 1, until);
            }
            add(part, message, answer.get(read..));
        }
        // These went into the running turn, which has not read them yet.
        let mut query = snapshot
            .prepare_cached(
                "SELECT id,created,prompt,image_ids<>'[]' FROM chat_steers WHERE chat=? ORDER BY rowid",
            )
            .map_err(db_err)?;
        let mut rows = query.query([&chat]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            part += 1;
            let waits = Said {
                turn: last,
                part,
                at_ms: row.get(1).map_err(db_err)?,
                text: row.get(2).map_err(db_err)?,
                pictures: row.get(3).map_err(db_err)?,
                reply: String::new(),
            };
            if !agents.contains(&row.get::<_, String>(0).map_err(db_err)?) {
                said.push(waits);
            }
        }
        let known = if from == 0 { 0 } else { before };
        let before = known + u64::saturating_sub(turns, 1);
        Ok(Read {
            from,
            said,
            reach: Reach { last, before },
        })
    }

    fn begun_by_others(&self, chat: &str) -> io::Result<HashSet<u64>> {
        let mut query = self.db.prepare_cached(OTHERS).map_err(db_err)?;
        let turns = query.query_map([chat], |row| row.get::<_, Option<u64>>(0));
        turns
            .and_then(|turns| turns.filter_map(Result::transpose).collect())
            .map_err(db_err)
    }

    /// The IDs of what other agents sent to the chat.
    fn sent_by_agents(&self, chat: &str) -> io::Result<HashSet<String>> {
        // The table is made with the first of its kind.
        if !(self.db.table_exists(None, "chat_agent_sends")).map_err(db_err)? {
            return Ok(HashSet::new());
        }
        let mut query = self
            .db
            .prepare_cached("SELECT operation FROM chat_agent_sends WHERE chat=?")
            .map_err(db_err)?;
        let sent = query.query_map([chat], |row| row.get(0));
        sent.and_then(Iterator::collect).map_err(db_err)
    }

    /// The turns the queue sent as one, by session. What the messages say plays no part in where
    /// one of them ends.
    fn batches(&self, chat: &str, from: u64) -> io::Result<HashMap<String, Batch>> {
        let mut batches = HashMap::<_, Batch>::new();
        if !(self.db.table_exists(None, "chat_queue_batch_items")).map_err(db_err)? {
            return Ok(batches);
        }
        let mut query = self
            .db
            .prepare_cached(
                "SELECT b.session,i.item,i.start_byte,i.size FROM chat_queue_batches b
                 JOIN chat_queue_batch_items i ON i.request=b.request
                 WHERE b.chat=? AND b.turn>=? ORDER BY i.position",
            )
            .map_err(db_err)?;
        let mut rows = query.query(params![chat, from]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let item = (|| Ok((row.get(1)?, row.get(2)?, row.get(3)?)))().map_err(db_err)?;
            let session = row.get(0).map_err(db_err)?;
            batches.entry(session).or_default().push(item);
        }
        Ok(batches)
    }
}

#[cfg(test)]
mod tests;
