//! Which answers in group rooms the owner has seen, and the text a find over a room reads.
use super::*;

/// An answer that ended and was not seen yet. A stop is the owner's own doing and never listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unseen {
    pub room: Uuid,
    pub turn: u64,
    pub failed: bool,
}

/// One row for each answer seen: members finish in any order, so no single mark can stand for all.
pub(in crate::chat) fn schema(tx: &Transaction<'_>) -> io::Result<()> {
    if bots::inbox::has(tx, "bot_group_answers_seen")? {
        return Ok(());
    }
    // What ended before there were marks is not news.
    tx.execute_batch(
        "CREATE TABLE bot_group_answers_seen(turn INTEGER PRIMARY KEY);
         INSERT INTO bot_group_answers_seen SELECT d.turn FROM bot_group_deliveries d
             JOIN turns t ON t.number=d.turn WHERE t.state NOT IN ('queued','running');",
    )
    .map_err(db_err)
}

impl Chats {
    pub fn unseen_group_answers(&self, group: Uuid) -> io::Result<Vec<Unseen>> {
        let mut query = self
            .db
            .prepare_cached(
                "SELECT r.id,t.number,t.state!='completed' FROM bot_group_rooms r
                 JOIN bot_group_posts p ON p.room=r.id
                 JOIN bot_group_deliveries d ON d.post=p.seq
                 JOIN turns t ON t.number=d.turn AND t.chat=d.chat
                 WHERE r.g=? AND t.state IN ('completed','failed','interrupted')
                   AND NOT EXISTS(SELECT 1 FROM bot_group_answers_seen s WHERE s.turn=t.number)",
            )
            .map_err(db_err)?;
        query
            .query_map([group.to_string()], |r| {
                let room: String = r.get(0)?;
                Ok(Unseen {
                    room: room.parse().map_err(|_| rusqlite::Error::InvalidQuery)?,
                    turn: r.get(1)?,
                    failed: r.get(2)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)
    }

    /// Marks only the answers that were on show: one that ends later stays unread.
    pub fn mark_group_answers_seen(&self, room: Uuid, turns: &[u64]) -> io::Result<()> {
        self.db
            .execute(
                "INSERT OR IGNORE INTO bot_group_answers_seen(turn)
                 SELECT t.number FROM bot_group_posts p JOIN bot_group_deliveries d ON d.post=p.seq
                 JOIN turns t ON t.number=d.turn
                 WHERE p.room=? AND t.state NOT IN ('queued','running')
                   AND t.number IN (SELECT value FROM json_each(?))",
                params![room.to_string(), serde_json::to_string(turns)?],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    /// The members' chats behind a group's rooms, those of members that left included.
    pub fn group_chats(&self, group: Uuid) -> io::Result<BTreeSet<String>> {
        ids(
            &self.db,
            "SELECT chat FROM bot_group_chats WHERE g=?",
            &group.to_string(),
        )
        .map(|chats| chats.into_iter().collect())
    }

    /// Visits a room's posts, the oldest first, from a single snapshot, each with its whole
    /// answers in the order `group_history` lists them. Return `false` to stop.
    pub fn visit_group_messages(
        &self,
        group: Uuid,
        room: Uuid,
        mut visit: impl FnMut(u64, &str, &[String]) -> bool,
    ) -> io::Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        self.require_group_room(&group.to_string(), &room.to_string())?;
        let mut posts = tx
            .prepare("SELECT seq,body FROM bot_group_posts WHERE room=? ORDER BY seq")
            .map_err(db_err)?;
        let mut answers = tx
            .prepare(&format!("SELECT t.answer {DELIVERIES}"))
            .map_err(db_err)?;
        let mut rows = posts.query([room.to_string()]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let post: u64 = row.get(0).map_err(db_err)?;
            let text: String = row.get(1).map_err(db_err)?;
            let answers = answers
                .query_map([post], |r| r.get(0))
                .map_err(db_err)?
                .collect::<Result<Vec<String>, _>>()
                .map_err(db_err)?;
            if !visit(post, &text, &answers) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
