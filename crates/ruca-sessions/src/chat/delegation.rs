//! Owner-approved local handoffs. Only the recipient's saved prompt enters its new conversation.
use super::*;
mod approved;
pub use approved::{Approval, Target};

// A target may use its installed CLI and local configuration. Never copy ambient credentials,
// agent sockets, per-session overrides, or the sender's Orca profile into the target process.
pub(super) fn provider_environment(cmd: &mut Command) {
    cmd.env_clear();
    for key in [
        "PATH",
        "HOME",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TZ",
        "TMPDIR",
        "TMP",
        "TEMP",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "SystemRoot",
        "SystemDrive",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PATHEXT",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    // Without the profile's name, Ruca's commands would change another one.
    if let Some(path) = env::var_os("PATH") {
        cmd.env("PATH", crate::own_programs::taken_back(path));
    }
}

/// An agent's program in the environment of its turn, for the turn and for what is asked beside it.
#[derive(Clone)]
pub(super) struct Agent {
    pub exe: PathBuf,
    pub handoff: bool,
}

impl Agent {
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.exe);
        shell_env::apply(&mut cmd);
        if self.handoff {
            provider_environment(&mut cmd);
        }
        // It names the folder Ruca was started in. OpenCode 1 would work there and run the plugins
        // of the project in it.
        cmd.env_remove("PWD");
        cmd
    }
}

#[derive(Serialize)]
pub struct Handoff {
    pub request_id: String,
    pub from_bot: String,
    pub to_bot: String,
    pub parent_chat: String,
    pub child_chat: String,
    pub turn: u64,
    pub saved: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Chats {
    pub fn allow_handoff(&self, from: Uuid, to: Uuid) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.bot(from)?;
        self.bot(to)?;
        let (from, to) = (from.to_string(), to.to_string());
        let cycle: bool = tx.query_row(
            "WITH RECURSIVE reachable(bot) AS (
                 SELECT ?2 UNION SELECT g.target FROM bot_handoff_grants g JOIN reachable r ON r.bot=g.sender
             ) SELECT EXISTS(SELECT 1 FROM reachable WHERE bot=?1)",
            params![from, to], |row| row.get(0)
        ).map_err(db_err)?;
        if cycle {
            return Err(invalid("a handoff grant would create a cycle"));
        }
        tx.execute(
            "INSERT INTO bot_handoff_grants(sender,target,generation) VALUES(?,?,?)
             ON CONFLICT(sender,target) DO NOTHING",
            params![from, to, Uuid::new_v4().to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    pub fn revoke_handoff(&self, from: Uuid, to: Uuid) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let (from, to) = (from.to_string(), to.to_string());
        // The provider worker claims its turn by changing queued to running. Revocation and that
        // claim serialize, so a still-queued request cannot start after its grant was removed.
        tx.execute(
            "UPDATE turns SET state='interrupted',error='handoff grant revoked before start'
             WHERE state='queued' AND number IN
                 (SELECT turn FROM bot_handoffs WHERE sender=? AND target=?)",
            params![from, to],
        )
        .map_err(db_err)?;
        tx.execute(
            "DELETE FROM bot_handoff_grants WHERE sender=? AND target=?",
            params![from, to],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    pub fn handoff_targets(&self, from: Uuid) -> io::Result<Vec<String>> {
        self.bot(from)?;
        let mut q = self
            .db
            .prepare("SELECT target FROM bot_handoff_grants WHERE sender=? ORDER BY target")
            .map_err(db_err)?;
        q.query_map([from.to_string()], |r| r.get(0))
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)
    }

    /// Reserve the receipt, fresh task and first provider turn in the same write transaction.
    /// Only the caller committing a new receipt starts a worker. An ambiguous replay never does.
    pub fn send_handoff(
        &self,
        request_id: Uuid,
        from: Uuid,
        parent: Uuid,
        to: Uuid,
        saved: &str,
        worker: &Path,
    ) -> io::Result<Handoff> {
        let target = Target {
            request: request_id,
            sender: from,
            parent,
            recipient: to,
            saved: saved.to_owned(),
        };
        self.dispatch_bound(&target, worker, None)
    }
    fn dispatch_bound(
        &self,
        target: &Target,
        worker: &Path,
        grant: Option<&Approval>,
    ) -> io::Result<Handoff> {
        let Target {
            request: request_id,
            sender: from,
            parent,
            recipient: to,
            ref saved,
        } = *target;
        let saved = saved.as_str();
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(grant) = grant {
            grant.validate(self)?;
        }
        let generation: String = tx
            .query_row(
                "SELECT generation FROM bot_handoff_grants WHERE sender=? AND target=?",
                params![from.to_string(), to.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the owner has not granted this directed handoff",
                )
            })?;
        let existing: Option<bool> = tx.query_row(
            "SELECT sender=?2 AND parent=?3 AND target=?4 AND saved=?5 AND grant_generation=?6 FROM bot_handoffs WHERE id=?1",
            params![request_id.to_string(),from.to_string(),parent.to_string(),to.to_string(),saved,generation],
            |r| r.get(0),
        ).optional().map_err(db_err)?;
        if let Some(matches) = existing {
            if !matches {
                return Err(invalid(
                    "request ID already belongs to a different handoff or grant",
                ));
            }
            tx.commit().map_err(db_err)?;
            return self.handoff(request_id);
        }
        let eligible: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_work WHERE chat=?1 AND bot=?2)
                 AND EXISTS(SELECT 1 FROM turns WHERE chat=?1)
                 AND NOT EXISTS(SELECT 1 FROM bot_handoffs WHERE child=?1)",
                params![parent.to_string(), from.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !eligible {
            return Err(invalid(
                "the sender must own the parent task and a delegated task cannot hand off again",
            ));
        }
        let target = self.bot(to)?;
        if target.paused {
            return Err(io::Error::other(format!(
                "{} is paused, so do the work yourself or tell the asker to try again once its owner unpauses it.",
                target.role.name
            )));
        }
        let prompt = self.saved_prompt(to, saved)?;
        target.provider.executable()?;
        let worker = worker.canonicalize()?;
        let child = self.insert_task(&target, saved)?;
        let sid = Uuid::new_v4();
        tx.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'queued',?)",
            params![child.to_string(), sid.to_string(), prompt, now()],
        )
        .map_err(db_err)?;
        let turn = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO bot_handoffs(id,sender,target,grant_generation,parent,child,turn,saved)
             VALUES(?,?,?,?,?,?,?,?)",
            params![
                request_id.to_string(),
                from.to_string(),
                to.to_string(),
                generation,
                parent.to_string(),
                child.to_string(),
                turn,
                saved
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        self.start_provider_turn(sid, &target.cwd, target.provider, &worker)?;
        self.handoff(request_id)
    }

    fn read_handoff(&self, id: &str, include_answer: bool) -> io::Result<Handoff> {
        let child: String = self
            .db
            .query_row("SELECT child FROM bot_handoffs WHERE id=?", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown handoff request"))?;
        self.reconcile(child.parse().map_err(io::Error::other)?)?;
        self.db
            .query_row(
                "SELECT h.id,h.sender,h.target,h.parent,h.child,h.turn,h.saved,t.state,
                    CASE WHEN ?2 AND t.state='completed' THEN t.answer END,t.error
             FROM bot_handoffs h JOIN turns t ON t.number=h.turn AND t.chat=h.child WHERE h.id=?1",
                params![id, include_answer],
                |r| {
                    Ok(Handoff {
                        request_id: r.get(0)?,
                        from_bot: r.get(1)?,
                        to_bot: r.get(2)?,
                        parent_chat: r.get(3)?,
                        child_chat: r.get(4)?,
                        turn: r.get(5)?,
                        saved: r.get(6)?,
                        state: r.get(7)?,
                        answer: r.get(8)?,
                        error: r.get(9)?,
                    })
                },
            )
            .map_err(db_err)
    }

    pub fn handoff(&self, id: Uuid) -> io::Result<Handoff> {
        self.read_handoff(&id.to_string(), true)
    }

    pub fn handoffs(&self, parent: Uuid, limit: u16) -> io::Result<Vec<Handoff>> {
        let mut q = self
            .db
            .prepare("SELECT id FROM bot_handoffs WHERE parent=? ORDER BY turn DESC LIMIT ?")
            .map_err(db_err)?;
        let ids = q
            .query_map(params![parent.to_string(), limit.clamp(1, 100)], |r| {
                r.get::<_, String>(0)
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        ids.iter().map(|id| self.read_handoff(id, false)).collect()
    }
}
