//! One launch UUID selects one execution surface across host restarts. Only
//! a hash of the operator-selected scope is stored, never arguments or prompts.
use super::*;
use ring::digest::{SHA256, digest};

pub enum Target<'a> {
    Chat {
        cwd: &'a Path,
        provider: chat::Provider,
    },
    NamedChat {
        cwd: &'a Path,
        account: &'a chat::accounts::Selection,
    },
    Terminal {
        cwd: &'a Path,
        argv: &'a [OsString],
        approval: &'a LaunchApproval,
    },
}

impl Store {
    /// Reserve an operation before creating either kind of session. Each
    /// surface also checks its durable session identity. A recorded intent on
    /// its own is never evidence that a launch actually completed.
    pub fn bind_agent_operation(
        &self,
        id: Uuid,
        registration: &str,
        target: Target<'_>,
        replay_only: bool,
    ) -> io::Result<()> {
        if id.is_nil() || registration.is_empty() {
            return Err(invalid("Choose a valid launch request"));
        }
        let target = match target {
            Target::Chat { cwd, provider } => {
                serde_json::to_vec(&("chat", registration, cwd.as_os_str(), provider))?
            }
            Target::NamedChat { cwd, account } => serde_json::to_vec(&(
                "named-chat",
                registration,
                cwd.as_os_str(),
                account.binding()?,
            ))?,
            Target::Terminal {
                cwd,
                argv,
                approval,
            } => serde_json::to_vec(&("terminal", registration, approval.fingerprint(cwd, argv)?))?,
        };
        let hash = digest(&SHA256, &target);
        let mut db = self.capacity_db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS agent_launch_intents(
              id TEXT PRIMARY KEY, fingerprint BLOB NOT NULL
            )",
        )
        .map_err(db_err)?;
        let key = id.to_string();
        let previous: Option<Vec<u8>> = tx
            .query_row(
                "SELECT fingerprint FROM agent_launch_intents WHERE id=?",
                [&key],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        match previous {
            Some(saved) if saved == hash.as_ref() => Ok(()),
            Some(_) => Err(io::ErrorKind::AlreadyExists.into()),
            None if replay_only => Err(io::ErrorKind::NotFound.into()),
            None => {
                tx.execute(
                    "INSERT INTO agent_launch_intents(id,fingerprint) VALUES(?,?)",
                    params![key, hash.as_ref()],
                )
                .map_err(db_err)?;
                tx.commit().map_err(db_err)
            }
        }
    }

    pub fn replay_approved_terminal(
        &self,
        id: Uuid,
        cwd: &Path,
        argv: &[OsString],
        approval: &LaunchApproval,
    ) -> io::Result<Session> {
        let program = argv
            .first()
            .map(Path::new)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| invalid("Missing approved executable"))?;
        approval.check(cwd, program)?;
        let session = self.open(id)?;
        if !session.approval_matches(&approval.fingerprint(cwd, argv)?)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_cannot_create_a_missing_session_or_retarget_a_claim() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::at(tmp.path())?;
        let cwd = tmp.path().canonicalize()?;
        let id = Uuid::new_v4();
        let target = |provider| Target::Chat {
            cwd: &cwd,
            provider,
        };
        let codex = chat::Provider::Codex;
        assert!(
            store
                .bind_agent_operation(id, "one", target(codex), true)
                .is_err()
        );
        store.bind_agent_operation(id, "one", target(codex), false)?;
        let reopened = Store::at(tmp.path())?;
        reopened.bind_agent_operation(id, "one", target(codex), true)?;
        assert!(
            reopened
                .bind_agent_operation(id, "two", target(codex), false)
                .is_err()
        );
        assert!(
            reopened
                .bind_agent_operation(id, "one", target(chat::Provider::Claude), false)
                .is_err()
        );
        let db = reopened.chats()?;
        assert!(db.paired_slot(id, &cwd, "one", codex, true).is_err());
        assert!(db.list()?.is_empty());
        let (chat, replayed) = db.paired_slot(id, &cwd, "one", codex, false)?;
        assert!(!replayed);
        assert_eq!(db.paired_slot(id, &cwd, "one", codex, true)?, (chat, true));
        Ok(())
    }
}
