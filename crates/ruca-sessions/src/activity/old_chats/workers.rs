//! Check the worker journal as well as the turn. A detached owner can
//! outlive the window or the turn that created it.
use super::*;
use crate::terminal_recovery::Journal;
use rusqlite::OptionalExtension;

pub(super) struct Ended {
    pub path: PathBuf,
    pub identity: Vec<u8>,
    pub created: u64,
    pub updated: u64,
}

#[derive(Default)]
pub(super) struct Workers {
    pub complete: bool,
    pub busy: BTreeSet<PathBuf>,
    pub active: BTreeSet<Vec<u8>>,
    pub ended: BTreeMap<Uuid, Ended>,
}

#[cfg(unix)]
const ID_BYTES: usize = 16;
#[cfg(windows)]
const ID_BYTES: usize = 24;

impl Workers {
    pub fn read(
        &mut self,
        root: &Path,
        wanted: &BTreeSet<Uuid>,
        deadline: Instant,
    ) -> io::Result<()> {
        self.complete = true;
        for (index, entry) in root.read_dir()?.enumerate() {
            remaining(deadline)?;
            if index >= 8192 {
                return Err(unavailable());
            }
            let entry = entry?;
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<Uuid>().ok())
            else {
                continue;
            };
            if entry.file_name() != std::ffi::OsStr::new(&id.to_string())
                || self.check(&entry.path(), id, wanted.contains(&id)).is_err()
            {
                // A live worker that cannot be placed could hold any candidate.
                self.complete = false;
            }
        }
        Ok(())
    }

    fn check(&mut self, dir: &Path, id: Uuid, wanted: bool) -> io::Result<()> {
        let journal = Journal::read(dir)?;
        let db = read_only(&dir.join("session.sqlite3"))?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")
            .map_err(db_err)?;
        let (cwd, state, created): (Vec<u8>, String, u64) = db
            .query_row(
                "SELECT cwd,state,created FROM session WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_err)?;
        let path = directory(&cwd)?;
        let mut live = match state.as_str() {
            "starting" | "running" | "lost" => true,
            "exited" | "stopped" | "failed" => false,
            _ => return Err(unavailable()),
        };
        if !live && !wanted {
            return Ok(());
        }
        // Never compete with a starting worker for its exclusive lock.
        // Even a published exit needs an owner that has really let go.
        if !live {
            let owner = journal.pin_owner(dir)?.ok_or_else(unavailable)?;
            live = match owner.try_lock_shared() {
                Ok(()) => false,
                Err(std::fs::TryLockError::WouldBlock) => true,
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            };
        }
        if live {
            self.busy.extend(path.ancestors().map(Path::to_owned));
        }
        let record: Option<(Vec<u8>, i64, Option<u64>)> = db
            .query_row(
                "SELECT root, interactive, last_output_at FROM workspace_activity
             WHERE (SELECT count(*) FROM workspace_activity)=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((identity, interactive, output)) = record else {
            return Err(unavailable());
        };
        if identity.len() != ID_BYTES
            || identity[8..].iter().all(|n| *n == 0)
            || !path.is_absolute()
            || created == 0
            || Journal::read(dir)? != journal
        {
            return Err(unavailable());
        }
        if live {
            self.active.insert(identity);
        } else if interactive == 0 {
            self.ended.insert(
                id,
                Ended {
                    path,
                    identity,
                    created,
                    updated: created.max(output.unwrap_or(0)),
                },
            );
        }
        Ok(())
    }
}
