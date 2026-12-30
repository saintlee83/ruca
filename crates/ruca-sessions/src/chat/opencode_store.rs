//! OpenCode's own SQLite database, read without writing anything beside it.
use super::invalid;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const BUSY: Duration = Duration::from_millis(250);

/// The size and time of the database, and the size of its write-ahead log.
type State = (u64, SystemTime, u64);

pub struct Database {
    pub path: PathBuf,
    pub sqlite: Connection,
    /// What it was when opened as a file nobody changes.
    still: Option<State>,
}

pub fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

fn state(path: &Path) -> io::Result<State> {
    let meta = path.metadata()?;
    let log = match fs::metadata(beside(path, "-wal")) {
        Ok(log) => log.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    Ok((meta.len(), meta.modified()?, log))
}

impl Database {
    /// SQLite's read-only mode alone still creates the -wal and -shm files and writes to the
    /// latter. With `readonly_shm` it only reads those of a running OpenCode. Without a log
    /// everything is in the main file: `immutable` reads that without any lock or other file,
    /// and `check` finds out when OpenCode wrote meanwhile.
    // shortcut: when OpenCode quits between the look at the log and SQLite's own, SQLite can
    // leave an empty -wal behind, which OpenCode takes over; only an own VFS could prevent it.
    pub fn open(path: &Path) -> io::Result<Self> {
        let real = path.canonicalize()?;
        let state = state(&real)?;
        // On Windows SQLite creates a missing -shm even with `readonly_shm`.
        if state.2 > 0 && !beside(&real, "-shm").try_exists()? {
            return Err(io::ErrorKind::NotFound.into());
        }
        let mut uri = url::Url::from_file_path(&real)
            .map_err(|()| invalid("Invalid path of OpenCode's database"))?;
        uri.set_query(Some(if state.2 > 0 {
            "mode=ro&readonly_shm=1"
        } else {
            "mode=ro&immutable=1"
        }));
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let sqlite = Connection::open_with_flags(uri.as_str(), flags).map_err(io::Error::other)?;
        sqlite.busy_timeout(BUSY).map_err(io::Error::other)?;
        sqlite
            .execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON")
            .map_err(io::Error::other)?;
        Ok(Self {
            path: path.to_owned(),
            sqlite,
            still: (state.2 == 0).then_some(state),
        })
    }

    /// Fails when what was read may be a mix of two states.
    pub fn check(&self) -> io::Result<()> {
        match self.still {
            Some(still) if state(&self.path)? != still => Err(io::ErrorKind::WouldBlock.into()),
            _ => Ok(()),
        }
    }

    /// OpenCode 2 keeps the old tables after migrating. Prefer its copy of a
    /// particular session even when that copy no longer contains any messages.
    pub fn second(&self, session: &str) -> rusqlite::Result<bool> {
        if !self.has("session_v2", "id")? {
            return Ok(false);
        }
        self.sqlite.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id=?1)",
            [session],
            |row| row.get(0),
        )
    }

    pub fn has(&self, table: &str, column: &str) -> rusqlite::Result<bool> {
        self.sqlite
            .query_row(
                "SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2",
                [table, column],
                |_| Ok(()),
            )
            .optional()
            .map(|found| found.is_some())
    }
}
