use super::{Connection, State, Store, Uuid, connect, db_err, invalid};
use rusqlite::TransactionBehavior;
use serde::Serialize;
use std::io;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capacity {
    pub max_terminals: Option<u16>,
    pub starting: usize,
    pub running: usize,
    pub available: Option<usize>,
    pub lost: Vec<Uuid>,
}
/// Why a session cannot start for now.
#[derive(Debug)]
pub(super) struct Full;

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Configured terminal capacity has been reached")
    }
}

impl std::error::Error for Full {}

pub(super) fn full(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Full>())
}

impl Store {
    pub(super) fn capacity_db(&self) -> io::Result<Connection> {
        let db = connect(&self.root.join("capacity.sqlite3"), true)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS terminal_policy (id INTEGER PRIMARY KEY CHECK(id=1), max_terminals INTEGER CHECK(max_terminals BETWEEN 1 AND 4096))").map_err(db_err)?;
        Ok(db)
    }
    /// Exclude a concurrent starting worker while an owner-approved checkout is being detached.
    pub fn with_starts_paused<T>(
        &self,
        operation: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let mut db = self.capacity_db()?;
        let _gate = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        operation()
    }
    pub fn capacity(&self, new_limit: Option<Option<u16>>) -> io::Result<Capacity> {
        self.capacity_versioned(new_limit, None).map(|(cap, _)| cap)
    }

    /// Check and update the policy under the same reservation lock used by PTY starts.
    /// SQLite rotates the revision even for writes from older local CLI builds.
    pub fn capacity_versioned(
        &self,
        new_limit: Option<Option<u16>>,
        expected: Option<&str>,
    ) -> io::Result<(Capacity, String)> {
        let mut db = self.capacity_db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS terminal_policy_version (
                id INTEGER PRIMARY KEY CHECK(id=1), revision TEXT NOT NULL
            );
            INSERT OR IGNORE INTO terminal_policy_version VALUES(1, lower(hex(randomblob(16))));
            CREATE TRIGGER IF NOT EXISTS terminal_policy_insert AFTER INSERT ON terminal_policy
            BEGIN UPDATE terminal_policy_version SET revision=lower(hex(randomblob(16))); END;
            CREATE TRIGGER IF NOT EXISTS terminal_policy_update AFTER UPDATE ON terminal_policy
            BEGIN UPDATE terminal_policy_version SET revision=lower(hex(randomblob(16))); END;
            CREATE TRIGGER IF NOT EXISTS terminal_policy_delete AFTER DELETE ON terminal_policy
            BEGIN UPDATE terminal_policy_version SET revision=lower(hex(randomblob(16))); END;
        ",
        )
        .map_err(db_err)?;
        let revision = || {
            tx.query_row(
                "SELECT revision FROM terminal_policy_version WHERE id=1",
                [],
                |r| r.get::<_, String>(0),
            )
            .map_err(db_err)
        };
        if let Some(expected) = expected
            && revision()? != expected
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Terminal policy changed",
            ));
        }
        if let Some(limit) = new_limit {
            if limit.is_some_and(|n| !(1..=4096).contains(&n)) {
                return Err(invalid("Terminal limit must be 1 to 4096"));
            }
            tx.execute("INSERT INTO terminal_policy(id,max_terminals) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET max_terminals=excluded.max_terminals",[limit]).map_err(db_err)?;
        }
        let cap = self.capacity_counts(Self::read_limit(&tx)?)?;
        let version = revision()?;
        tx.commit().map_err(db_err)?;
        Ok((cap, version))
    }
    pub(super) fn read_limit(db: &Connection) -> io::Result<Option<u16>> {
        db.query_row("SELECT max(max_terminals) FROM terminal_policy", [], |r| {
            r.get(0)
        })
        .map_err(db_err)
    }
    pub(super) fn capacity_counts(&self, max_terminals: Option<u16>) -> io::Result<Capacity> {
        let (mut starting, mut running, mut lost) = (0, 0, Vec::new());
        for row in self.list()? {
            match row.state {
                State::Starting => starting += 1,
                State::Running => running += 1,
                State::Lost => lost.push(row.id),
                _ => {}
            }
        }
        let available = max_terminals.map(|l| usize::from(l).saturating_sub(starting + running));
        Ok(Capacity {
            max_terminals,
            starting,
            running,
            available,
            lost,
        })
    }
}
