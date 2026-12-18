//! Per-profile text drafts only. No connection, tables or migrations are
//! shared with chat history. Versions include deletions so a stale editor
//! cannot revive a draft that another window cleared.

use super::{Key, MAX_BYTES, Uuid, eligible};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) const DIRECTORY: &str = "chat-drafts";
pub(super) const FILE: &str = "text.sqlite3";
const KEEP: i64 = 30 * 24 * 60 * 60;
const MAX_ROWS: i64 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Unavailable,
    Changed,
    Disabled,
}
type Result<T> = std::result::Result<T, Error>;
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Unavailable
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn verify(dir: &Dir, file: &str) -> std::io::Result<()> {
    // Closing an unrelated descriptor can release SQLite's POSIX locks.
    #[cfg(unix)]
    let meta = dir.symlink_metadata(file)?;
    // On Windows link counts are only available via handle metadata.
    #[cfg(windows)]
    let meta = dir
        .open_with(
            file,
            OpenOptions::new().read(true).follow(FollowSymlinks::No),
        )?
        .metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        // SAFETY: geteuid has no arguments or preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

fn open(profile: &Path) -> Result<Connection> {
    let path = ruca_sessions::owner_directory(&profile.join(DIRECTORY))?;
    let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority())?;
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Err(e) = dir.open_with(FILE, &options)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(Error::Unavailable);
    }
    verify(&dir, FILE)?;
    for suffix in ["-journal", "-wal", "-shm"] {
        if let Err(e) = verify(&dir, &format!("{FILE}{suffix}"))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Error::Unavailable);
        }
    }
    let db = Connection::open_with_flags(
        path.join(FILE),
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(250))?;
    db.execute_batch("PRAGMA trusted_schema=OFF;
        PRAGMA temp_store=MEMORY;
        PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS consent(id INTEGER PRIMARY KEY CHECK(id=1), epoch TEXT);
        CREATE TABLE IF NOT EXISTS drafts(
          scope BLOB PRIMARY KEY NOT NULL, version TEXT NOT NULL, modified INTEGER NOT NULL, body TEXT
        );")?;
    Ok(db)
}

pub(super) struct Database {
    db: Connection,
    epoch: String,
}

pub(super) struct Snapshot {
    pub version: Option<String>,
    pub body: Option<String>,
}

impl Database {
    pub fn start(profile: &Path, explicit: bool) -> Result<Self> {
        let mut db = open(profile)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let token = Uuid::new_v4().to_string();
        tx.execute("INSERT OR IGNORE INTO consent VALUES(1,?)", [&token])?;
        if explicit {
            tx.execute(
                "UPDATE consent SET epoch=? WHERE id=1 AND epoch IS NULL",
                [&token],
            )?;
        }
        let epoch = Self::epoch(&tx)?;
        Self::prune(&tx, now())?;
        tx.commit()?;
        Ok(Self { db, epoch })
    }

    fn epoch(db: &Connection) -> Result<String> {
        db.query_row("SELECT epoch FROM consent WHERE id=1", [], |r| {
            r.get::<_, Option<String>>(0)
        })?
        .ok_or(Error::Disabled)
    }

    fn prune(db: &Connection, at: i64) -> Result<()> {
        db.execute(
            "DELETE FROM drafts WHERE modified<?1 OR modified>?2 OR length(CAST(body AS BLOB))>?3",
            params![at - KEEP, at + 3600, MAX_BYTES as i64],
        )?;
        db.execute(
            "DELETE FROM drafts WHERE rowid IN(
            SELECT rowid FROM drafts ORDER BY modified DESC,rowid DESC LIMIT -1 OFFSET ?)",
            [MAX_ROWS],
        )?;
        Ok(())
    }

    pub fn read(&mut self, key: Key) -> Result<Snapshot> {
        let tx = self.db.transaction()?;
        if Self::epoch(&tx)? != self.epoch {
            return Err(Error::Disabled);
        }
        let row = tx
            .query_row(
                "SELECT version, CASE WHEN modified>=?2 AND length(CAST(body AS BLOB))<=?3
               THEN body END FROM drafts WHERE scope=?1",
                params![key.0.as_slice(), now() - KEEP, MAX_BYTES as i64],
                |r| {
                    Ok(Snapshot {
                        version: Some(r.get(0)?),
                        body: r.get(1)?,
                    })
                },
            )
            .optional()?;
        tx.commit()?;
        let mut row = row.unwrap_or(Snapshot {
            version: None,
            body: None,
        });
        row.body = row.body.filter(|text| eligible(text));
        Ok(row)
    }

    pub fn change(
        &mut self,
        key: Key,
        expected: Option<&str>,
        body: Option<&str>,
    ) -> Result<String> {
        if body.is_some_and(|s| !eligible(s)) {
            return Err(Error::Unavailable);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if Self::epoch(&tx)? != self.epoch {
            return Err(Error::Disabled);
        }
        let seen: Option<String> = tx
            .query_row(
                "SELECT version FROM drafts WHERE scope=?",
                [key.0.as_slice()],
                |r| r.get(0),
            )
            .optional()?;
        if seen.as_deref() != expected {
            return Err(Error::Changed);
        }
        let version = Uuid::new_v4().to_string();
        let at = now();
        tx.execute(
            "INSERT OR REPLACE INTO drafts(scope,version,modified,body) VALUES(?,?,?,?)",
            params![key.0.as_slice(), &version, at, body],
        )?;
        Self::prune(&tx, at)?;
        tx.commit()?;
        Ok(version)
    }

    /// Turning this setting off also revokes every older writer's epoch.
    pub fn erase(profile: &Path) -> Result<()> {
        let mut db = open(profile)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM drafts", [])?;
        tx.execute("INSERT OR REPLACE INTO consent VALUES(1,NULL)", [])?;
        tx.commit()?;
        Ok(())
    }
}
