//! Which unsent messages of a window were sent, by the IDs it kept them under. The note is part of
//! the commit that adds the message: after a crash the text does not come back, and a second window
//! that still shows it does not send it again.
use super::*;

#[cfg(test)]
mod tests;

/// Longer than a window keeps a message that is not sent.
const KEEP_MS: u64 = 40 * 24 * 60 * 60 * 1000;

pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_sent_drafts(id TEXT PRIMARY KEY,at INTEGER NOT NULL)",
    )
    .map_err(db_err)
}

impl Chats {
    /// The message that the user sends with this handle was kept as `draft`: under its first ID
    /// now, and under the others before it was changed.
    pub fn of_draft(mut self, draft: Vec<Uuid>) -> Self {
        self.attended = true;
        self.draft = draft;
        self
    }

    /// Refuses a message that was sent before. Caller holds the transaction that adds it.
    pub(super) fn note_draft(&self, db: &Connection) -> io::Result<()> {
        let Some(id) = self.draft.first() else {
            return Ok(());
        };
        if self.draft_sent(*id)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "This message was already sent from another tab or window. Send it again if you want it twice.",
            ));
        }
        db.execute(
            "DELETE FROM chat_sent_drafts WHERE at<?",
            [now().saturating_sub(KEEP_MS)],
        )
        .map_err(db_err)?;
        for id in &self.draft {
            db.execute(
                "INSERT OR IGNORE INTO chat_sent_drafts(id,at) VALUES(?,?)",
                params![id.to_string(), now()],
            )
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Whether the message kept under this ID was sent. In a group's room it is the post's request.
    pub fn draft_sent(&self, draft: Uuid) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_sent_drafts WHERE id=?1
                    UNION ALL SELECT 1 FROM bot_group_posts WHERE request=?1)",
                [draft.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }
}
