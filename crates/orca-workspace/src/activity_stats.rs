//! Per-profile counters for observed provider process lifetimes and newly created reviews.
use crate::Store;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub total_agents_spawned: u64,
    #[serde(rename = "totalPRsCreated")]
    pub total_prs_created: u64,
    pub total_agent_time_ms: u64,
    pub first_event_at: Option<u64>,
}

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn database(profile: &Path, write: bool) -> io::Result<Option<Connection>> {
    let path = profile.join("activity-stats.sqlite3");
    if write {
        fs::create_dir_all(profile)?;
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    match fs::symlink_metadata(&path) {
        Err(e) if !write && e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) => {
            if !meta.is_file() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
        }
    }
    // SQLite NOFOLLOW rejects symlinked ancestors too, including the macOS /var alias.
    let path = crate::canonical_path(profile)?.join("activity-stats.sqlite3");
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let connection = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(io::Error::other)?;
    connection
        .busy_timeout(Duration::from_secs(3))
        .map_err(io::Error::other)?;
    Ok(Some(connection))
}

fn update(
    profile: &Path,
    write: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>,
) -> io::Result<()> {
    let mut db = database(profile, true)?.expect("writable database");
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS totals(id INTEGER PRIMARY KEY CHECK(id=1), agents INTEGER NOT NULL, reviews INTEGER NOT NULL, elapsed INTEGER NOT NULL, first INTEGER);
       INSERT OR IGNORE INTO totals VALUES(1,0,0,0,NULL);
       CREATE TABLE IF NOT EXISTS recent_reviews(id INTEGER PRIMARY KEY, digest BLOB NOT NULL UNIQUE);").map_err(io::Error::other)?;
    write(&tx).map_err(io::Error::other)?;
    tx.commit().map_err(io::Error::other)
}

pub fn summary(profile: &Path) -> io::Result<Summary> {
    let Some(db) = database(profile, false)? else {
        return Ok(Summary::default());
    };
    let exists = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='totals'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(io::Error::other)?;
    if exists.is_none() {
        return Ok(Summary::default());
    }
    db.query_row(
        "SELECT agents,reviews,elapsed,first FROM totals WHERE id=1",
        [],
        |row| {
            Ok(Summary {
                total_agents_spawned: row.get(0)?,
                total_prs_created: row.get(1)?,
                total_agent_time_ms: row.get(2)?,
                first_event_at: row.get(3)?,
            })
        },
    )
    .map_err(io::Error::other)
}

pub struct AgentTime {
    profile: PathBuf,
    start: Instant,
}
pub fn agent_started(profile: &Path) -> io::Result<AgentTime> {
    let start = Instant::now();
    update(profile, |tx| {
        tx.execute(
            "UPDATE totals SET agents=agents+1,first=coalesce(first,?1) WHERE id=1",
            [millis()],
        )?;
        Ok(())
    })?;
    Ok(AgentTime {
        profile: profile.to_owned(),
        start,
    })
}
impl Drop for AgentTime {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed().as_millis() as u64;
        if let Err(e) = update(&self.profile, |tx| {
            tx.execute("UPDATE totals SET elapsed=elapsed+? WHERE id=1", [elapsed])?;
            Ok(())
        }) {
            eprintln!("Could not record agent runtime: {e}");
        }
    }
}

impl Store {
    /// A stats write never turns a confirmed provider mutation into a retryable error.
    pub fn count_created_review(&self, url: &str) {
        if let Err(e) = self.record_created_review(url) {
            eprintln!("Could not update review count: {e}");
        }
    }
    pub fn record_created_review(&self, url: &str) -> io::Result<()> {
        let mut url = reqwest::Url::parse(url).map_err(io::Error::other)?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() == "/"
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a created review HTTPS URL",
            ));
        }
        url.set_fragment(None);
        url.set_query(None);
        let digest = Sha256::digest(url.as_str().trim_end_matches('/').as_bytes());
        update(self.profile_dir(), |tx| {
            if tx.execute(
                "INSERT OR IGNORE INTO recent_reviews(digest) VALUES (?)",
                [digest.as_slice()],
            )? != 0
            {
                tx.execute(
                    "UPDATE totals SET reviews=reviews+1,first=coalesce(first,?1) WHERE id=1",
                    [millis()],
                )?;
                tx.execute("DELETE FROM recent_reviews WHERE id <= (SELECT max(id) FROM recent_reviews)-2000",[])?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counters_survive_reopen_and_simultaneous_duplicate_review_receipts() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().join("profile");
        assert_eq!(summary(&p)?.first_event_at, None);
        assert!(!p.exists());
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..6)
                .map(|_| {
                    s.spawn(|| {
                        Store::new(p.clone())
                            .record_created_review("https://git.example/team/repo/pull/42#diff")
                    })
                })
                .collect();
            for worker in workers {
                worker.join().unwrap()?;
            }
            Ok::<_, io::Error>(())
        })?;
        let first = summary(&p)?.first_event_at;
        let span = agent_started(&p)?;
        let started = summary(&p)?;
        assert_eq!(
            (
                started.total_agents_spawned,
                started.total_agent_time_ms,
                started.total_prs_created
            ),
            (1, 0, 1)
        );
        std::thread::sleep(Duration::from_millis(12));
        drop(span);
        let store = Store::new(p.clone());
        store.record_created_review("https://git.example/team/repo/pull/42?file=x")?;
        store.record_created_review("https://git.example/team/repo/pull/43")?;
        assert!(
            store
                .record_created_review("https://user:secret@git.example/private")
                .is_err()
        );
        let final_stats = summary(&p)?;
        assert_eq!(final_stats.total_prs_created, 2);
        assert!(final_stats.total_agent_time_ms >= 10);
        assert_eq!(final_stats.first_event_at, first);
        let db = database(&p, false)?.unwrap();
        let (n, size): (u64, u64) = db
            .query_row(
                "SELECT count(*),min(length(digest)) FROM recent_reviews",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((n, size), (2, 32));
        Ok(())
    }
}
