//! Plan mode of a Claude chat: the turn reads and thinks, and goes on to change things only once
//! the user approved the plan Claude shows. Plan stays on for the chat until then, as in Orca.
use super::{Chats, Connection, Provider, Uuid, db_err, invalid, params};
use std::io;

/// `chat_plans`: without a plan, a chat, an unsent new chat's draft, a queued message or a turn's
/// session that is in Plan mode. With one, the plan an ask showed.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS chat_plans(id TEXT PRIMARY KEY,plan TEXT);")
        .map_err(db_err)
}

pub(super) fn on(db: &Connection, id: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_plans WHERE id=? AND plan IS NULL)",
        [id],
        |r| r.get(0),
    )
    .map_err(db_err)
}

pub(super) fn set(db: &Connection, id: &str, on: bool) -> io::Result<()> {
    let sql = if on {
        "INSERT OR IGNORE INTO chat_plans(id) VALUES(?)"
    } else {
        "DELETE FROM chat_plans WHERE id=? AND plan IS NULL"
    };
    db.execute(sql, [id]).map_err(db_err)?;
    Ok(())
}

pub(super) fn keep(db: &Connection, item: Uuid, plan: &str) -> io::Result<()> {
    db.execute(
        "INSERT INTO chat_plans(id,plan) VALUES(?,?)",
        params![item.to_string(), plan],
    )
    .map_err(db_err)?;
    Ok(())
}

/// How Claude is started to plan. By default its own model would decide which commands run while
/// planning; with that off, it asks for what is not only reading.
pub(super) const ARGS: [&str; 4] = [
    "--permission-mode",
    "plan",
    "--settings",
    r#"{"useAutoModeDuringPlan":false}"#,
];

impl Chats {
    /// Whether the chat's next message from the desktop is planned first. None for a chat that
    /// has no Plan mode: only a Claude chat of the user's own can show a plan to someone.
    pub fn plan_mode(&self, chat: Uuid) -> io::Result<Option<bool>> {
        let info = self.info(chat)?;
        if info.provider != Provider::Claude || info.imported.is_some() || self.managed(chat)? {
            return Ok(None);
        }
        on(&self.db, &chat.to_string()).map(Some)
    }

    pub fn set_plan_mode(&self, chat: Uuid, plan: bool) -> io::Result<()> {
        if plan && self.plan_mode(chat)?.is_none() {
            return Err(invalid("This chat has no Plan mode"));
        }
        set(&self.db, &chat.to_string(), plan)
    }

    /// The same for a chat that is not created yet, by the name its saved draft has.
    pub fn draft_plan_mode(&self, draft: &str) -> io::Result<bool> {
        on(&self.db, draft)
    }

    pub fn set_draft_plan_mode(&self, draft: &str, plan: bool) -> io::Result<()> {
        set(&self.db, draft, plan)
    }

    /// Nobody can approve a plan where no one is at the desktop, and going on without Plan mode
    /// could change what the user wanted planned first.
    pub(super) fn check_can_go_on(&self, chat: Uuid) -> io::Result<()> {
        if !self.attended && on(&self.db, &chat.to_string())? {
            return Err(invalid(
                "This chat is in Plan mode. Continue it in Ruca on the desktop.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
