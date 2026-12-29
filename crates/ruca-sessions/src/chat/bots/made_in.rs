//! The conversation a bot's new automation or memory change was made in, and the one whose agent
//! created a run. A change the owner makes outside a conversation has none, and neither has one
//! from before this was kept.
use super::*;
use ring::digest::{SHA256, digest};
use rusqlite::OptionalExtension;

/// Given to the agent of a turn, so that what it changes with Ruca's commands names its chat.
pub(crate) const CHAT_ENV: &str = "RUCA_CHAT_ID";
/// Proves which running turn a command comes from. Any process can set `CHAT_ENV` to another
/// chat, but only the agent of the turn is given this.
pub(crate) const TURN_ENV: &str = "RUCA_TURN";

pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_schedule_chats(
            schedule TEXT PRIMARY KEY,chat TEXT NOT NULL,name TEXT NOT NULL,at INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS bot_schedule_chat ON bot_schedule_chats(chat,at);
         CREATE TABLE IF NOT EXISTS bot_memory_chats(change INTEGER PRIMARY KEY,chat TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS bot_memory_chat ON bot_memory_chats(chat,change);
         CREATE TRIGGER IF NOT EXISTS bot_memory_chat_removed AFTER DELETE ON bot_memory_history
            BEGIN DELETE FROM bot_memory_chats WHERE change=OLD.seq; END;
         CREATE TABLE IF NOT EXISTS run_chats(run TEXT PRIMARY KEY,chat TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS run_chat ON run_chats(chat);",
    )
    .map_err(db_err)
}

impl Chats {
    /// Whether the agent of a chat runs this command, as far as it does not hide it: nothing in the
    /// same account can tell for certain.
    pub fn called_by_agent() -> bool {
        let given = |name| env::var_os(name).is_some();
        given(CHAT_ENV) || given(TURN_ENV)
    }

    fn turn_proof(&self, session: Uuid) -> PathBuf {
        self.store.root.join(session.to_string()).join("caller")
    }

    /// Gives the agent of this turn its proof. Ruca keeps only the digest.
    pub(in crate::chat) fn prove_turn(&self, session: Uuid, cmd: &mut Command) -> io::Result<()> {
        let proof = Uuid::new_v4();
        let kept = digest(&SHA256, proof.as_bytes());
        std::fs::write(self.turn_proof(session), kept)?;
        cmd.env(TURN_ENV, format!("{session}.{proof}"));
        Ok(())
    }

    /// The conversation whose agent runs this command. None when no running turn is proven.
    pub fn proven_chat(&self) -> io::Result<Option<Uuid>> {
        env::var(TURN_ENV).map_or(Ok(None), |proof| self.chat_of_proof(&proof))
    }

    fn chat_of_proof(&self, given: &str) -> io::Result<Option<Uuid>> {
        let ids = given.split_once('.').and_then(|(session, proof)| {
            Some((session.parse::<Uuid>().ok()?, proof.parse::<Uuid>().ok()?))
        });
        let Some((session, proof)) = ids else {
            return Ok(None);
        };
        let kept = std::fs::read(self.turn_proof(session)).ok();
        if kept.as_deref() != Some(digest(&SHA256, proof.as_bytes()).as_ref()) {
            return Ok(None);
        }
        self.db
            .query_row(
                "SELECT chat FROM turns WHERE session=? AND state='running'",
                [session.to_string()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?
            .map(|chat| chat.parse().map_err(io::Error::other))
            .transpose()
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proof_names_only_the_running_turn_it_was_given_to() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let turn = || -> io::Result<(Uuid, Uuid, String)> {
            let (chat, session) = (chats.create(root.path(), Provider::Claude)?, Uuid::new_v4());
            chats
                .db
                .execute(
                    "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'','running',1)",
                    [chat.to_string(), session.to_string()],
                )
                .map_err(db_err)?;
            std::fs::create_dir_all(chats.store.root.join(session.to_string()))?;
            let mut cmd = Command::new("agent");
            chats.prove_turn(session, &mut cmd)?;
            let given = cmd.get_envs().find(|(name, _)| *name == TURN_ENV);
            let given = given.unwrap().1.unwrap().to_str().unwrap().to_owned();
            Ok((chat, session, given))
        };
        let ((mine, session, proof), (other, theirs, _)) = (turn()?, turn()?);
        assert_ne!(mine, other);
        assert_eq!(chats.chat_of_proof(&proof)?, Some(mine));
        let secret = proof.split_once('.').unwrap().1;
        let kept = hex::encode(std::fs::read(chats.turn_proof(theirs))?);
        for forged in [
            format!("{theirs}.{secret}"),
            format!("{theirs}.{kept}"),
            theirs.to_string(),
            other.to_string(),
            format!("../{theirs}.{secret}"),
            String::new(),
        ] {
            assert_eq!(chats.chat_of_proof(&forged)?, None, "{forged}");
        }
        chats
            .db
            .execute(
                "UPDATE turns SET state='completed' WHERE session=?",
                [session.to_string()],
            )
            .map_err(db_err)?;
        assert_eq!(chats.chat_of_proof(&proof)?, None);
        Ok(())
    }
}
