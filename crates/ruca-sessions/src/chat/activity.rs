//! Read only the most recent turn's state for an already open native chat.
//! Do not load its transcript, attachment data or tool output into Activity.
use super::{Chats, Conversation, Provider, Store, Uuid, db_err};
use rusqlite::OptionalExtension;
use std::{collections::HashMap, ffi::OsString, io, path::PathBuf};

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

/// A chat whose turn waits or runs, wherever it is and whether or not a window shows it.
#[derive(Clone, Debug)]
pub struct BusyChat {
    pub chat: Conversation,
    pub agent: &'static str,
    pub sent_ms: u64,
    /// Since when the turn waits for the user's answer.
    pub asked_ms: Option<u64>,
}

impl Store {
    /// Every chat at work, without those put to sleep. It looks at the worker of each, so call it
    /// off the UI thread.
    pub fn busy_chats(&self) -> io::Result<Vec<BusyChat>> {
        const BUSY: &str = "SELECT chat FROM turns WHERE state IN ('queued','running')";
        // An unused profile has no chat database, and looking must not make one.
        if !self.root.join(super::DATABASE).exists() {
            return Ok(vec![]);
        }
        let chats = self.chats()?;
        let mut unknown = vec![];
        for id in chats.ids(BUSY)? {
            // Of one whose worker cannot be read nobody knows that it works.
            if chats.reconcile(id).is_err() {
                unknown.push(id);
            }
        }
        // The compaction of an idle chat is nothing to come back for.
        let mut turns = chats
            .db
            .prepare(
                "SELECT t.chat,t.created,(SELECT min(a.created) FROM chat_asks a
                    WHERE a.session=t.session AND a.state='pending')
                 FROM turns t WHERE t.state IN ('queued','running')
                    AND NOT EXISTS(SELECT 1 FROM chat_prompt_cache p WHERE p.compacted=t.number)",
            )
            .map_err(db_err)?;
        let turns: HashMap<String, (u64, Option<u64>)> = turns
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)?;
        let busy = chats.listed_by(&format!("?1 IS NULL AND c.id IN ({BUSY})"), None)?;
        Ok(busy
            .into_iter()
            .filter(|chat| !unknown.contains(&chat.id))
            .filter_map(|chat| {
                let (sent_ms, asked_ms) = *turns.get(&chat.id.to_string())?;
                Some(BusyChat {
                    agent: chat.provider.name(),
                    chat,
                    sent_ms,
                    asked_ms,
                })
            })
            .collect())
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

    #[test]
    fn busy_chats_are_those_with_a_live_turn_in_any_folder() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().canonicalize()?;
        let store = Store::at(&folder.join("profile"))?;
        assert!(store.busy_chats()?.is_empty());
        let made = store.root.join(super::super::DATABASE).exists();
        assert!(!made, "looking makes no database");
        let chats = store.chats()?;
        // One sent in an hour can still get the worker it lacks.
        let later = crate::now() + 3_600_000;
        let turn = |place: &str, state: &str, created: u64| -> io::Result<(Uuid, String)> {
            let id = chats.create(&folder.join(place), Provider::Claude)?;
            let session = Uuid::new_v4().to_string();
            let sql = "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,?,?)";
            let row = rusqlite::params![id.to_string(), session, state, place, created];
            chats.db.execute(sql, row).map_err(db_err)?;
            Ok((id, session))
        };
        for place in ["asks", "works", "ended", "lost", "tidies"] {
            std::fs::create_dir(folder.join(place))?;
        }
        let (asks, session) = turn("asks", "running", later)?;
        let (works, _) = turn("works", "running", later)?;
        turn("ended", "completed", later)?;
        let (lost, _) = turn("lost", "running", 1)?;
        let (tidies, _) = turn("tidies", "running", later)?;
        let add =
            "INSERT INTO chat_asks(item,chat,session,created,label,state) VALUES(?,?,?,?,'',?)";
        for (item, at, state) in [
            ("a", 5, "answered"),
            ("b", 9, "pending"),
            ("c", 7, "pending"),
        ] {
            let row = rusqlite::params![item, asks.to_string(), session, at, state];
            chats.db.execute(add, row).map_err(db_err)?;
        }
        chats
            .db
            .execute(
                "INSERT INTO chat_prompt_cache(chat,compacted)
                 SELECT chat,number FROM turns WHERE chat=?",
                [tidies.to_string()],
            )
            .map_err(db_err)?;
        let mut busy = store.busy_chats()?;
        busy.sort_by_key(|busy| busy.chat.title.clone());
        let found: Vec<_> = busy
            .iter()
            .map(|busy| (busy.chat.id, busy.chat.title.as_deref(), busy.asked_ms))
            .collect();
        let expected = [(asks, Some("asks"), Some(7)), (works, Some("works"), None)];
        assert_eq!(found, expected);
        assert_eq!(busy[0].chat.cwd, folder.join("asks"));
        assert_eq!(chats.read_activity(lost)?.unwrap().state, "interrupted");
        Ok(())
    }
}
