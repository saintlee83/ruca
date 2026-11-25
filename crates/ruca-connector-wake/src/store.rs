use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::{
    fs::{self, File},
    path::Path,
};

#[derive(Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub delivered: usize,
    pub no_socket: usize,
    pub error: usize,
}
pub enum Receipt {
    New,
    Pending,
    Completed(Counts),
}
pub struct Store {
    db: Connection,
    _lock: File,
}
impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("wake.lock"))?;
        lock.try_lock()?;
        let db = Connection::open(dir.join("wake.sqlite3"))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS wakes(
                id TEXT PRIMARY KEY, expires INTEGER NOT NULL, done INTEGER NOT NULL,
                delivered INTEGER NOT NULL, offline INTEGER NOT NULL, errors INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS wake_expiry ON wakes(expires);
             UPDATE wakes SET done=1 WHERE done=0;",
        )?;
        Ok(Self { db, _lock: lock })
    }
    pub fn ready(&self) -> bool {
        self.db
            .query_row("SELECT 1 FROM wakes LIMIT 1", [], |r| r.get::<_, i64>(0))
            .optional()
            .is_ok()
    }
    pub fn prune(&self, now: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM wakes WHERE expires<=?", [now])?;
        Ok(())
    }
    pub fn begin(&self, id: &str, expires: i64, count: usize) -> Result<Receipt> {
        // Until socket writes are acknowledged, a restart records outstanding deliveries as errors.
        if self.db.execute(
            "INSERT OR IGNORE INTO wakes VALUES(?,?,0,0,0,?)",
            params![id, expires, count],
        )? == 1
        {
            return Ok(Receipt::New);
        }
        Ok(self.db.query_row(
            "SELECT done,delivered,offline,errors FROM wakes WHERE id=?",
            [id],
            |r| {
                Ok(if r.get::<_, bool>(0)? {
                    Receipt::Completed(Counts {
                        delivered: r.get(1)?,
                        no_socket: r.get(2)?,
                        error: r.get(3)?,
                    })
                } else {
                    Receipt::Pending
                })
            },
        )?)
    }
    pub fn finish(&self, id: &str, c: Counts) -> Result<()> {
        self.db.execute(
            "UPDATE wakes SET done=1,delivered=?,offline=?,errors=? WHERE id=?",
            params![c.delivered, c.no_socket, c.error, id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_batch_returns_errors_after_restart_and_expires() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        assert!(matches!(store.begin("request", 1000, 2)?, Receipt::New));
        assert!(matches!(store.begin("request", 1000, 2)?, Receipt::Pending));
        assert!(Store::open(dir.path()).is_err());
        drop(store);
        let store = Store::open(dir.path())?;
        assert!(matches!(
            store.begin("request", 1000, 2)?,
            Receipt::Completed(Counts {
                error: 2,
                delivered: 0,
                no_socket: 0
            })
        ));
        store.prune(1000)?;
        assert!(matches!(store.begin("request", 1001, 2)?, Receipt::New));
        Ok(())
    }
}
