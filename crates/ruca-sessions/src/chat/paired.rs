//! A host-selected slot authorizes one new conversation. Recovering an old
//! slot must never attach to an unrelated chat supplied by a client.
pub mod context;
use super::{Chats, OptionalExtension, Provider, Uuid, db_err, invalid, params};
use rusqlite::{Transaction, TransactionBehavior};
use std::{io, path::Path};

/// A bounded text snapshot. No worker command, tool argument or attachment enters it.
pub struct AgentTurn {
    pub number: u64,
    pub state: String,
    pub updated: u64,
    pub prompt: String,
    pub answer: String,
}
impl Chats {
    /// The exact native turn that Continue is allowed to resume right now.
    pub fn paired_interruption(&self, id: Uuid) -> io::Result<Option<super::InterruptedTurn>> {
        let Some(turn) = self
            .history(id, None, 1)?
            .pop()
            .filter(super::Turn::was_interrupted)
        else {
            return Ok(None);
        };
        let Some(thread) = self.thread(id)? else {
            return Ok(None);
        };
        let Some(cut) = super::InterruptedTurn::new(&self.info(id)?, &turn, &thread) else {
            return Ok(None);
        };
        Ok(cut.current(&self.db)?.then_some(cut))
    }

    /// Only change the selected conversation, never the interactive picker
    /// defaults shared by future local conversations.
    pub fn set_paired_effort(
        &self,
        id: Uuid,
        expected_model: &str,
        effort: Option<String>,
    ) -> io::Result<()> {
        self.reconcile(id)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.check_manual(id)?;
        let info = self.info(id)?;
        let options = self.options(id, None, None)?;
        if info.provider != Provider::Codex
            || info.imported.is_some()
            || info.account.is_some_and(|account| !account.active)
            || options.model.as_deref() != Some(expected_model)
            || super::codex::efforts(Some(expected_model)).is_empty()
        {
            return Err(invalid(
                "Check the active model and selected Codex conversation",
            ));
        }
        let busy: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('queued','running'))",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if busy {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        super::codex::write_effort(
            &tx,
            id,
            &super::codex::Selection {
                model: options.model,
                effort,
                fast: false,
            },
        )?;
        tx.commit().map_err(db_err)
    }

    pub fn paired_messages(&self, id: Uuid, limit: u16) -> io::Result<Vec<AgentTurn>> {
        if !(1..=101).contains(&limit) {
            return Err(invalid("Choose a bounded conversation page"));
        }
        self.reconcile(id)?;
        let mut query = self
            .db
            .prepare(
                "SELECT number,state,coalesce(finished,created),prompt,substr(answer,1,4097)
             FROM turns WHERE chat=? ORDER BY number DESC LIMIT ?",
            )
            .map_err(db_err)?;
        query
            .query_map(params![id.to_string(), limit], |r| {
                let prompt = r.get::<_, String>(3)?;
                Ok(AgentTurn {
                    number: r.get(0)?,
                    state: r.get(1)?,
                    updated: r.get(2)?,
                    prompt: super::mentions::shown(&prompt).chars().take(4097).collect(),
                    answer: r.get(4)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)
    }

    /// Return (conversation, replayed). The owner sets the workspace, its
    /// registration, the provider and the slot UUID, independent of the client.
    pub fn create_paired_chat(
        &self,
        slot: Uuid,
        cwd: &Path,
        registration: &str,
        provider: Provider,
    ) -> io::Result<(Uuid, bool)> {
        self.paired_slot(slot, cwd, registration, provider, false)
    }

    /// A replay may only recover an existing slot. Missing sessions cannot
    /// be substituted by a new conversation after an ambiguous response.
    pub fn paired_slot(
        &self,
        slot: Uuid,
        cwd: &Path,
        registration: &str,
        provider: Provider,
        replay_only: bool,
    ) -> io::Result<(Uuid, bool)> {
        self.paired_slot_account(slot, cwd, registration, provider, replay_only, None)
    }

    pub fn paired_slot_account(
        &self,
        slot: Uuid,
        cwd: &Path,
        registration: &str,
        provider: Provider,
        replay_only: bool,
        account: Option<&super::accounts::Selection>,
    ) -> io::Result<(Uuid, bool)> {
        if account.is_some_and(|s| s.provider() != provider) {
            return Err(invalid("Account provider mismatch"));
        }
        let root = cwd.canonicalize()?;
        if slot.is_nil() || registration.is_empty() || root != cwd || !root.is_dir() {
            return Err(invalid("Choose an active chat workspace and creation slot"));
        }
        let path = serde_json::to_vec(root.as_os_str())?;
        let metadata = root.metadata()?;
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            serde_json::to_vec(&(registration, metadata.dev(), metadata.ino()))?
        };
        #[cfg(not(unix))]
        let identity = serde_json::to_vec(&(registration, metadata.created()?))?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS paired_chat_slots(
                slot TEXT PRIMARY KEY, chat TEXT NOT NULL UNIQUE, identity BLOB NOT NULL,
                cwd BLOB NOT NULL, provider TEXT NOT NULL
            )",
        )
        .map_err(db_err)?;
        let key = slot.to_string();
        let stored:Option<(String,bool)>=tx.query_row(
            "SELECT chat,identity=?2 AND cwd=?3 AND provider=?4 FROM paired_chat_slots WHERE slot=?1",
            params![key,identity,path,provider.name()], |row| Ok((row.get(0)?,row.get(1)?))
        ).optional().map_err(db_err)?;
        if let Some((value, matches)) = stored {
            if !matches {
                return Err(invalid(
                    "Creation slot is bound to a different workspace or provider",
                ));
            }
            let chat = value.parse().map_err(io::Error::other)?;
            let existing = self.info(chat)?;
            if existing.provider != provider
                || existing.cwd != root
                || existing.account.is_some() != account.is_some()
                || existing.imported.is_some()
                || account.is_some_and(|pin| !matches!(pin.bound(self, chat), Ok(true)))
            {
                return Err(invalid("The conversation bound to this slot has changed"));
            }
            self.check_manual(chat)?;
            tx.commit().map_err(db_err)?;
            return Ok((chat, true));
        }
        if replay_only {
            return Err(io::ErrorKind::NotFound.into());
        }
        let id = self.insert_chat(&root, provider)?;
        if let Some(pin) = account {
            pin.assign(self, id)?;
        }
        tx.execute(
            "INSERT INTO paired_chat_slots(slot,chat,identity,cwd,provider) VALUES(?,?,?,?,?)",
            params![key, id.to_string(), identity, path, provider.name()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok((id, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn simultaneous_claims_share_one_chat_and_reject_rebinding() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let folder = tempfile::tempdir()?;
        let root = folder.path().canonicalize()?;
        let store = Store::at(profile.path())?;
        let chats = store.chats()?;
        let private = chats.create(&root, Provider::Codex)?;
        let slot = Uuid::new_v4();
        let gate = std::sync::Barrier::new(2);
        let create = || {
            let connection = Store::at(profile.path())?.chats()?;
            gate.wait();
            connection.create_paired_chat(slot, &root, "registration", Provider::Codex)
        };
        let (a, b) = std::thread::scope(|scope| {
            let first = scope.spawn(create);
            let second = create();
            (first.join().unwrap(), second)
        });
        let (one, two) = (a?, b?);
        assert_eq!(one.0, two.0);
        assert_ne!(one.1, two.1);
        assert_ne!(one.0, private);
        assert_eq!(chats.list()?.len(), 2);
        assert!(
            chats
                .create_paired_chat(slot, &root, "new", Provider::Codex)
                .is_err()
        );
        assert!(
            chats
                .create_paired_chat(slot, &root, "registration", Provider::Claude)
                .is_err()
        );
        let other = tempfile::tempdir()?;
        assert!(
            chats
                .create_paired_chat(
                    slot,
                    &other.path().canonicalize()?,
                    "registration",
                    Provider::Codex
                )
                .is_err()
        );
        assert_eq!(chats.list()?.len(), 2);
        Ok(())
    }
}
