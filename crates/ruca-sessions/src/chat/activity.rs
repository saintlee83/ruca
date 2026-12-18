//! Read only the most recent turn's state for an already open native chat.
//! Do not load its transcript, attachment data or tool output into Activity.
use super::{Chats, Provider, Uuid, db_err};
use rusqlite::OptionalExtension;
use std::{ffi::OsString, io, path::PathBuf};

#[derive(Debug, PartialEq)]
pub struct Snapshot {
    pub cwd: PathBuf,
    pub provider: &'static str,
    /// Keep an empty conversation as the baseline for its first completion.
    pub turn: Option<u64>,
    pub state: String,
    pub finished_ms: Option<u64>,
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

    fn read_activity(&self, id: Uuid) -> io::Result<Option<Snapshot>> {
        let mut q = self
            .db
            .prepare_cached(
                "SELECT c.cwd,c.provider,t.number,coalesce(t.state,''),t.finished
             FROM chats c LEFT JOIN turns t ON c.id=t.chat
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
                ))
            })
            .optional()
            .map_err(db_err)?;
        let Some((cwd, provider, turn, state, finished_ms)) = row else {
            return Ok(None);
        };
        Ok(Some(Snapshot {
            cwd: serde_json::from_slice::<OsString>(&cwd)?.into(),
            provider: Provider::parse(&provider)?.name(),
            turn,
            state,
            finished_ms,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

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
