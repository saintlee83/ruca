//! Thread titles have their own version. One operation is the actual delivery
//! to one member, even when an owner post started several member turns.
use super::*;
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

#[derive(Serialize)]
pub struct Renamed {
    pub group: Group,
    pub thread: Room,
    pub replayed: bool,
}

pub(super) fn revision_sql(db: &Connection) -> io::Result<&'static str> {
    Ok(if bots::inbox::has(db, "bot_thread_titles")? {
        "CASE WHEN r.id!=r.g THEN coalesce((SELECT revision FROM bot_thread_titles WHERE room=r.id),1) END"
    } else {
        "CASE WHEN r.id!=r.g THEN 1 END"
    })
}

fn cut(text: &str, mut remaining: usize) -> &str {
    for (index, ch) in text.char_indices() {
        if ch.len_utf16() > remaining {
            return &text[..index];
        }
        remaining -= ch.len_utf16();
    }
    text
}

fn normalize(title: &str) -> io::Result<String> {
    let one_line = cut(title, 320)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let bounded = cut(&one_line, 80).trim_end();
    name(bounded)?;
    Ok(bounded.to_owned())
}

impl Chats {
    pub fn group_thread(&self, group: Uuid, thread: Uuid) -> io::Result<Room> {
        if group == thread {
            return Err(invalid(
                "Change the main room's title through the group name",
            ));
        }
        let version = revision_sql(&self.db)?;
        self.db
            .query_row(
                &format!(
                    "SELECT r.id,r.title,{version} FROM bot_group_rooms r WHERE r.g=? AND r.id=?"
                ),
                params![group.to_string(), thread.to_string()],
                |r| {
                    Ok(Room {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        revision: r.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("Choose an existing thread of this group"))
    }

    pub fn rename_group_thread(
        &self,
        group: Uuid,
        thread: Uuid,
        expected: u64,
        title: &str,
    ) -> io::Result<Renamed> {
        let title = normalize(title)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let mut room = self.group_thread(group, thread)?;
        let group = self.group(group)?;
        let revision = room
            .revision
            .ok_or_else(|| invalid("Choose a named thread"))?;
        let replayed =
            expected > 0 && room.title == title && expected.checked_add(1) == Some(revision);
        if expected != revision && !replayed {
            return Err(invalid(
                "The thread title changed. Read its latest revision.",
            ));
        }
        if room.title != title {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS bot_thread_titles(
                room TEXT PRIMARY KEY,revision INTEGER NOT NULL CHECK(revision>0))",
            )
            .map_err(db_err)?;
            let next = revision
                .checked_add(1)
                .ok_or_else(|| invalid("Thread revision overflow"))?;
            tx.execute(
                "INSERT INTO bot_thread_titles(room,revision) VALUES(?,?)
                 ON CONFLICT(room) DO UPDATE SET revision=excluded.revision",
                params![room.id, next],
            )
            .map_err(db_err)?;
            if tx
                .execute(
                    "UPDATE bot_group_rooms SET title=? WHERE id=? AND g=? AND id!=g",
                    params![title, room.id, group.id],
                )
                .map_err(db_err)?
                != 1
            {
                return Err(invalid("The group thread changed"));
            }
            room.title = title;
            room.revision = Some(next);
        }
        tx.commit().map_err(db_err)?;
        Ok(Renamed {
            group,
            thread: room,
            replayed,
        })
    }

    pub fn group_turn_rows(
        &self,
        group: Uuid,
        thread: Option<Uuid>,
        operation: Uuid,
        after: Option<u32>,
        limit: u16,
    ) -> io::Result<Value> {
        page(limit)?;
        let room = thread.unwrap_or(group).to_string();
        let group = group.to_string();
        self.require_group_room(&group, &room)?;
        // Follow the original membership, not today's roster. Rejoining creates
        // a new member chat and must not transfer or hide the former delivery.
        let sql = "FROM bot_group_posts p
            JOIN bot_group_deliveries d ON d.post=p.seq
            JOIN bot_group_chats c ON c.g=p.g AND c.room=p.room AND c.bot=d.bot AND c.chat=d.chat
            JOIN turns t ON t.chat=d.chat AND t.number=d.turn
            WHERE p.g=?1 AND p.room=?2 AND t.session=?3";
        let key = operation.to_string();
        let selected: Option<String> = self
            .db
            .query_row(
                &format!("SELECT t.chat {sql}"),
                params![group, room, key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(chat) = selected else {
            return Ok(json!({"items":[]}));
        };
        self.reconcile(chat.parse().map_err(io::Error::other)?)?;
        let row = self
            .db
            .query_row(
                &format!(
                    "SELECT d.bot,p.body,p.at,t.state,t.created,t.finished,t.answer {sql}
                AND t.chat=?4 AND length(CAST(p.body AS BLOB))<=65536
                AND length(CAST(t.answer AS BLOB))<=?5"
                ),
                params![group, room, key, chat, RESULT_LIMIT],
                |r| {
                    Ok(Delivery {
                        bot: r.get(0)?,
                        text: r.get(1)?,
                        posted: r.get(2)?,
                        state: r.get(3)?,
                        created: r.get(4)?,
                        finished: r.get(5)?,
                        answer: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("The selected delivery changed or is too large"))?;
        row.page(operation, after, limit)
    }
}

struct Delivery {
    bot: String,
    text: String,
    posted: u64,
    state: String,
    created: u64,
    finished: Option<u64>,
    answer: String,
}

impl Delivery {
    fn page(self, operation: Uuid, after: Option<u32>, limit: u16) -> io::Result<Value> {
        let (state, verdict) = match self.state.as_str() {
            "running" => ("running", None),
            "completed" => ("completed", Some("success")),
            "failed" => ("completed", Some("failure")),
            "canceled" | "cancelled" => ("interrupted", Some("cancellation")),
            "interrupted" => ("interrupted", None),
            _ => ("unverifiable", None),
        };
        let mut lifecycle = json!({"kind":"turn","turnId":operation,"state":state,"localState":self.state,
            "requestedAt":self.created,"userItemId":format!("{operation}:user:1")});
        if let Some(outcome) = verdict {
            lifecycle["outcome"] = json!(outcome);
        }
        if let Some(at) = self.finished {
            lifecycle["completedAt"] = json!(at);
        }
        // Fifty 8 KiB blocks still fit the 3 MiB reply budget after worst-case
        // JSON escaping. Only group-visible text is projected. The provider's
        // injected context, private tool inputs/outputs and errors stay local.
        let start = after.unwrap_or(0) as usize;
        let end = start.saturating_add(usize::from(limit));
        let mut items = vec![];
        let mut index = 0;
        let mut append = |item_id: String, revision: u32, body: Value, at: u64| {
            index += 1;
            if index > start && index <= end {
                items.push(json!({"itemId":item_id,"revision":revision,
                    "sequence":index,"observedAt":at,"body":body}));
            }
        };
        // Only settled answers have stable offsets. The live lifecycle is
        // still readable before the member's reply is complete.
        let answer = if matches!(self.state.as_str(), "running" | "queued") {
            ""
        } else {
            self.answer.as_str()
        };
        for (role, text, at) in [
            ("user", self.text.as_str(), self.posted),
            ("assistant", answer, self.finished.unwrap_or(self.created)),
        ] {
            let mut remaining = text;
            let mut part = 0;
            while !remaining.is_empty() {
                let mut n = remaining.len().min(8192);
                while !remaining.is_char_boundary(n) {
                    n -= 1;
                }
                part += 1;
                append(
                    format!("{operation}:{role}:{part}"),
                    1,
                    json!({"kind":"message","role":role,
                    "blocks":[{"type":"text","text":&remaining[..n]}]}),
                    at,
                );
                remaining = &remaining[n..];
            }
        }
        // The lifecycle keeps its identity as the reply becomes available.
        // Its former page position is never a message's identity.
        let revision = match self.state.as_str() {
            "queued" => 1,
            "running" => 2,
            _ => 3,
        };
        append(
            format!("{operation}:turn"),
            revision,
            lifecycle,
            self.finished.unwrap_or(self.created),
        );
        if start >= index {
            return Err(invalid("Choose a cursor within this operation"));
        }
        let mut result = json!({"items":items,"operationId":operation,"botId":self.bot});
        if index > end {
            result["nextAfter"] = json!(end);
        }
        Ok(result)
    }
}
