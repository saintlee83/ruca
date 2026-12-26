//! What the user said in one chat, with the start of each reply, for the list beside the chat.
use super::{Chats, Uuid, db_err, steps::Step};
use rusqlite::params;
use std::io;

/// How many characters of a reply are kept.
const START: usize = 600;
const SINCE: &str = "SELECT number,created,prompt,image_ids<>'[]',
        CASE WHEN instr(steps,'\"steer\"') THEN steps ELSE '[]' END,answer
     FROM turns WHERE chat=? AND number>=? ORDER BY number";

#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub turn: u64,
    /// Its place among the messages of the turn. The first one began it.
    pub part: usize,
    pub at_ms: u64,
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

fn start(reply: &str) -> String {
    reply.trim_start().chars().take(START).collect()
}

impl Chats {
    /// The user's messages, oldest first, from the last turn of `reach` on. That turn may still
    /// run. All of them if the turns before it are not those that were read. What an automation
    /// sent is left out.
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
        let runs = self.chat_runs(id, from..=i64::MAX as u64)?;
        let runs: std::collections::HashSet<_> = runs.into_iter().map(|run| run.turn).collect();
        let mut query = snapshot.prepare_cached(SINCE).map_err(db_err)?;
        let mut rows = query.query(params![chat, from]).map_err(db_err)?;
        let (mut said, mut turns, mut last) = (vec![], 0, from);
        while let Some(row) = rows.next().map_err(db_err)? {
            let text = |i: usize| {
                let text = row.get_ref(i).map_err(db_err)?;
                text.as_str().map_err(io::Error::other)
            };
            last = row.get(0).map_err(db_err)?;
            turns += 1;
            let (steps, answer): (Vec<Step>, _) = (serde_json::from_str(text(4)?)?, text(5)?);
            let created = row.get(1).map_err(db_err)?;
            let mut messages = vec![];
            let mut read = 0;
            let mut message = (created, text(2)?, row.get(3).map_err(db_err)?);
            for step in &steps {
                let Some(steer) = &step.steer else { continue };
                let until = steer.after.clamp(read, answer.len());
                messages.push((message, answer.get(read..until)));
                let at = step.started_ms.unwrap_or(created);
                message = (at, &step.target, !steer.images.is_empty());
                read = until;
            }
            messages.push((message, answer.get(read..)));
            let skipped = usize::from(runs.contains(&last));
            let messages = messages.into_iter().enumerate().skip(skipped);
            for (part, ((at_ms, text, pictures), reply)) in messages {
                said.push(Said {
                    turn: last,
                    part,
                    at_ms,
                    text: text.to_owned(),
                    pictures,
                    reply: start(reply.unwrap_or_default()),
                });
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
}

#[cfg(test)]
mod tests;
