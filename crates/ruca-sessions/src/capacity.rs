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
        let mut db = self.capacity_db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(limit) = new_limit {
            if limit.is_some_and(|n| !(1..=4096).contains(&n)) {
                return Err(invalid("Terminal limit must be 1 to 4096"));
            }
            tx.execute("INSERT INTO terminal_policy(id,max_terminals) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET max_terminals=excluded.max_terminals",[limit]).map_err(db_err)?;
        }
        let cap = self.capacity_counts(Self::read_limit(&tx)?)?;
        tx.commit().map_err(db_err)?;
        Ok(cap)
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
