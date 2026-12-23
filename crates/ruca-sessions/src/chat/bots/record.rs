//! What the store recorded in one bot conversation besides its turns, for a client to show among
//! them. Every text here was written by an agent, a person or a saved file name: it is data.
//!
//! Only records that name their conversation are here. A new automation or memory change has
//! one when it was made in a chat (`made_in`), and none from before Ruca kept it.
use super::*;
use inbox::has;
use std::ops::RangeInclusive;

/// The newest entries kept of one page of turns.
const ENTRIES: usize = 200;
/// The characters kept of one text.
const TEXT: usize = 4000;

/// A text, and whether its end was left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Excerpt {
    pub text: String,
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemChange {
    Added,
    /// The status it was given, with the note or reason.
    Moved(String),
    Edited,
    Commented,
    OwnerCommented,
    /// What was linked, by the automation's or task's name where there is one.
    Linked,
    /// Taken by the owner, or given back to a bot.
    Reassigned {
        owner: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    Item {
        bot: Uuid,
        number: u64,
        title: String,
        change: ItemChange,
        text: Option<Excerpt>,
    },
    /// The owner is asked which saved task to start.
    Gate {
        question: Excerpt,
        status: String,
        resolution: Option<String>,
    },
    /// A saved task went from this conversation to another bot's.
    HandedTo {
        bot: Uuid,
        name: String,
        chat: Uuid,
        saved: String,
        state: String,
        reply: Option<Excerpt>,
    },
    /// The turn is a task another bot handed over.
    HandedBy {
        bot: Uuid,
        name: String,
        chat: Uuid,
        saved: String,
    },
    /// A run's worker asked its coordinator.
    Asked { text: Excerpt, options: Vec<String> },
    /// The coordinator answered.
    Answered(Excerpt),
    /// An automation made here, by its name then.
    Automation {
        schedule: Uuid,
        name: String,
        /// It was not deleted since.
        exists: bool,
    },
    /// A fact added, reworded or forgotten here.
    Memory {
        old: Option<Excerpt>,
        new: Option<Excerpt>,
    },
    /// The turn is a post in a group's room.
    Posted {
        group: Uuid,
        name: String,
        room: Uuid,
        title: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The turn it came in with or after; none before the first.
    pub turn: Option<u64>,
    pub at_ms: u64,
    pub what: What,
}

impl Entry {
    /// It says where its turn came from, so it stands over that turn's message.
    pub fn heads_turn(&self) -> bool {
        matches!(self.what, What::HandedBy { .. } | What::Posted { .. })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// Oldest first.
    pub entries: Vec<Entry>,
    /// Older ones of these turns were left out.
    pub more: bool,
}

fn excerpt(text: String) -> Excerpt {
    match text.char_indices().nth(TEXT) {
        Some((end, _)) => Excerpt {
            text: text[..end].to_owned(),
            cut: true,
        },
        None => Excerpt { text, cut: false },
    }
}

fn uuid(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Uuid> {
    r.get::<_, String>(at)?
        .parse()
        .map_err(|_| rusqlite::Error::InvalidQuery)
}

impl Chats {
    /// The record of the turns `shown`, or of a conversation without turns. The first turn's
    /// record begins with what came before it, and the last turn's ends with the next turn.
    pub fn bot_record(&self, chat: Uuid, shown: Option<RangeInclusive<u64>>) -> io::Result<Record> {
        let id = chat.to_string();
        let handed = self.rows(
            "SELECT h.child FROM bot_handoffs h JOIN turns t ON t.number=h.turn
                 WHERE h.parent=?1 AND t.state IN ('queued','running')",
            params![id],
            |r| uuid(r, 0),
        )?;
        for child in handed {
            self.reconcile(child)?;
        }

        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let (turns, from, until) = match &shown {
            None => (vec![], 0, i64::MAX as u64),
            Some(shown) => {
                let turns: Vec<(u64, u64)> = self.rows(
                    "SELECT number,created FROM turns WHERE chat=? AND number BETWEEN ? AND ? ORDER BY number",
                    params![id, shown.start(), shown.end()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let (earlier, next): (bool, Option<u64>) = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND number<?2),
                            (SELECT created FROM turns WHERE chat=?1 AND number>?3 ORDER BY number LIMIT 1)",
                        params![id, shown.start(), shown.end()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .map_err(db_err)?;
                let from = turns.first().filter(|_| earlier).map_or(0, |turn| turn.1);
                (turns, from, next.unwrap_or(i64::MAX as u64))
            }
        };
        let page = (id.as_str(), from, until);
        let mut found = self.item_changes(chat, page)?;
        found.extend(self.gate_changes(page)?);
        found.extend(self.handoffs_sent(page)?);
        found.extend(self.run_messages(page)?);
        found.extend(self.automations_made(page)?);
        found.extend(self.memory_changes(page)?);
        // Each kind was read newest first. Entries of one moment keep the order they were made in.
        let mut entries: Vec<_> = found
            .into_iter()
            .rev()
            .map(|(at_ms, what)| Entry {
                turn: turns
                    .partition_point(|turn| turn.1 <= at_ms)
                    .checked_sub(1)
                    .map(|at| turns[at].0),
                at_ms,
                what,
            })
            .collect();
        entries.sort_by_key(|entry| entry.at_ms);
        let more = entries.len() > ENTRIES;
        entries.drain(..entries.len().saturating_sub(ENTRIES));
        if let Some(shown) = &shown {
            entries.extend(self.turn_sources(&id, shown)?);
        }
        Ok(Record { entries, more })
    }

    fn rows<T>(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
        read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> io::Result<Vec<T>> {
        self.db
            .prepare_cached(sql)
            .map_err(db_err)?
            .query_map(params, read)
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)
    }

    /// Snoozes are left out, and so is what an item went through with an earlier bot.
    fn item_changes(
        &self,
        chat: Uuid,
        (id, from, until): (&str, u64, u64),
    ) -> io::Result<Vec<(u64, What)>> {
        let Some(bot) = self.bot_of_chat(chat)? else {
            return Ok(vec![]);
        };
        self.rows(
            "SELECT at,number,title,kind,
                CASE kind WHEN 'owner_reassign' THEN json_extract(change,'$.assignee.kind')
                          ELSE json_extract(change,'$.status') END,
                substr(CASE
                    WHEN kind='link' THEN coalesce(CASE json_extract(change,'$.link_kind')
                        WHEN 'schedule' THEN (SELECT name FROM bot_schedules WHERE id=json_extract(change,'$.reference'))
                        WHEN 'task' THEN (SELECT title FROM bot_work WHERE chat=json_extract(change,'$.reference'))
                        END,json_extract(change,'$.reference'))
                    ELSE coalesce(json_extract(change,'$.text'),json_extract(change,'$.reason'),json_extract(change,'$.note'))
                END,1,?5)
             FROM (SELECT e.at,i.number,i.title,json_extract(e.operation,'$.change') AS change,
                       json_extract(e.operation,'$.change.kind') AS kind,e.revision
                   FROM bot_items i JOIN bot_item_events e ON e.item=i.number AND e.bot=i.bot
                   WHERE i.bot=?1 AND i.chat=?2 AND e.at>=?3 AND e.at<?4)
             WHERE kind!='snooze' ORDER BY at DESC,number DESC,revision DESC LIMIT ?6",
            params![bot.to_string(), id, from, until, TEXT + 1, ENTRIES + 1],
            |r| {
                let status: Option<String> = r.get(4)?;
                let change = match (r.get::<_, String>(3)?.as_str(), status) {
                    ("add", _) => ItemChange::Added,
                    ("set", Some(status)) => ItemChange::Moved(status),
                    ("comment", _) => ItemChange::Commented,
                    ("owner_comment", _) => ItemChange::OwnerCommented,
                    ("link", _) => ItemChange::Linked,
                    ("owner_reassign", to) => ItemChange::Reassigned {
                        owner: to.as_deref() == Some("owner"),
                    },
                    _ => ItemChange::Edited,
                };
                Ok((
                    r.get(0)?,
                    What::Item {
                        bot,
                        number: r.get(1)?,
                        title: r.get(2)?,
                        change,
                        text: r.get::<_, Option<String>>(5)?.map(excerpt),
                    },
                ))
            },
        )
    }

    fn gate_changes(&self, (id, from, until): (&str, u64, u64)) -> io::Result<Vec<(u64, What)>> {
        self.rows(
            "SELECT g.created,g.question,
                CASE WHEN g.status='pending' AND g.deadline<=?4 THEN 'timeout' ELSE g.status END,g.resolution
             FROM bot_gates g JOIN bot_work w ON w.chat=g.parent AND w.bot=g.bot
             WHERE w.chat=?1 AND g.created>=?2 AND g.created<?3 ORDER BY g.seq DESC LIMIT ?5",
            params![id, from, until, now(), ENTRIES + 1],
            |r| {
                Ok((
                    r.get(0)?,
                    What::Gate {
                        question: excerpt(r.get(1)?),
                        status: r.get(2)?,
                        resolution: r.get(3)?,
                    },
                ))
            },
        )
    }

    fn handoffs_sent(&self, (id, from, until): (&str, u64, u64)) -> io::Result<Vec<(u64, What)>> {
        self.rows(
            "SELECT t.created,h.target,json_extract(b.role,'$.name'),h.child,h.saved,t.state,
                substr(CASE WHEN t.state='completed' THEN t.answer ELSE t.error END,1,?4)
             FROM bot_handoffs h JOIN turns t ON t.number=h.turn AND t.chat=h.child
             JOIN bots b ON b.id=h.target
             WHERE h.parent=?1 AND t.created>=?2 AND t.created<?3 ORDER BY h.turn DESC LIMIT ?5",
            params![id, from, until, TEXT + 1, ENTRIES + 1],
            |r| {
                Ok((
                    r.get(0)?,
                    What::HandedTo {
                        bot: uuid(r, 1)?,
                        name: r.get(2)?,
                        chat: uuid(r, 3)?,
                        saved: r.get(4)?,
                        state: r.get(5)?,
                        reply: r
                            .get::<_, Option<String>>(6)?
                            .filter(|text| !text.trim().is_empty())
                            .map(excerpt),
                    },
                ))
            },
        )
    }

    fn run_messages(&self, (id, from, until): (&str, u64, u64)) -> io::Result<Vec<(u64, What)>> {
        // The table is made by the first question of a profile.
        if !has(&self.db, "run_mail")? {
            return Ok(vec![]);
        }
        self.rows(
            "SELECT m.created,m.parent IS NULL,m.body,m.options
             FROM run_workers w JOIN run_tasks k ON k.id=w.task
             JOIN turns t ON t.number=w.turn AND t.chat=w.chat
             JOIN run_mail m ON m.run=k.run AND m.dispatch=w.task AND m.session=t.session
             WHERE w.chat=?1 AND m.created>=?2 AND m.created<?3 ORDER BY m.seq DESC LIMIT ?4",
            params![id, from, until, ENTRIES + 1],
            |r| {
                let text = excerpt(r.get(2)?);
                Ok((
                    r.get(0)?,
                    if r.get(1)? {
                        What::Asked {
                            text,
                            options: serde_json::from_str(&r.get::<_, String>(3)?)
                                .unwrap_or_default(),
                        }
                    } else {
                        What::Answered(text)
                    },
                ))
            },
        )
    }

    fn automations_made(
        &self,
        (id, from, until): (&str, u64, u64),
    ) -> io::Result<Vec<(u64, What)>> {
        self.rows(
            "SELECT at,schedule,name,EXISTS(SELECT 1 FROM bot_schedules WHERE id=c.schedule)
             FROM bot_schedule_chats c WHERE chat=?1 AND at>=?2 AND at<?3
             ORDER BY at DESC,rowid DESC LIMIT ?4",
            params![id, from, until, ENTRIES + 1],
            |r| {
                Ok((
                    r.get(0)?,
                    What::Automation {
                        schedule: uuid(r, 1)?,
                        name: r.get(2)?,
                        exists: r.get(3)?,
                    },
                ))
            },
        )
    }

    fn memory_changes(&self, (id, from, until): (&str, u64, u64)) -> io::Result<Vec<(u64, What)>> {
        self.rows(
            "SELECT h.at,h.old,h.new FROM bot_memory_chats c JOIN bot_memory_history h ON h.seq=c.change
             WHERE c.chat=?1 AND h.at>=?2 AND h.at<?3 ORDER BY c.change DESC LIMIT ?4",
            params![id, from, until, ENTRIES + 1],
            |r| {
                Ok((
                    r.get(0)?,
                    What::Memory {
                        old: r.get::<_, Option<String>>(1)?.map(excerpt),
                        new: r.get::<_, Option<String>>(2)?.map(excerpt),
                    },
                ))
            },
        )
    }

    fn turn_sources(&self, id: &str, shown: &RangeInclusive<u64>) -> io::Result<Vec<Entry>> {
        let mut found = self.rows(
            "SELECT t.number,t.created,h.sender,json_extract(b.role,'$.name'),h.parent,h.saved
             FROM bot_handoffs h JOIN turns t ON t.number=h.turn AND t.chat=h.child
             JOIN bots b ON b.id=h.sender WHERE h.child=? AND h.turn BETWEEN ? AND ?",
            params![id, shown.start(), shown.end()],
            |r| {
                Ok(Entry {
                    turn: r.get(0)?,
                    at_ms: r.get(1)?,
                    what: What::HandedBy {
                        bot: uuid(r, 2)?,
                        name: r.get(3)?,
                        chat: uuid(r, 4)?,
                        saved: r.get(5)?,
                    },
                })
            },
        )?;
        found.extend(self.rows(
            "SELECT d.turn,p.at,g.id,g.name,m.id,m.title
             FROM bot_group_chats c JOIN turns t ON t.chat=c.chat
             JOIN bot_group_deliveries d ON d.turn=t.number AND d.chat=c.chat
             JOIN bot_group_posts p ON p.seq=d.post
             JOIN bot_groups g ON g.id=p.g JOIN bot_group_rooms m ON m.id=p.room
             WHERE c.chat=? AND t.number BETWEEN ? AND ? ORDER BY d.turn",
            params![id, shown.start(), shown.end()],
            |r| {
                Ok(Entry {
                    turn: r.get(0)?,
                    at_ms: r.get(1)?,
                    what: What::Posted {
                        group: uuid(r, 2)?,
                        name: r.get(3)?,
                        room: uuid(r, 4)?,
                        title: r.get(5)?,
                    },
                })
            },
        )?);
        Ok(found)
    }
}

#[cfg(test)]
mod tests;
