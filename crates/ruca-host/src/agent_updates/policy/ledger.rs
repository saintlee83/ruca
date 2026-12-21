//! Durable, profile-local consent and keyed admissions. The history page
//! retains live requests and never erases a retry fence.
use super::{AutoRequest, CONFLICT, Mode, STALE, ServiceFault, UNAVAILABLE, hash, now};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;

const DAY_MS: u64 = 86_400_000;

fn file(root: &Path, name: &str) -> Result<PathBuf> {
    let path = root.join(name);
    if !path.try_exists()? {
        match tempfile::NamedTempFile::new_in(root)?.persist_noclobber(&path) {
            Ok(_) => (),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_file(),
        "Select an ordinary private update state file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.nlink() == 1
                && meta.mode() & 0o077 == 0
                && meta.uid() == rustix::process::geteuid().as_raw(),
            "The update state file must belong to this user and be private"
        );
    }
    Ok(path)
}

pub(in crate::agent_updates) struct OperationLease(File);

impl Drop for OperationLease {
    fn drop(&mut self) {
        // On Unix a concurrent fork can hold a duplicate of this file
        // description until exec. Closing just our descriptor would then
        // leave a completed operation looking busy to its next caller.
        let _ = self.0.unlock();
    }
}

pub(in crate::agent_updates) fn operation_lock(profile: &Path) -> Result<OperationLease> {
    let root = ruca_sessions::owner_directory(&profile.join("agent-cli-updates"))?;
    let path = file(&root, "operation.lock")?;
    let mut opts = File::options();
    opts.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let lease = opts.open(&path)?;
    lease.try_lock()?;
    ensure!(
        Handle::from_file(lease.try_clone()?)? == Handle::from_path(&path)?,
        "Update lock replaced"
    );
    Ok(OperationLease(lease))
}

#[cfg(all(test, unix))]
#[test]
fn releasing_a_completed_update_unlocks_even_while_a_duplicate_descriptor_is_open() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    fs::create_dir(&profile)?;
    let lease = operation_lock(&profile)?;
    let inherited = lease.0.try_clone()?;
    assert!(operation_lock(&profile).is_err());
    drop(lease);
    let next = operation_lock(&profile)?;
    drop(inherited);
    assert!(operation_lock(&profile).is_err());
    drop(next);
    Ok(())
}

#[cfg(unix)]
type FileIdentity = (u64, u64);
#[cfg(not(unix))]
type FileIdentity = Handle;

fn identity(path: &Path) -> Result<FileIdentity> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file(), "Update database unavailable");
    // Never open a second descriptor for a live SQLite inode on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        Ok(Handle::from_path(path)?)
    }
}

pub(super) struct Ledger {
    db: Mutex<Connection>,
    path: PathBuf,
    identity: FileIdentity,
    scope: String,
    binding: String,
}

const RECEIPT: &str = "
    SELECT r.request,r.target,r.parent,r.outcome,r.retry_used,r.previous,r.failure,
        r.revision=(SELECT revision FROM consent WHERE scope=r.scope)
            AND r.sequence=(SELECT MAX(sequence) FROM attempts WHERE scope=r.scope AND attempted IS NOT NULL),
        EXISTS(SELECT 1 FROM attempts p WHERE p.scope=r.scope AND p.parent=r.request AND p.outcome='pending')
      FROM attempts r ";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let parent = r.get::<_, Option<String>>(2)?;
    let outcome = r.get::<_, String>(3)?;
    let retry_used = r.get::<_, bool>(4)?;
    let current = r.get::<_, Option<bool>>(7)?.unwrap_or(false);
    let pending = r.get::<_, bool>(8)?;
    let mut output = json!({"agent":"claude","requestId":r.get::<_,String>(0)?,
        "targetVersion":r.get::<_,String>(1)?,"outcome":outcome,"retryUsed":retry_used,
        "retryable":current && outcome=="failed" && parent.is_none() && !retry_used && !pending,
        "pendingRetry":pending});
    for (key, field) in [
        ("retryOfRequestId", parent),
        ("previousVersion", r.get(5)?),
        ("failure", r.get(6)?),
    ] {
        if let Some(value) = field {
            output[key] = json!(value);
        }
    }
    Ok(output)
}

fn read(db: &Connection, scope: &str, id: &str) -> rusqlite::Result<Option<Value>> {
    db.query_row(
        &format!("{RECEIPT} WHERE r.scope=? AND r.request=?"),
        params![scope, id],
        row,
    )
    .optional()
}

impl Ledger {
    pub(super) fn open(profile: &Path, scope: String, binding: String) -> Result<Self> {
        let root = ruca_sessions::owner_directory(&profile.join("agent-cli-updates"))?;
        let path = file(&root, "ledger.sqlite3")?;
        let first = identity(&path)?;
        let db = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        ensure!(first == identity(&path)?, "Update database changed");
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        db.execute_batch("PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS consent(
                scope TEXT PRIMARY KEY,mode TEXT NOT NULL,explicit INTEGER NOT NULL,revision TEXT NOT NULL,binding TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS attempts(
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,request TEXT NOT NULL UNIQUE,scope TEXT NOT NULL,
                target TEXT NOT NULL,parent TEXT,revision TEXT NOT NULL,outcome TEXT NOT NULL,
                attempted INTEGER,previous TEXT,failure TEXT,retry_used INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS attempt_history ON attempts(scope,sequence);
            CREATE INDEX IF NOT EXISTS attempt_retry ON attempts(parent,outcome);
            CREATE INDEX IF NOT EXISTS attempt_last ON attempts(scope,sequence) WHERE attempted IS NOT NULL;
            CREATE INDEX IF NOT EXISTS attempt_live ON attempts(scope,request,parent) WHERE outcome='pending';")?;
        db.execute(
            "INSERT OR IGNORE INTO consent VALUES(?,'remind',0,?,?)",
            params![scope, Uuid::new_v4().to_string(), binding],
        )?;
        Ok(Self {
            db: Mutex::new(db),
            path,
            identity: first,
            scope,
            binding,
        })
    }
    fn transaction<T>(&self, f: impl FnOnce(&Connection) -> ServiceFault<T>) -> ServiceFault<T> {
        let mut db = self.db.lock().map_err(|_| UNAVAILABLE)?;
        if identity(&self.path).map_err(|_| UNAVAILABLE)? != self.identity {
            return Err(UNAVAILABLE);
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| UNAVAILABLE)?;
        let result = f(&tx)?;
        tx.commit().map_err(|_| UNAVAILABLE)?;
        Ok(result)
    }

    // If the host-selected release or executable changed, the old revision
    // must not authorize an edit of the new selection. Do not rewrite stored
    // consent merely because a second host opened with different arguments.
    fn displayed_revision(&self, stored: &str, bound: bool) -> ServiceFault<Uuid> {
        let revision = Uuid::parse_str(stored).map_err(|_| UNAVAILABLE)?;
        if bound {
            return Ok(revision);
        }
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        digest.update(revision.as_bytes());
        digest.update(self.binding.as_bytes());
        let bytes = digest.finish();
        Ok(uuid::Builder::from_custom_bytes(
            bytes.as_ref()[..16].try_into().map_err(|_| UNAVAILABLE)?,
        )
        .into_uuid())
    }

    pub(super) fn consent(
        &self,
        can_auto: bool,
        change: Option<(Mode, Uuid)>,
    ) -> ServiceFault<Value> {
        self.transaction(|db| {
            let (stored, explicit, raw, bound): (String, bool, String, bool) = db
                .query_row(
                    "SELECT mode,explicit,revision,binding=? FROM consent WHERE scope=?",
                    params![self.binding, self.scope],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(|_| UNAVAILABLE)?;
            let revision = self.displayed_revision(&raw, bound)?;
            let (mode, explicit, revision, bound) = if let Some((mode, expected)) = change {
                if mode == Mode::Auto && !can_auto {
                    return Err(super::DENIED);
                }
                if expected != revision {
                    return Err(STALE);
                }
                let next = Uuid::new_v4();
                let count = db.execute(
                    "UPDATE consent SET mode=?,explicit=1,revision=?,binding=? WHERE scope=? AND revision=?",
                    params![mode.name(), next.to_string(), self.binding, self.scope, raw],
                ).map_err(|_| UNAVAILABLE)?;
                if count != 1 {
                    return Err(STALE);
                }
                (mode.name(), true, next, true)
            } else {
                (stored.as_str(), explicit, revision, bound)
            };
            let effective = if mode == "auto" && (!can_auto || !bound) { "off" } else { mode };
            Ok(json!({"stored":mode,"explicit":explicit,"policy":"member","canAuto":can_auto,
                "effective":effective,"revision":revision}))
        })
    }

    /// Only call with the process-wide operation file locked. No live
    /// updater for this profile can own these leftover attempts.
    pub(super) fn recover(&self) -> ServiceFault<()> {
        self.transaction(|db| {
            db.execute(
                "UPDATE attempts SET outcome='interrupted' WHERE scope=? AND outcome='pending'",
                [&self.scope],
            )
            .map_err(|_| UNAVAILABLE)?;
            Ok(())
        })
    }

    pub(super) fn result(&self, id: &str) -> ServiceFault<Value> {
        self.transaction(|db| {
            Ok(read(db, &self.scope, id)
                .map_err(|_| UNAVAILABLE)?
                .unwrap_or(Value::Null))
        })
    }

    pub(super) fn history(&self) -> ServiceFault<Value> {
        self.transaction(|db| {
            // While a command is in flight, a burst of deferred requests
            // must not hide that command or its parent from the client.
            let mut stmt = db
                .prepare(&format!(
                    "WITH live AS (
                         SELECT request,parent FROM attempts WHERE scope=?1 AND outcome='pending'
                     ), pinned AS (
                         SELECT request FROM live UNION SELECT parent FROM live WHERE parent IS NOT NULL
                     ), recent AS (
                         SELECT request FROM attempts WHERE scope=?1 ORDER BY sequence DESC LIMIT 128
                     ), page AS (
                         SELECT request FROM attempts
                          WHERE request IN (SELECT request FROM recent UNION SELECT request FROM pinned)
                          ORDER BY request IN (SELECT request FROM pinned) DESC, sequence DESC LIMIT 128
                     )
                     {RECEIPT} WHERE r.scope=?1 AND r.request IN (SELECT request FROM page)
                     ORDER BY r.sequence"
                ))
                .map_err(|_| UNAVAILABLE)?;
            let receipts = stmt
                .query_map([&self.scope], row)
                .map_err(|_| UNAVAILABLE)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|_| UNAVAILABLE)?;
            let token = hash(&serde_json::to_vec(&receipts).map_err(|_| UNAVAILABLE)?);
            Ok(json!({"receipts":receipts,"token":token}))
        })
    }

    fn replay_in(&self, db: &Connection, req: &AutoRequest) -> ServiceFault<Option<Value>> {
        let matches: Option<bool> = db
            .query_row(
                "SELECT scope=? AND target=? AND parent IS ? AND revision=?
                 FROM attempts WHERE request=?",
                params![
                    self.scope,
                    req.target_version,
                    req.retry_of_request_id,
                    req.expected_revision.to_string(),
                    req.request_id
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| UNAVAILABLE)?;
        match matches {
            Some(true) => read(db, &self.scope, &req.request_id).map_err(|_| UNAVAILABLE),
            Some(false) => Err(CONFLICT),
            None => Ok(None),
        }
    }

    pub(super) fn replay(&self, req: &AutoRequest) -> ServiceFault<Option<Value>> {
        self.transaction(|db| self.replay_in(db, req))
    }

    /// Another host may own the operation lock and still be verifying *this*
    /// request. Do not reserve its ID as deferred before its owner can admit it.
    pub(super) fn contended(&self, req: &AutoRequest) -> ServiceFault<Value> {
        self.transaction(|db| {
            if let Some(existing) = self.replay_in(db, req)? {
                return Ok(existing);
            }
            let pending: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM attempts WHERE scope=? AND outcome='pending')",
                    [&self.scope],
                    |r| r.get(0),
                )
                .map_err(|_| UNAVAILABLE)?;
            if !pending {
                return Err((
                    "agent_update_busy",
                    "Another operation is checking this installation",
                ));
            }
            match self.admit_in(db, req, None)? {
                Admission::Existing(record) => Ok(record),
                Admission::Launch => Err(UNAVAILABLE),
            }
        })
    }

    /// A successful write of pending, including spending the sole manual
    /// retry, must be durable before the provider receives its fixed command.
    pub(super) fn admit(
        &self,
        req: &AutoRequest,
        previous: Option<&str>,
    ) -> ServiceFault<Admission> {
        self.transaction(|db| {
            if let Some(old) = self.replay_in(db, req)? {
                return Ok(Admission::Existing(old));
            }
            self.admit_in(db, req, previous)
        })
    }

    fn admit_in(
        &self,
        db: &Connection,
        req: &AutoRequest,
        previous: Option<&str>,
    ) -> ServiceFault<Admission> {
        let revision = req.expected_revision.to_string();
        let consent: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM consent WHERE scope=? AND revision=?
                     AND binding=? AND mode='auto')",
                params![self.scope, revision, self.binding],
                |r| r.get(0),
            )
            .map_err(|_| UNAVAILABLE)?;
        if !consent {
            return Err(STALE);
        }
        let last = db
            .query_row(
                "SELECT request,target,outcome,attempted,
                        parent IS NULL AND NOT retry_used AND revision=? AND previous=?
                 FROM attempts WHERE scope=? AND attempted IS NOT NULL ORDER BY sequence DESC LIMIT 1",
                params![revision, previous, self.scope],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, u64>(3)?,
                        r.get::<_, Option<bool>>(4)?.unwrap_or(false),
                    ))
                },
            )
            .optional()
            .map_err(|_| UNAVAILABLE)?;
        let at = now();
        let state = if previous.is_none() {
            "deferred"
        } else if let Some(parent) = &req.retry_of_request_id {
            if last
                .as_ref()
                .is_some_and(|(id, version, outcome, _, retryable)| {
                    parent == id
                        && req.target_version == *version
                        && outcome == "failed"
                        && *retryable
                })
            {
                db.execute(
                    "UPDATE attempts SET retry_used=1 WHERE request=? AND scope=?",
                    params![parent, self.scope],
                )
                .map_err(|_| UNAVAILABLE)?;
                "pending"
            } else {
                "manual"
            }
        } else if let Some((_, target, outcome, time, _)) = last {
            let prior = super::version(&target).ok_or(UNAVAILABLE)?;
            let next = super::version(&req.target_version).ok_or(UNAVAILABLE)?;
            if next <= prior
                || outcome == "pending"
                || (outcome != "succeeded" && at.saturating_sub(time) < DAY_MS)
            {
                "deferred"
            } else {
                "pending"
            }
        } else {
            "pending"
        };
        let launched = state == "pending";
        db.execute(
            "INSERT INTO attempts(request,scope,target,parent,revision,outcome,attempted,previous)
             VALUES(?,?,?,?,?,?,?,?)",
            params![
                req.request_id,
                self.scope,
                req.target_version,
                req.retry_of_request_id,
                revision,
                state,
                launched.then_some(at),
                previous
            ],
        )
        .map_err(|_| UNAVAILABLE)?;
        if launched {
            Ok(Admission::Launch)
        } else {
            let record = read(db, &self.scope, &req.request_id)
                .map_err(|_| UNAVAILABLE)?
                .ok_or(UNAVAILABLE)?;
            Ok(Admission::Existing(record))
        }
    }

    pub(super) fn settle(
        &self,
        req: &AutoRequest,
        failure: Option<&'static str>,
    ) -> ServiceFault<Value> {
        self.transaction(|db| {
            let outcome = if failure.is_none() {
                "succeeded"
            } else {
                "failed"
            };
            let count = db
                .execute(
                    "UPDATE attempts SET outcome=?,failure=?
                 WHERE scope=? AND request=? AND outcome='pending'",
                    params![outcome, failure, self.scope, req.request_id],
                )
                .map_err(|_| UNAVAILABLE)?;
            if count != 1 {
                return Err(UNAVAILABLE);
            }
            read(db, &self.scope, &req.request_id)
                .map_err(|_| UNAVAILABLE)?
                .ok_or(UNAVAILABLE)
        })
    }
}

pub(super) enum Admission {
    Launch,
    Existing(Value),
}
