//! A read-only check of one interactive terminal and its retained text.
//! The saved desktop tab is only a placement hint. The launch directory,
//! registration and original journal identify the terminal being inspected.
mod pane;
mod screen;
pub use pane::Pane;
pub use screen::{ScreenChange, ScreenCursor};

use crate::{
    JOURNAL_LIMIT, Session, State, Uuid, control, db_err, invalid, plain_transcript, private,
};
use ruca_workspace::{Project, ProjectKind, Store, canonical_path, lineage::Checkout};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
fn unknown(id: Uuid, status: &'static str) -> Value {
    json!({"terminal":id,"status":status,"history":{"status":"unavailable"}})
}

// Never open an extra raw SQLite descriptor on Unix. Closing it could
// release a writer's POSIX record locks in this process.
#[cfg(unix)]
pub(super) type FileId = (u64, u64);
#[cfg(unix)]
pub(super) fn entry_id(path: &Path) -> io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let m = path.symlink_metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.uid() != unsafe { libc::geteuid() } {
        return Err(denied());
    }
    Ok((m.dev(), m.ino()))
}
#[cfg(windows)]
pub(super) type FileId = [u8; 24];
#[cfg(windows)]
pub(super) fn entry_id(path: &Path) -> io::Result<FileId> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file()
        || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || private::file_link_count(&file)? != 1
    {
        return Err(denied());
    }
    control::file_id(&file)
}

fn optional_id(path: &Path) -> io::Result<Option<FileId>> {
    match entry_id(path) {
        Ok(id) => Ok(Some(id)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(PartialEq)]
pub(crate) struct Journal {
    database: FileId,
    owner: Option<FileId>,
}
impl Journal {
    pub(crate) fn read(directory: &Path) -> io::Result<Self> {
        private::existing_directory(directory.parent().ok_or_else(denied)?)?;
        private::existing_directory(directory)?;
        // Sidecars can come and go at a checkpoint. Never follow links to them.
        for suffix in ["-wal", "-shm", "-journal"] {
            optional_id(&directory.join(format!("session.sqlite3{suffix}")))?;
        }
        Ok(Self {
            database: entry_id(&directory.join("session.sqlite3"))?,
            owner: optional_id(&directory.join("owner.lock"))?,
        })
    }

    // Keep the original inode alive even if an old session is removed. This
    // descriptor is never locked and cannot prolong the worker's ownership.
    pub(crate) fn pin_owner(&self, directory: &Path) -> io::Result<Option<File>> {
        let Some(expected) = self.owner else {
            return Ok(None);
        };
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let file = options.open(directory.join("owner.lock"))?;
        #[cfg(unix)]
        let actual = {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata()?;
            (m.dev(), m.ino())
        };
        #[cfg(windows)]
        let actual = control::file_id(&file)?;
        if actual != expected {
            return Err(denied());
        }
        Ok(Some(file))
    }
}

pub struct Target {
    id: Uuid,
    project: Project,
    generation: Option<String>,
    worktree: PathBuf,
    cwd: PathBuf,
    workspace: File,
    checkout: Option<Checkout>,
    directory: File,
    journal: Journal,
    _owner: Option<File>,
    created: u64,
    session: Mutex<Session>,
}

fn original(session: &Session) -> io::Result<(PathBuf, u64)> {
    let (cwd, created): (Vec<u8>, u64) = session
        .db
        .query_row("SELECT cwd,created FROM session WHERE id=1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(db_err)?;
    Ok((
        PathBuf::from(serde_json::from_slice::<OsString>(&cwd)?),
        created,
    ))
}

impl Target {
    fn open(store: &Store, project: &Project, worktree: &Path, id: Uuid) -> io::Result<Self> {
        if id.is_nil() {
            return Err(invalid("Choose a terminal UUID"));
        }
        let worktree = canonical_path(worktree)?;
        if !store
            .workspaces(project, false)?
            .iter()
            .any(|w| w.path == worktree)
        {
            return Err(denied());
        }
        let cwd = worktree.canonicalize()?;
        let workspace = control::open_directory(&cwd)?;
        let checkout = (project.kind == ProjectKind::Git)
            .then(|| Checkout::read(&project.path, &worktree))
            .transpose()?;
        let generation = store.repo_settings_registration(project)?;
        #[cfg(unix)]
        let profile = private::existing_profile(store.profile_dir())?;
        #[cfg(windows)]
        let profile = store.profile_dir().canonicalize()?;
        let path = profile.join("sessions").join(id.to_string());
        let journal = Journal::read(&path)?;
        let owner = journal.pin_owner(&path)?;
        let directory = control::open_directory(&path)?;
        let db = Connection::open_with_flags(
            path.join("session.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(db_err)?;
        db.busy_timeout(Duration::from_millis(300))
            .map_err(db_err)?;
        db.set_limit(
            rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
            (2 * JOURNAL_LIMIT) as i32,
        )
        .map_err(db_err)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON")
            .map_err(db_err)?;
        let session = Session::from_db(id, path, db)?;
        let (_, created) = original(&session)?;
        Ok(Self {
            id,
            project: project.clone(),
            generation,
            worktree,
            cwd,
            workspace,
            checkout,
            directory,
            journal,
            _owner: owner,
            created,
            session: Mutex::new(session),
        })
    }

    /// Paired grants require a proven interactive terminal at approval time.
    pub fn capture(
        store: &Store,
        project: &Project,
        worktree: &Path,
        id: Uuid,
    ) -> io::Result<Self> {
        let target = Self::open(store, project, worktree, id)?;
        {
            let session = target.session.lock().map_err(|_| denied())?;
            if target.changed(store, &session)?.is_some() {
                return Err(denied());
            }
        }
        Ok(target)
    }

    fn changed(&self, store: &Store, session: &Session) -> io::Result<Option<&'static str>> {
        if store.repo_settings_registration(&self.project)? != self.generation {
            return Err(denied());
        }
        if control::file_id(&control::open_directory(&self.cwd)?)?
            != control::file_id(&self.workspace)?
            || self.checkout.as_ref().is_some_and(|expected| {
                Checkout::read(&self.project.path, &self.worktree)
                    .as_ref()
                    .ok()
                    != Some(expected)
            })
        {
            return Ok(Some("target_changed"));
        }
        let journal = match Journal::read(&session.directory) {
            Ok(current) => current,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some("missing")),
            Err(e) => return Err(e),
        };
        if journal != self.journal
            || control::file_id(&control::open_directory(&session.directory)?)?
                != control::file_id(&self.directory)?
        {
            return Ok(Some("target_changed"));
        }
        let (cwd, created) = original(session)?;
        if cwd != self.cwd || created != self.created {
            return Ok(Some("target_changed"));
        }
        let Some((interactive, _)) = session.activity_binding(&self.workspace)? else {
            return Ok(Some(
                if session.launch_directory_matches(&self.workspace)? == Some(false) {
                    "target_changed"
                } else {
                    "unverifiable"
                },
            ));
        };
        if !interactive {
            return Err(denied());
        }
        let Some(epoch) = &self.generation else {
            return Ok(Some("unverifiable"));
        };
        Ok(
            match session.active_terminal_matches(store, &self.worktree, &self.workspace, epoch)? {
                Some(true) => None,
                Some(false) => Some("target_changed"),
                None => Some("unverifiable"),
            },
        )
    }

    /// No terminal input, resize, claim, stop or launch is performed. A lost
    /// owner is evidence of lost routing, not proof that the child has exited.
    pub fn report(&self, store: &Store) -> io::Result<Value> {
        let session = self.session.lock().map_err(|_| denied())?;
        if let Some(status) = self.changed(store, &session)? {
            return Ok(unknown(self.id, status));
        }
        let history = history(&session).unwrap_or_else(|_| json!({"status":"unavailable"}));
        // info() consults the same nonblocking owner lock and startup grace as
        // the session catalog. Do not hold a stale journal snapshot during it.
        let status = match session.info().map(|i| i.state) {
            Ok(State::Starting) => "starting",
            Ok(State::Running) => "live",
            Ok(State::Exited) => "exited",
            Ok(State::Stopped) => "stopped",
            Ok(State::Failed) => "failed",
            Ok(State::Lost) => "lost",
            Err(_) => "unverifiable",
        };
        if let Some(status) = self.changed(store, &session)? {
            return Ok(unknown(self.id, status));
        }
        Ok(json!({"terminal":self.id,"status":status,"history":history}))
    }
}

/// A local check never creates a session, a registration or a recovery request.
pub fn inspect(store: &Store, worktree: &Path, terminal: Uuid) -> io::Result<Value> {
    let path = canonical_path(worktree)?;
    let projects = store.list()?;
    let project = projects
        .iter()
        .find(|p| p.path == path)
        .or_else(|| {
            projects
                .iter()
                .find(|p| p.kind == ProjectKind::Git && Checkout::read(&p.path, &path).is_ok())
        })
        .ok_or_else(denied)?;
    match Target::open(store, project, &path, terminal) {
        Ok(target) => target.report(store),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(unknown(terminal, "missing")),
        Err(e) => Err(e),
    }
}

// Only report a usable continuous range. A corrupt or incomplete output
// journal must not turn an otherwise live terminal into a lost terminal.
fn history(session: &Session) -> io::Result<Value> {
    let tx = session.db.unchecked_transaction().map_err(db_err)?;
    // A broken cursor also prevents the ordinary text history reader from
    // returning a page. Legacy journals without this table remain readable.
    if tx.table_exists(None, "journal_cursor").map_err(db_err)? {
        tx.query_row("SELECT completed FROM journal_cursor", [], |r| {
            r.get::<_, u64>(0)
        })
        .map_err(db_err)?;
    }
    let recorded: u64 = tx
        .query_row("SELECT position FROM session WHERE id=1", [], |r| r.get(0))
        .map_err(db_err)?;
    let mut stmt = tx
        .prepare("SELECT end,data FROM output ORDER BY end")
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut bytes = Vec::new();
    let (mut first, mut end) = (0, 0);
    while let Some(row) = rows.next().map_err(db_err)? {
        let through: u64 = row.get(0).map_err(db_err)?;
        let chunk = row
            .get_ref(1)
            .map_err(db_err)?
            .as_blob()
            .map_err(io::Error::other)?;
        let start = through.checked_sub(chunk.len() as u64).ok_or_else(denied)?;
        if chunk.is_empty() || bytes.len().saturating_add(chunk.len()) > JOURNAL_LIMIT + 1024 * 1024
        {
            return Err(denied());
        }
        if bytes.is_empty() {
            first = start;
        } else if start != end {
            return Err(denied());
        }
        bytes.extend_from_slice(chunk);
        end = through;
    }
    if recorded > end {
        return Err(denied());
    }
    drop(rows);
    drop(stmt);
    let cleared = session.cleared_at()?.saturating_sub(first) as usize;
    tx.commit().map_err(db_err)?;
    let text = plain_transcript(&bytes[cleared.min(bytes.len())..]);
    Ok(
        json!({"status": if text.is_empty() {"empty"} else {"available"},
        "firstByte":first,"endByte":end,"truncated":first>0 || text.len()>1024*1024}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::fs;

    struct Fixture {
        _temp: tempfile::TempDir,
        store: Store,
        project: Project,
        cwd: PathBuf,
        dir: PathBuf,
        id: Uuid,
        db: Connection,
    }
    impl Fixture {
        fn new() -> io::Result<Self> {
            let temp = tempfile::tempdir()?;
            let cwd = temp.path().join("work");
            fs::create_dir(&cwd)?;
            let profile = temp.path().join("profile");
            let store = Store::new(profile.clone());
            let project = store.add_as(&cwd, ProjectKind::Folder)?;
            let epoch = store.grant_repo_settings(&project)?;
            let sessions = crate::Store::at(&profile)?;
            let id = Uuid::new_v4();
            let dir = crate::owner_directory(&sessions.root.join(id.to_string()))?;
            File::create_new(dir.join("owner.lock"))?;
            let db = Connection::open(dir.join("session.sqlite3")).map_err(db_err)?;
            db.execute_batch("CREATE TABLE session(id INTEGER PRIMARY KEY, cwd BLOB, created INTEGER,
                title TEXT, state TEXT, error TEXT, code INTEGER, position INTEGER, desktop_workspace BLOB);
                CREATE TABLE output(end INTEGER PRIMARY KEY,data BLOB NOT NULL);
                CREATE TABLE control_workspace(id BLOB NOT NULL);
                CREATE TABLE workspace_activity(root BLOB, interactive INTEGER, last_output_at INTEGER);
                CREATE TABLE terminal_registration(generation TEXT NOT NULL);").map_err(db_err)?;
            let location = serde_json::to_vec(cwd.canonicalize()?.as_os_str())?;
            let other = serde_json::to_vec(profile.as_os_str())?;
            db.execute(
                "INSERT INTO session VALUES(1,?,1,'private title','exited','private error',0,0,?)",
                params![location, other],
            )
            .map_err(db_err)?;
            let key = control::file_id(&control::open_directory(&cwd)?)?;
            db.execute("INSERT INTO terminal_registration VALUES(?)", [epoch])
                .map_err(db_err)?;
            db.execute(
                "INSERT INTO workspace_activity VALUES(?,1,NULL)",
                [key.as_slice()],
            )
            .map_err(db_err)?;
            db.execute("INSERT INTO control_workspace VALUES(?)", [key.as_slice()])
                .map_err(db_err)?;
            Ok(Self {
                _temp: temp,
                store,
                project,
                cwd,
                dir,
                id,
                db,
            })
        }

        fn inspect(&self) -> io::Result<Value> {
            inspect(&self.store, &self.cwd, self.id)
        }
        fn target(&self) -> io::Result<Target> {
            Target::capture(&self.store, &self.project, &self.cwd, self.id)
        }
    }

    #[test]
    fn pane_never_attaches_to_an_unproven_or_replacement_worker() -> io::Result<()> {
        let f = Fixture::new()?;
        f.db.execute_batch(
            "UPDATE session SET state='running'; INSERT INTO output VALUES(3,x'616263')",
        )
        .map_err(db_err)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .open(f.dir.join("owner.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        // A locked file alone suffices for legacy diagnostics, not reattachment.
        assert_eq!(f.inspect()?["status"], "live");
        assert!(f.target()?.into_pane(&f.store).is_err());
        lock.unlock()?;
        let pane = f.target()?.into_pane(&f.store)?;
        let (state, history) = pane.describe(&f.store)?.unwrap();
        assert_eq!(state, State::Lost);
        assert_eq!(history["endByte"], 3);
        lock.try_lock().map_err(io::Error::other)?;
        assert!(pane.describe(&f.store).is_err());
        lock.unlock()?;
        assert_eq!(f.inspect()?["status"], "lost");
        Ok(())
    }

    #[test]
    fn pane_rechecks_launch_identity_after_reading_each_page() -> io::Result<()> {
        let f = Fixture::new()?;
        let pane = f.target()?.into_pane(&f.store)?;
        let result = pane.read(&f.store, |_, state| {
            assert_eq!(state, State::Exited);
            f.db.execute("UPDATE session SET created=created+1", [])
                .unwrap();
            "do not publish"
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        Ok(())
    }

    #[test]
    fn history_distinguishes_missing_empty_clipped_and_broken_records() -> io::Result<()> {
        let f = Fixture::new()?;
        let absent = Uuid::new_v4();
        assert_eq!(
            inspect(&f.store, &f.cwd, absent)?,
            unknown(absent, "missing")
        );
        assert!(!f.dir.parent().unwrap().join(absent.to_string()).exists());
        let target = f.target()?;
        let read = || target.report(&f.store);
        assert_eq!(
            read()?["history"],
            json!({"status":"empty","firstByte":0,"endByte":0,"truncated":false})
        );
        f.db.execute("INSERT INTO output VALUES(5,?)", [b"\x1b[31m".as_slice()])
            .map_err(db_err)?;
        assert_eq!(read()?["history"]["status"], "empty");
        f.db.execute_batch(
            "DELETE FROM output; INSERT INTO output VALUES(20,x'616263'),(22,x'6465')",
        )
        .map_err(db_err)?;
        assert_eq!(
            read()?["history"],
            json!({"status":"available","firstByte":17,"endByte":22,"truncated":true})
        );
        f.db.execute_batch("INSERT INTO output VALUES(30,x'61')")
            .map_err(db_err)?;
        assert_eq!(read()?, unknown(f.id, "exited"));
        f.db.execute_batch("DELETE FROM output; INSERT INTO output VALUES(1,x'616263')")
            .map_err(db_err)?;
        assert_eq!(read()?, unknown(f.id, "exited"));
        f.db.execute_batch("DELETE FROM output; CREATE TABLE journal_cursor(completed INTEGER)")
            .map_err(db_err)?;
        assert_eq!(read()?, unknown(f.id, "exited"));
        f.db.execute_batch("INSERT INTO journal_cursor VALUES(0); UPDATE session SET position=100")
            .map_err(db_err)?;
        assert_eq!(read()?, unknown(f.id, "exited"));
        Ok(())
    }

    #[test]
    fn identifies_startup_failed_stopped_and_lost_without_changing_the_record() -> io::Result<()> {
        let f = Fixture::new()?;
        for (stored, expected) in [
            ("stopped", "stopped"),
            ("failed", "failed"),
            ("starting", "lost"),
            ("running", "lost"),
        ] {
            f.db.execute("UPDATE session SET state=?", [stored])
                .map_err(db_err)?;
            assert_eq!(f.inspect()?["status"], expected);
            let after: String =
                f.db.query_row("SELECT state FROM session", [], |r| r.get(0))
                    .map_err(db_err)?;
            assert_eq!(after, stored);
        }
        f.db.execute(
            "UPDATE session SET state='starting',created=?",
            [crate::now()],
        )
        .map_err(db_err)?;
        assert_eq!(f.inspect()?["status"], "starting");
        fs::remove_file(f.dir.join("owner.lock"))?;
        f.db.execute_batch("UPDATE session SET state='running'")
            .map_err(db_err)?;
        assert_eq!(f.inspect()?["status"], "unverifiable");
        Ok(())
    }

    #[test]
    fn rejects_structured_workers_and_never_uses_tab_placement_as_a_launch_binding()
    -> io::Result<()> {
        let f = Fixture::new()?;
        let target = f.target()?;
        f.db.execute_batch("UPDATE workspace_activity SET interactive=0")
            .map_err(db_err)?;
        assert_eq!(
            f.inspect().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(f.target().is_err());
        f.db.execute_batch(
            "UPDATE workspace_activity SET interactive=1; UPDATE session SET cwd=desktop_workspace",
        )
        .map_err(db_err)?;
        assert_eq!(target.report(&f.store)?, unknown(f.id, "target_changed"));
        assert!(f.target().is_err());
        f.db.execute(
            "UPDATE session SET cwd=?",
            [serde_json::to_vec(f.cwd.canonicalize()?.as_os_str())?],
        )
        .map_err(db_err)?;
        f.db.execute_batch("UPDATE terminal_registration SET generation='different'")
            .map_err(db_err)?;
        assert_eq!(target.report(&f.store)?, unknown(f.id, "target_changed"));
        f.db.execute_batch("DROP TABLE terminal_registration")
            .map_err(db_err)?;
        assert_eq!(f.inspect()?, unknown(f.id, "unverifiable"));
        assert!(f.target().is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn replacing_the_database_at_the_same_path_never_returns_its_content() -> io::Result<()> {
        let f = Fixture::new()?;
        let original = f.target()?;
        let lock = f.dir.join("owner.lock");
        fs::remove_file(&lock)?;
        File::create_new(&lock)?;
        assert_eq!(original.report(&f.store)?, unknown(f.id, "target_changed"));
        drop(original);
        let target = f.target()?;
        let database = f.dir.join("session.sqlite3");
        let old = f.dir.join("previous");
        fs::rename(&database, &old)?;
        assert_eq!(target.report(&f.store)?, unknown(f.id, "missing"));
        fs::copy(&old, &database)?;
        assert_eq!(target.report(&f.store)?, unknown(f.id, "target_changed"));
        fs::remove_file(&database)?;
        std::os::unix::fs::symlink(&old, &database)?;
        assert!(target.report(&f.store).is_err());
        assert!(f.target().is_err());
        Ok(())
    }
}
