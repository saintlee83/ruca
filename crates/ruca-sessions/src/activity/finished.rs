//! Resource sampling alone has no use for a final session. A read-only SQLite
//! connection can still rebuild the WAL index and dirty its shared-memory
//! pages. Remember only verified, checkpointed rows between adjacent scans.
use super::{PathBuf, Session, Uuid, io, read_session};

#[derive(Default)]
pub(crate) struct Finished {
    #[cfg(unix)]
    entries: std::collections::HashMap<PathBuf, Revision>,
}

// A last-write time without identity and a kernel change stamp cannot prove
// that the database is still the one read on the previous pass.
#[cfg(not(unix))]
impl Finished {
    pub(super) fn visit(
        &mut self,
        _previous: &Self,
        id: Uuid,
        directory: PathBuf,
        record: impl FnOnce(Session) -> io::Result<()>,
    ) -> io::Result<()> {
        record(read_session(id, directory)?)
    }
}

#[cfg(unix)]
use std::{os::unix::fs::MetadataExt, path::Path};

#[cfg(unix)]
const MAX_FINISHED: usize = 4096;

#[cfg(unix)]
#[derive(PartialEq)]
struct File {
    identity: (u64, u64),
    mode: u32,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[cfg(unix)]
impl File {
    // Do not open and close raw database descriptors alongside SQLite's
    // process locks. Stat the entry itself, never a link target.
    fn read(path: &Path) -> io::Result<Option<Self>> {
        let m = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !m.is_file()
            || m.nlink() != 1
            || m.uid() != unsafe { libc::geteuid() }
            || m.mode() & 0o400 == 0
            || m.mode() & 0o022 != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Some(Self {
            identity: (m.dev(), m.ino()),
            mode: m.mode(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }))
    }
}

#[cfg(unix)]
#[derive(PartialEq)]
struct Revision {
    directory: (u64, u64, u32),
    main: File,
    wal: Option<File>,
    shm: Option<File>,
}

#[cfg(unix)]
impl Revision {
    fn read(path: &Path) -> Option<Self> {
        let directory = path.symlink_metadata().ok()?;
        if !directory.is_dir()
            || directory.uid() != unsafe { libc::geteuid() }
            || directory.mode() & 0o100 == 0
            || directory.mode() & 0o077 != 0
        {
            return None;
        }
        let main = File::read(&path.join("session.sqlite3")).ok()??;
        let wal = File::read(&path.join("session.sqlite3-wal")).ok()?;
        if wal.as_ref().is_some_and(|w| w.size != 0)
            || File::read(&path.join("session.sqlite3-journal"))
                .ok()?
                .is_some()
        {
            return None;
        }
        Some(Self {
            directory: (directory.dev(), directory.ino(), directory.mode()),
            main,
            wal,
            shm: File::read(&path.join("session.sqlite3-shm")).ok()?,
        })
    }

    fn reliable(&self) -> bool {
        // Whole-second ctimes cannot disambiguate two rapid database writes.
        self.main.changed.1 != 0 && self.main.identity.1 != 0
    }

    fn stable_after_read(&self, after: &Self) -> bool {
        // Opening a clean WAL database may create an empty WAL and create or
        // rewrite the SHM index. Neither is evidence that the main file changed.
        self.directory == after.directory
            && self.main == after.main
            && (self.wal.is_none() || self.wal == after.wal)
            && self.shm.as_ref().is_none_or(|old| {
                after
                    .shm
                    .as_ref()
                    .is_some_and(|new| old.identity == new.identity && old.mode == new.mode)
            })
    }
}

#[cfg(unix)]
impl Finished {
    pub(super) fn visit(
        &mut self,
        previous: &Self,
        id: Uuid,
        directory: PathBuf,
        record: impl FnOnce(Session) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.entries.len() >= MAX_FINISHED {
            return record(read_session(id, directory)?);
        }
        let Some(before) = Revision::read(&directory).filter(Revision::reliable) else {
            return record(read_session(id, directory)?);
        };
        if previous.entries.get(&directory) == Some(&before) {
            self.entries.insert(directory, before);
            return Ok(());
        }

        let session = read_session(id, directory.clone())?;
        // Inspect the persisted state directly. Lost is inferred from a lock
        // probe, not a final state, and starting workers may not hold a lock yet.
        let final_state = session
            .db
            .query_row(
                "SELECT count(*) = 1 AND min(state) COLLATE BINARY IN ('exited','stopped','failed')
             AND EXISTS (SELECT 1 FROM sqlite_schema WHERE type='table' AND name='session')
             FROM (SELECT state FROM session LIMIT 2)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false);
        record(session)?;
        if final_state
            && let Some(after) = Revision::read(&directory)
            && before.stable_after_read(&after)
        {
            self.entries.insert(directory, after);
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{connect, db_err, private};
    use std::{fs, os::unix::fs::symlink};

    fn database(root: &Path) -> io::Result<(Uuid, PathBuf)> {
        let id = Uuid::new_v4();
        let dir = root.canonicalize()?.join(id.to_string());
        private::directory(&dir)?;
        connect(&dir.join("session.sqlite3"), true)?
            .execute_batch(
                "CREATE TABLE session(state TEXT); INSERT INTO session VALUES('exited');",
            )
            .map_err(db_err)?;
        Ok((id, dir))
    }

    #[test]
    fn unknown_inodes_and_whole_second_change_times_cannot_establish_reuse() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (_, dir) = database(temp.path())?;
        let mut observed = Revision::read(&dir).unwrap();
        observed.main.identity.1 = 1;
        observed.main.changed.1 = 0;
        assert!(!observed.reliable());
        observed.main.changed.1 = 1;
        observed.main.identity.1 = 0;
        assert!(!observed.reliable());
        Ok(())
    }

    #[test]
    fn the_limit_is_on_metadata_not_on_discovering_or_validating_new_workers() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (id, dir) = database(temp.path())?;
        let mut full = Finished::default();
        for i in 0..MAX_FINISHED {
            full.entries
                .insert(i.to_string().into(), Revision::read(&dir).unwrap());
        }
        let mut visited = false;
        full.visit(&Finished::default(), id, dir, |_| {
            visited = true;
            Ok(())
        })?;
        assert!(visited);
        assert_eq!(full.entries.len(), MAX_FINISHED);
        Ok(())
    }

    #[test]
    fn changing_a_database_during_the_visit_cannot_certify_its_replacement() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (id, dir) = database(temp.path())?;
        let (_, other) = database(temp.path())?;
        let mut scan = Finished::default();
        scan.visit(&Finished::default(), id, dir.clone(), |session| {
            drop(session);
            fs::rename(other.join("session.sqlite3"), dir.join("session.sqlite3"))
        })?;
        assert!(scan.entries.is_empty());
        Ok(())
    }

    #[test]
    fn unresolved_sidecars_and_links_never_qualify_for_a_cache_hit() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (_, dir) = database(temp.path())?;
        let db = dir.join("session.sqlite3");
        assert!(Revision::read(&dir).is_some());
        let extra = dir.join("also-a-session");
        fs::hard_link(&db, &extra)?;
        assert!(Revision::read(&dir).is_none());
        fs::remove_file(extra)?;
        for suffix in ["-shm", "-wal", "-journal"] {
            let sidecar = dir.join(format!("session.sqlite3{suffix}"));
            symlink(&db, &sidecar)?;
            assert!(Revision::read(&dir).is_none());
            fs::remove_file(sidecar)?;
        }
        fs::File::create_new(dir.join("session.sqlite3-journal"))?;
        assert!(Revision::read(&dir).is_none());
        Ok(())
    }
}
