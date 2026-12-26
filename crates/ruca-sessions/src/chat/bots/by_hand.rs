//! Which turns in a bot's chats its owner started by hand, in Ruca on this computer. Only those
//! may stop to ask: a bot also works with nobody there, and that work must not wait for an answer.
use super::*;

#[cfg(test)]
mod tests;

/// A turn that waits for its owner's answer, for however long. The bot's other work goes on
/// without it, as if it had ended.
pub(in crate::chat) const WAITS: &str =
    "session IN (SELECT session FROM chat_asks WHERE state='pending')";

/// `chat_by_hand`: the messages the owner wrote in a bot's chat, by the ID that a message has in
/// the queue, on its way into a running turn and as a turn of its own. The trigger takes the mark
/// from a message whose words change, also when an earlier Ruca changes them.
pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_by_hand(id TEXT PRIMARY KEY,chat TEXT NOT NULL);
         CREATE TRIGGER IF NOT EXISTS chat_by_hand_reworded AFTER UPDATE OF prompt ON chat_prompts
         BEGIN DELETE FROM chat_by_hand WHERE id=NEW.id; END;",
    )
    .map_err(db_err)
}

/// Remembers it for a bot's chat. In any other, who wrote a message does not matter.
/// Caller holds the transaction that adds the message or its turn.
pub(in crate::chat) fn mark(db: &Connection, chat: Uuid, id: Uuid) -> io::Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO chat_by_hand(id,chat) SELECT ?1,?2 WHERE EXISTS(
            SELECT 1 FROM bot_work WHERE chat=?2 UNION ALL SELECT 1 FROM bot_threads WHERE chat=?2)",
        params![id.to_string(), chat.to_string()],
    )
    .map_err(db_err)?;
    Ok(())
}

impl Chats {
    /// Whether the user started this turn by hand. A bot's chat also gets messages from its
    /// automations, other bots, the command line and paired devices, so there each says it itself.
    pub(in crate::chat) fn by_hand(&self, chat: Uuid, admission: &Admission) -> io::Result<bool> {
        let written = match admission {
            _ if !self.attended => return Ok(false),
            Admission::Manual => None,
            Admission::Queued(id, _) | Admission::Continues(id) => Some(id.to_string()),
            _ => return Ok(false),
        };
        self.db
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=?1
                        UNION ALL SELECT 1 FROM run_workers WHERE chat=?1)
                    AND (?2 IS NULL OR EXISTS(SELECT 1 FROM chat_by_hand WHERE id=?2 AND chat=?1)
                        OR NOT EXISTS(SELECT 1 FROM bot_work WHERE chat=?1
                            UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1))",
                params![chat.to_string(), written],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// Whether this chat keeps to what an automation set up for it, also for a turn started by
    /// hand: one that only reads, one with the run's own arguments, which Codex takes only
    /// without asking, and one that an automation goes on in, whose next run would wait.
    pub(in crate::chat) fn keeps_to_its_run(
        &self,
        chat: Uuid,
        provider: Provider,
    ) -> io::Result<bool> {
        let key = chat.to_string();
        let kept = match provider {
            Provider::Claude => {
                let looks = "SELECT count(*) FROM bot_look_chats WHERE chat=?";
                delete::count(&self.db, looks, &key)? > 0
                    && self.stored_options(chat)?.permission.as_deref() == Some("ask")
            }
            Provider::Codex => !self.run_extra_args(&key, provider)?.is_empty(),
            _ => false,
        };
        if kept {
            return Ok(true);
        }
        let Some(bot) = self.bot_of_chat(chat)? else {
            return Ok(false);
        };
        // One that cannot be read must not hold back the owner's message.
        let Ok(jobs) = self.schedules(Some(bot)) else {
            return Ok(true);
        };
        for job in jobs {
            if job.enabled && self.conversation(&job)? == Some(chat) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
