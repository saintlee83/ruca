//! The conversation a bot's new automation or memory change was made in. A change the owner
//! makes outside a conversation has none, and neither has one from before this was kept.
use super::*;

/// Given to the agent of a turn, so that what it changes with Ruca's commands names its chat.
pub(crate) const CHAT_ENV: &str = "RUCA_CHAT_ID";

pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_schedule_chats(
            schedule TEXT PRIMARY KEY,chat TEXT NOT NULL,name TEXT NOT NULL,at INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS bot_schedule_chat ON bot_schedule_chats(chat,at);
         CREATE TABLE IF NOT EXISTS bot_memory_chats(change INTEGER PRIMARY KEY,chat TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS bot_memory_chat ON bot_memory_chats(chat,change);
         CREATE TRIGGER IF NOT EXISTS bot_memory_chat_removed AFTER DELETE ON bot_memory_history
            BEGIN DELETE FROM bot_memory_chats WHERE change=OLD.seq; END;",
    )
    .map_err(db_err)
}

impl Chats {
    /// The conversation a change to `bot` is made in: the one `named`, which has to be the
    /// bot's, or else the one whose agent runs this command if that is the bot's.
    pub fn calling_chat(&self, bot: Uuid, named: Option<Uuid>) -> io::Result<Option<Uuid>> {
        if let Some(chat) = named {
            self.require_bot_chat(bot, chat)?;
            return Ok(named);
        }
        let own = env::var(CHAT_ENV).ok().and_then(|id| id.parse().ok());
        Ok(own.filter(|&chat| self.require_bot_chat(bot, chat).is_ok()))
    }

    /// Caller holds the transaction that creates the automation.
    pub fn record_schedule_chat(&self, schedule: Uuid, chat: Uuid) -> io::Result<()> {
        self.db
            .execute(
                "INSERT INTO bot_schedule_chats(schedule,chat,name,at)
                 SELECT id,?2,name,created FROM bot_schedules WHERE id=?1",
                params![schedule.to_string(), chat.to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Caller holds the transaction that changes the memory.
    pub(in crate::chat) fn record_memory_chat(
        &self,
        change: u64,
        chat: Option<Uuid>,
    ) -> io::Result<()> {
        if let Some(chat) = chat {
            self.db
                .execute(
                    "INSERT INTO bot_memory_chats(change,chat) VALUES(?,?)",
                    params![change, chat.to_string()],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
}
