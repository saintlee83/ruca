//! Retain a retry handle when an explicitly selected, previously approved provider PTY cannot resume.
use super::*;
use ring::digest::{SHA256, digest};

const MAX_AGE_MS: u64 = 14 * 24 * 60 * 60 * 1000;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    session_id: Uuid,
    ruca_recovery_pty: Uuid,
    reason: String,
    refused_at: u64,
    agent: String,
    cwd: Option<String>,
    worktree_id: String,
    command: String,
    identity_digest: String,
}

pub struct Restore {
    pub source: Uuid,
    target: Uuid,
    claim: Vec<u8>,
    agent: &'static str,
    command: String,
    worktree: String,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Choose a finished PTY with the same approved provider resume command and worktree",
    )
}

impl Restore {
    pub fn capture(
        store: &Store,
        source: Uuid,
        cwd: &Path,
        worktree: &str,
        argv: &[OsString],
        approval: &LaunchApproval,
    ) -> io::Result<Self> {
        let [exe, option, thread] = argv else {
            return Err(denied());
        };
        let program = Path::new(exe);
        let base = program.file_name().and_then(|s| s.to_str()).unwrap_or("");
        #[cfg(windows)]
        let base = base.strip_suffix(".exe").unwrap_or(base);
        let agent = match (base, option.to_str()) {
            ("claude", Some("--resume")) => "claude",
            ("codex", Some("resume")) => "codex",
            _ => return Err(denied()),
        };
        let raw = thread.to_str().ok_or_else(denied)?;
        let thread = raw
            .parse::<Uuid>()
            .ok()
            .filter(|id| !id.is_nil() && id.to_string() == raw)
            .ok_or_else(denied)?;
        let claim = approval.fingerprint(&cwd.canonicalize()?, argv)?;
        let prior = Self::validate_source(store, source, &claim)?;
        let has_origin=prior.db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('approved_start') WHERE name='recovered')",[],|r|r.get::<_,bool>(0)).map_err(db_err)?;
        let recovered = has_origin
            && prior
                .db
                .query_row("SELECT recovered FROM approved_start", [], |r| {
                    r.get::<_, bool>(0)
                })
                .map_err(db_err)?;
        let target_for = |previous: Uuid| {
            let id = digest(
                &SHA256,
                &[
                    b"ruca/legacy-restore/v1".as_slice(),
                    previous.as_bytes(),
                    &claim,
                ]
                .concat(),
            );
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&id.as_ref()[..16]);
            uuid::Builder::from_custom_bytes(bytes).into_uuid()
        };
        // Equivalent historical claims converge. Explicitly selecting the last recovery creates the next generation.
        let first = target_for(Uuid::nil());
        let target = if recovered || source == first {
            target_for(source)
        } else {
            first
        };
        Ok(Self {
            source,
            target,
            claim,
            agent,
            command: format!("{agent} {} {thread}", option.to_str().unwrap()),
            worktree: worktree.to_owned(),
        })
    }

    fn validate_source(store: &Store, source: Uuid, claim: &[u8]) -> io::Result<Session> {
        let prior = store.open(source)?;
        if !prior.approval_matches(claim)?
            || !matches!(prior.info()?.state, State::Exited | State::Stopped)
        {
            return Err(denied());
        }
        Ok(prior)
    }
    fn existing(&self, store: &Store) -> io::Result<Option<Session>> {
        if !store.root.join(self.target.to_string()).try_exists()? {
            return Ok(None);
        }
        let session = store.open(self.target)?;
        if !session.approval_matches(&self.claim)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Recovery PTY belongs to another command",
            ));
        }
        Ok(Some(session))
    }

    fn started(session: &Session) -> io::Result<bool> {
        Ok(matches!(
            session.info()?.state,
            State::Running | State::Exited | State::Stopped
        ))
    }

    fn database(store: &Store) -> io::Result<Connection> {
        let db = connect(&store.root.join("legacy-restores.sqlite3"), true)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS refused(runtime TEXT NOT NULL,source TEXT NOT NULL,claim BLOB NOT NULL,at INTEGER NOT NULL,record TEXT NOT NULL,PRIMARY KEY(runtime,claim));
             CREATE INDEX IF NOT EXISTS restore_age ON refused(runtime,at);").map_err(db_err)?;
        Ok(db)
    }

    fn clear(&self, db: &Connection, runtime: Uuid) -> io::Result<()> {
        db.execute(
            "DELETE FROM refused WHERE runtime=? AND claim=?",
            params![runtime.to_string(), &self.claim],
        )
        .map_err(db_err)?;
        Ok(())
    }

    fn record(&self, db: &Connection, runtime: Uuid, cwd: &Path, reason: &str) -> io::Result<()> {
        let at = now();
        let row = Record {
            session_id: self.source,
            ruca_recovery_pty: self.target,
            reason: reason.into(),
            refused_at: at,
            agent: self.agent.into(),
            cwd: cwd.to_str().map(str::to_owned),
            worktree_id: self.worktree.clone(),
            command: self.command.clone(),
            identity_digest: hex::encode(&self.claim),
        };
        // Replacement assigns a fresh row ID, preserving receipt order even within one millisecond.
        db.execute("INSERT OR REPLACE INTO refused(runtime,source,claim,at,record) VALUES (?1,?2,?3,?4,?5)",
            params![runtime.to_string(),self.source.to_string(),&self.claim,at,serde_json::to_string(&row)?]).map_err(db_err)?;
        db.execute("DELETE FROM refused WHERE runtime=?1 AND (at<?2 OR rowid IN (SELECT rowid FROM refused WHERE runtime=?1 ORDER BY at DESC,rowid DESC LIMIT -1 OFFSET 256))",
            params![runtime.to_string(),at.saturating_sub(MAX_AGE_MS)]).map_err(db_err)?;
        Ok(())
    }

    /// Return only the selected runtime and source. A successful fork can outlive the host process that initiated it.
    pub fn records(&self, store: &Store, runtime: Uuid) -> io::Result<Vec<Record>> {
        Self::validate_source(store, self.source, &self.claim)?;
        let mut db = Self::database(store)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let json = tx
            .query_row(
                "SELECT record FROM refused WHERE runtime=?1 AND source=?2 AND claim=?3 AND at>=?4",
                params![
                    runtime.to_string(),
                    self.source.to_string(),
                    &self.claim,
                    now().saturating_sub(MAX_AGE_MS)
                ],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?;
        let mut out = Vec::new();
        if let Some(json) = json {
            // A failed/incomplete or conflicting target cannot consume the previous recovery handle.
            let started = match self.existing(store) {
                Ok(Some(session)) => Self::started(&session)?,
                Ok(None) => false,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
                Err(e) => return Err(e),
            };
            if started {
                self.clear(&tx, runtime)?;
            } else {
                out.push(serde_json::from_str(&json)?);
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    pub fn start(
        &self,
        store: &Store,
        runtime: Uuid,
        cwd: &Path,
        argv: &[OsString],
        worker: &Path,
        approval: &LaunchApproval,
    ) -> io::Result<Session> {
        Self::validate_source(store, self.source, &self.claim)?;
        approval.check_catalog(store.root.parent().ok_or_else(denied)?)?;
        let program = argv.first().ok_or_else(denied)?;
        approval.check(cwd, Path::new(program))?;
        if approval.fingerprint(&cwd.canonicalize()?, argv)? != self.claim {
            return Err(denied());
        }
        let mut db = Self::database(store)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(session) = self.existing(store)? {
            if !Self::started(&session)? {
                return Err(io::Error::other(
                    "Could not confirm the recovery PTY started; inspect the original and recovery handles",
                ));
            }
            self.clear(&tx, runtime)?;
            tx.commit().map_err(db_err)?;
            return Ok(session);
        }
        let (pause, critical) = store.chats()?.scheduler_snapshot(false)?;
        if critical {
            self.record(&tx, runtime, cwd, "pressure")?;
            tx.commit().map_err(db_err)?;
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Legacy restore held by active pressure",
            ));
        }
        if pause.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Automatic work is paused",
            ));
        }
        let result = store.start_as(
            self.target,
            cwd,
            argv,
            worker,
            None,
            Some(ApprovedLaunch {
                approval,
                recovered: true,
            }),
        );
        match &result {
            Ok(session) if Self::started(session)? => self.clear(&tx, runtime)?,
            Ok(_) => return Err(io::Error::other("Recovery PTY has not started")),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.record(&tx, runtime, cwd, "host_cap")?
            }
            _ => {}
        }
        tx.commit().map_err(db_err)?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_restore_window_deduplicates_prunes_and_never_evicts_another_runtime() -> io::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let store = Store::at(&dir.path().join("profile"))?;
        let mut db = Restore::database(&store)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut restore = Restore {
            source: Uuid::nil(),
            target: Uuid::nil(),
            claim: vec![0; 32],
            agent: "codex",
            command: "codex resume fixed".into(),
            worktree: "fixture".into(),
        };
        restore.record(&tx, b, dir.path(), "host_cap")?;
        for index in 0..257 {
            restore.source = Uuid::from_u128(index);
            restore.claim = restore.source.as_bytes().to_vec();
            restore.record(&tx, a, dir.path(), "pressure")?;
        }
        let count = |id: Uuid| {
            tx.query_row(
                "SELECT count(*) FROM refused WHERE runtime=?",
                [id.to_string()],
                |row| row.get::<_, u32>(0),
            )
            .unwrap()
        };
        assert_eq!(count(a), 256);
        assert_eq!(count(b), 1);
        restore.record(&tx, a, dir.path(), "host_cap")?;
        assert_eq!(count(a), 256);
        tx.execute(
            "UPDATE refused SET at=0 WHERE runtime=?1 AND source=?2",
            params![a.to_string(), Uuid::from_u128(1).to_string()],
        )
        .map_err(db_err)?;
        restore.record(&tx, a, dir.path(), "pressure")?;
        assert_eq!(count(a), 255);
        restore.clear(&tx, a)?;
        assert_eq!(count(a), 254);
        // Reuse of one UUID for a different approved executable/argument fingerprint never clears the old claim.
        restore.source = Uuid::nil();
        restore.claim = vec![1; 32];
        restore.clear(&tx, b)?;
        assert_eq!(count(b), 1);
        restore.record(&tx, b, dir.path(), "pressure")?;
        assert_eq!(count(b), 2);
        restore.source = Uuid::new_v4();
        restore.record(&tx, b, dir.path(), "host_cap")?;
        assert_eq!(count(b), 2);
        restore.clear(&tx, b)?;
        assert_eq!(count(b), 1);
        Ok(())
    }
}
