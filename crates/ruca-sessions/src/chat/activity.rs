//! Read only the most recent turn's state for an already open native chat.
//! Do not load its transcript, attachment data or tool output into Activity.
use super::{Chats, Provider, Uuid, db_err};
use rusqlite::OptionalExtension;
use std::{ffi::OsString, io, path::PathBuf};

#[derive(Debug, PartialEq)]
pub struct Snapshot {
    pub cwd: PathBuf,
    pub provider: &'static str,
    /// A local, unbound conversation can use the same validated provider
    /// thread as Continue in CLI. This reference never contains prompt text.
    pub terminal: Option<crate::TerminalChat>,
    /// Keep an empty conversation as the baseline for its first completion.
    pub turn: Option<u64>,
    pub state: String,
    /// The turn waits for the user's answer.
    pub asking: bool,
    pub created_ms: Option<u64>,
    /// None too for a turn that was cut off.
    pub finished_ms: Option<u64>,
}

impl Snapshot {
    /// The result it shows, by the version that the bots' marks have of it.
    pub fn result(&self) -> Option<String> {
        let ended = !matches!(self.state.as_str(), "queued" | "running");
        let turn = self.turn.filter(|_| ended)?;
        let finished = self.finished_ms.unwrap_or(0);
        Some(format!("{turn}/{}/{finished}", self.state))
    }
}

impl Chats {
    pub fn activity_snapshot(
        &self,
        id: Uuid,
        workspace: &std::path::Path,
    ) -> io::Result<Option<Snapshot>> {
        let Some(row) = self.read_activity(id)?.filter(|row| row.cwd == workspace) else {
            return Ok(None);
        };
        if !matches!(row.state.as_str(), "queued" | "running") {
            return Ok(Some(row));
        }
        // Match History's worker-liveness check without loading a turn body.
        // Restrict it to a native conversation in the requested workspace.
        self.reconcile(id)?;
        Ok(self.read_activity(id)?.filter(|row| row.cwd == workspace))
    }

    /// Without the compaction of an idle chat, which is nothing to come back for.
    fn read_activity(&self, id: Uuid) -> io::Result<Option<Snapshot>> {
        let mut q = self
            .db
            .prepare_cached(
                "SELECT c.cwd,c.provider,t.number,coalesce(t.state,''),t.finished,
                    CASE WHEN t.number IS NOT NULL AND typeof(c.thread) = 'text'
                      AND length(CAST(c.thread AS BLOB)) <= 45
                      AND NOT EXISTS(SELECT 1 FROM chat_provider_accounts h WHERE h.chat=c.id)
                    THEN c.thread END,
                    EXISTS(SELECT 1 FROM chat_asks a WHERE a.session=t.session AND a.state='pending'),
                    t.created
             FROM chats c LEFT JOIN turns t ON c.id=t.chat
               AND NOT EXISTS(SELECT 1 FROM chat_prompt_cache p WHERE p.compacted=t.number)
             WHERE c.id=? AND NOT EXISTS(SELECT 1 FROM chat_imports i WHERE i.chat=c.id)
             ORDER BY t.number DESC LIMIT 1",
            )
            .map_err(db_err)?;
        let row = q
            .query_row([id.to_string()], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })
            .optional()
            .map_err(db_err)?;
        let Some((cwd, provider, turn, state, finished_ms, thread, asking, created_ms)) = row
        else {
            return Ok(None);
        };
        let provider = Provider::stored(&provider);
        Ok(Some(Snapshot {
            cwd: serde_json::from_slice::<OsString>(&cwd)?.into(),
            provider: provider.name(),
            terminal: thread.and_then(|thread| crate::TerminalChat::new(id, provider, &thread)),
            turn,
            state,
            asking,
            created_ms,
            finished_ms,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn workspace_card_terminal_reference_needs_a_local_unbound_provider_thread() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().canonicalize()?;
        let store = Store::at(&folder.join("profile"))?;
        let chats = store.chats()?;
        let chat = chats.create(&folder, Provider::Codex)?;
        let terminal = || {
            chats
                .activity_snapshot(chat, &folder)
                .map(|s| s.and_then(|row| row.terminal))
        };
        let thread = Uuid::new_v4().to_string();
        chats
            .db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                rusqlite::params![thread, chat.to_string()],
            )
            .map_err(db_err)?;
        assert!(terminal()?.is_none());
        chats.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'completed','test',1)",rusqlite::params![chat.to_string(),Uuid::new_v4().to_string()]).map_err(db_err)?;
        assert_eq!(
            terminal()?,
            crate::TerminalChat::new(chat, Provider::Codex, &thread)
        );
        chats
            .db
            .execute(
                "INSERT INTO chat_provider_accounts(chat, account) VALUES(?,1)",
                [chat.to_string()],
            )
            .map_err(db_err)?;
        assert!(terminal()?.is_none());
        Ok(())
    }

    #[test]
    fn background_activity_reconciles_lost_workers_only_in_the_owning_workspace() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().canonicalize()?;
        let store = Store::at(&folder.join("profile"))?;
        let chats = store.chats()?;
        for state in ["queued", "running"] {
            let id = chats.create(&folder, Provider::Claude)?;
            assert!(
                chats
                    .activity_snapshot(id, &folder)?
                    .unwrap()
                    .turn
                    .is_none()
            );
            chats.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,'local test',0)",
                rusqlite::params![id.to_string(),Uuid::new_v4().to_string(),state]).map_err(db_err)?;
            assert!(
                chats
                    .activity_snapshot(id, &folder.join("other"))?
                    .is_none()
            );
            assert_eq!(chats.read_activity(id)?.unwrap().state, state);
            let after = chats.activity_snapshot(id, &folder)?.unwrap();
            assert_eq!(after.state, "interrupted");
            assert_eq!(chats.read_activity(id)?.unwrap(), after);
        }
        Ok(())
    }
}
