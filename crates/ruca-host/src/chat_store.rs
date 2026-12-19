//! Bind grants to the selected chat database, even across profile replacement.
use crate::shares::{DENIED, Fault};
use anyhow::{Context, Result, ensure};
use ruca_sessions::chat::Chats;
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

// Opening and closing a second descriptor for a live SQLite inode releases the process's POSIX
// record locks. The long-lived SQLite connection pins the inode; use stat alone for comparison.
#[cfg(unix)]
type DatabaseId = (u64, u64);
#[cfg(not(unix))]
type DatabaseId = same_file::Handle;

fn database_id(path: &Path) -> std::io::Result<DatabaseId> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::other(
            "Choose an existing regular chat database",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    same_file::Handle::from_path(path)
}

pub(super) struct Pinned {
    path: PathBuf,
    identity: DatabaseId,
    chats: Mutex<Chats>,
}

impl Pinned {
    pub(super) fn open(profile: &Path) -> Result<Self> {
        let path = profile.join("sessions/chats.sqlite3");
        let identity = database_id(&path).context("Choose an existing local chat database")?;
        let chats = ruca_sessions::Store::at(profile)?.chats()?;
        ensure!(identity == database_id(&path)?, "The chat database changed");
        Ok(Self {
            path,
            identity,
            chats: Mutex::new(chats),
        })
    }

    pub(super) fn initial(&mut self) -> &Chats {
        self.chats.get_mut().expect("unpublished chat store")
    }

    pub(super) fn lock(&self, unavailable: Fault) -> Result<MutexGuard<'_, Chats>, Fault> {
        let chats = self.chats.lock().map_err(|_| unavailable)?;
        if self.identity != database_id(&self.path).map_err(|_| DENIED)? {
            return Err(DENIED);
        }
        Ok(chats)
    }
}
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rusqlite::{Connection, ErrorCode};
    use std::{env, process::Command, time::Duration};

    #[test]
    fn inspecting_the_file_keeps_another_connection_in_this_process_locked() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("lock.sqlite");
        let db = Connection::open(&file)?;
        db.execute_batch(
            "CREATE TABLE value(n INTEGER); BEGIN IMMEDIATE; INSERT INTO value VALUES(1)",
        )?;
        let first = database_id(&file)?;
        assert_eq!(first, database_id(&file)?);
        let child = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "chat_store::tests::external_writer",
                "--ignored",
                "--nocapture",
            ])
            .env("RUCA_TEST_WEBHOOK_DB_LOCK", &file)
            .output()?;
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        db.execute_batch("COMMIT")?;
        Ok(())
    }

    #[test]
    #[ignore = "subprocess for the disposable SQLite lock fixture"]
    fn external_writer() -> Result<()> {
        let file = env::var_os("RUCA_TEST_WEBHOOK_DB_LOCK").context("fixture path required")?;
        let db = Connection::open(file)?;
        db.busy_timeout(Duration::ZERO)?;
        assert_eq!(
            db.execute_batch("BEGIN IMMEDIATE")
                .unwrap_err()
                .sqlite_error_code(),
            Some(ErrorCode::DatabaseBusy)
        );
        Ok(())
    }
}
