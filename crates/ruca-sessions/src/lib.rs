//! Detached local PTY sessions with private, bounded transcripts.
pub mod activity;
pub mod agent_launch;
pub mod agent_report;
mod agent_run;
pub mod capacity;
pub mod chat;
pub mod control;
pub mod desktop;
mod first_push;
pub mod gitlab_issues;
pub mod legacy_restore;
pub mod listen;
pub mod own_programs;
mod private;
#[cfg(all(test, unix))]
#[path = "../tests/fixtures/program.rs"]
mod program;
#[cfg(all(test, unix))]
mod start_tests;
pub use private::approved_installation;
pub mod records;
pub mod resources;
pub mod stop;
mod terminal_chat;
pub mod terminal_recovery;
mod terminal_text;
pub use terminal_chat::{TerminalChat, TypedLine};
pub use terminal_text::Waited;
mod worker;
#[cfg(windows)]
pub use worker::bind_process_tree;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub use uuid::Uuid;

/// Create or verify a private, owner-controlled directory below existing trusted ancestors.
pub fn owner_directory(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| invalid("Expected an owner directory name"))?;
    let parent = path
        .parent()
        .ok_or_else(|| invalid("Expected an owner directory parent"))?;
    if !path.is_absolute() || !parent.is_dir() {
        return Err(invalid("Expected an existing absolute parent directory"));
    }
    let path = private::profile(parent)?.join(name);
    private::directory(&path)?;
    Ok(path)
}

/// Validate an existing private Unix directory and all of its ancestors without creating it.
#[cfg(unix)]
pub fn existing_owner_directory(path: &Path) -> io::Result<PathBuf> {
    private::existing_directory(path)?;
    private::existing_profile(path)
}

const WORKER: &str = "__orca_session_worker_v1";
const INPUT_LIMIT: usize = 1024 * 1024;
const JOURNAL_LIMIT: usize = 4 * 1024 * 1024;
/// How long a worker may take to begin.
const START_WAIT: Duration = Duration::from_secs(12);
/// The same where the program was replaced: macOS checks a new one when it first runs, which holds
/// up its process. No session is taken for lost before this, and no worker begins after it.
const LATEST_START: Duration = Duration::from_secs(30);
const CLOSED: &str =
    "Ruca closed while this waited for room under the terminal limit. Run it again.";
/// The state of a run or chat turn whose session could not start.
fn not_started(e: &io::Error) -> &'static str {
    if e.kind() == io::ErrorKind::Interrupted {
        "interrupted"
    } else {
        "failed"
    }
}
fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn serialize_path<S: serde::Serializer>(path: &Path, out: S) -> Result<S::Ok, S::Error> {
    match path.to_str() {
        Some(text) => out.serialize_str(text),
        None => path.as_os_str().serialize(out),
    }
}
/// Ends the program when its output cannot be written, without a message when the reader closed it,
/// as `head` does.
pub fn written(result: io::Result<()>) {
    let Err(error) = result else { return };
    if error.kind() == io::ErrorKind::BrokenPipe {
        // What a shell reports for a tool that SIGPIPE ended.
        std::process::exit(141);
    }
    eprintln!("Could not write the output: {error}");
    std::process::exit(1);
}
/// What the command lines have instead of the `println!` of std, as that panics when the output was
/// closed.
pub fn print_line(line: std::fmt::Arguments<'_>) {
    use io::Write;
    written(writeln!(io::stdout().lock(), "{line}"));
}
fn db_err(e: rusqlite::Error) -> io::Error {
    io::Error::other(e)
}
/// Repeats a write while the disk is full or another process holds the database: neither may end
/// a running turn or lose what its agent said.
fn outlast<T>(mut write: impl FnMut() -> rusqlite::Result<T>) -> io::Result<T> {
    use rusqlite::ErrorCode::{DatabaseBusy, DiskFull};
    loop {
        match write() {
            Err(e) if matches!(e.sqlite_error_code(), Some(DiskFull | DatabaseBusy)) => {
                thread::sleep(Duration::from_millis(250));
            }
            done => return done.map_err(db_err),
        }
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
/// Whether a file was last changed longer ago than `age`. One that cannot tell was not.
fn older(meta: &io::Result<fs::Metadata>, age: Duration) -> bool {
    let changed = meta.as_ref().ok().and_then(|m| m.modified().ok());
    changed.is_some_and(|at| at.elapsed().is_ok_and(|passed| passed > age))
}
/// How long a write waits for somebody else's.
const PATIENCE: Duration = Duration::from_secs(3);
fn connect(path: &Path, create: bool) -> io::Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let db = Connection::open_with_flags(path, flags).map_err(db_err)?;
    db.busy_timeout(PATIENCE).map_err(db_err)?;
    Ok(db)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    Running,
    Exited,
    Stopped,
    Lost,
    Failed,
}
#[derive(Clone, Debug, Serialize)]
pub struct Info {
    pub id: Uuid,
    #[serde(serialize_with = "crate::serialize_path")]
    pub cwd: PathBuf,
    pub title: String,
    pub state: State,
    pub exit_code: Option<u32>,
    pub created_ms: u64,
    pub error: Option<String>,
}
impl Info {
    /// Whether it may run, but its record cannot be read to tell where.
    pub fn unplaced(&self) -> bool {
        self.cwd.as_os_str().is_empty()
            && matches!(self.state, State::Starting | State::Running | State::Lost)
    }

    /// Whether this only stands in for a session whose record cannot be read.
    pub fn unread(&self) -> bool {
        self.created_ms == 0 && self.error.is_some()
    }

    /// Names one that is [`unplaced`](Self::unplaced), for who may delete nothing because of it,
    /// and says what to do.
    pub fn unplaced_reason(&self) -> Option<String> {
        self.unplaced().then(|| {
            format!(
                "session {} may still run, and Ruca cannot tell in which folder. {}. Quit the program in it or restart the computer, then try again",
                self.id,
                self.error.as_deref().unwrap_or_default()
            )
        })
    }

    /// Stands in for a session whose record cannot be read, so that it neither hides the
    /// others nor goes missing.
    fn unreadable(id: Uuid, directory: &Path, error: &io::Error) -> Self {
        // Its owner holds this for as long as it runs.
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(directory.join("owner.lock"));
        let state = match owner.map(|lock| lock.try_lock()) {
            Ok(Ok(())) => State::Failed,
            Ok(Err(fs::TryLockError::WouldBlock)) => State::Running,
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::Failed,
            _ => State::Lost,
        };
        // The folder of one that may run can be there although the rest cannot be read.
        let cwd = match state {
            State::Failed => PathBuf::new(),
            _ => activity::recorded_folder(directory).unwrap_or_default(),
        };
        Self {
            id,
            cwd,
            title: "Unreadable session".into(),
            state,
            exit_code: None,
            created_ms: 0,
            error: Some(format!(
                "The record of this session cannot be read: {error}"
            )),
        }
    }
}
pub struct Snapshot {
    pub revision: u64,
    pub position: u64,
    /// Journal offset of the latest input mode reset. The transcript contains
    /// only the bytes emitted by the child.
    pub reset_at: Option<u64>,
    /// Journal offset where the user last cleared the terminal. What was printed before is still
    /// needed for what it set, such as the title, but not to be shown again.
    pub cleared_at: Option<u64>,
    /// Some when the live PTY owner answers keyboard queries and tracks modes.
    pub keyboard_flags: Option<u8>,
    /// The size of a cell in points by which the live PTY owner gives cells to the pictures that
    /// programs print. Without it they take none.
    pub cell: Option<[f32; 2]>,
    pub rows: u16,
    pub cols: u16,
    pub bytes: Vec<u8>,
}
/// A screen and the supporting journal range from one SQLite read snapshot.
pub struct Replay {
    pub screen: Snapshot,
    pub first: u64,
    pub bytes: Vec<u8>,
    /// Ordered reset positions, including resets with no intervening output.
    pub resets: Vec<u64>,
}
/// A session and the workspace whose desktop launched it.
type Placed = (Info, Option<PathBuf>);
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    /// Sessions that exited or were stopped, as listed: nothing in that record changes any more.
    ended: Arc<Mutex<HashMap<Uuid, Placed>>>,
    closing: Arc<AtomicBool>,
    /// How new terminals are shown.
    view: Arc<Mutex<ruca_terminal::View>>,
    /// Why the chats could not be copied before a change of their form.
    uncopied: Arc<Mutex<Option<chat::ChatTrouble>>>,
}
struct WorkerProcess {
    pid: u32,
    live: std::sync::Weak<()>,
}

pub struct Session {
    worker: Option<WorkerProcess>,
    id: Uuid,
    directory: PathBuf,
    db: Connection,
    has_mode_reset: bool,
    has_keyboard: bool,
    has_clear: bool,
    has_pictures: bool,
    has_resize_epoch: bool,
}
#[derive(Clone, Copy)]
enum Purpose<'a> {
    /// Its title, and the shell variables its worker gets.
    Turn(&'a str, &'a [(OsString, OsString)]),
    Continue(TerminalChat),
    /// A terminal of this workspace, and the shell variables it gets.
    Desktop(&'a Path, &'a [(OsString, OsString)]),
    /// One local shell whose variable values are masked before recording.
    ProjectShell(&'a Path, &'a [(OsString, OsString)]),
    /// A terminal run of an automation in this workspace, whose worker follows the agent, and the
    /// shell variables it gets.
    Automation(&'a Path, Uuid, &'a [(OsString, OsString)]),
}

#[derive(Serialize, Deserialize)]
struct Bootstrap {
    profile: OsString,
    id: Uuid,
    cwd: OsString,
    argv: Vec<OsString>,
    #[serde(default)]
    interactive_workspace: bool,
    #[serde(default)]
    private_names: Vec<String>,
    #[serde(default)]
    automation: bool,
    #[serde(default)]
    approval: Option<LaunchApproval>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct LaunchApproval {
    project: OsString,
    worktree: OsString,
    directory: Vec<u8>,
    program: Vec<u8>,
    sha256: Vec<u8>,
}

#[derive(Clone, Copy)]
struct ApprovedLaunch<'a> {
    approval: &'a LaunchApproval,
    recovered: bool,
}

impl LaunchApproval {
    pub fn capture(
        project: &Path,
        worktree: &Path,
        directory: &fs::File,
        mut program: &fs::File,
    ) -> io::Result<Self> {
        use std::io::Seek;
        program.rewind()?;
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buffer = [0; 32 * 1024];
        loop {
            let count = program.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        Ok(Self {
            project: project.as_os_str().into(),
            worktree: worktree.as_os_str().into(),
            directory: control::file_id(directory)?.to_vec(),
            program: control::file_id(program)?.to_vec(),
            sha256: hash.finish().as_ref().to_vec(),
        })
    }
    fn fingerprint(&self, cwd: &Path, argv: &[OsString]) -> io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(&(cwd.as_os_str(), argv, self))?;
        Ok(ring::digest::digest(&ring::digest::SHA256, &bytes)
            .as_ref()
            .to_vec())
    }
    fn check_catalog(&self, profile: &Path) -> io::Result<()> {
        let store = ruca_workspace::Store::new(profile.to_owned());
        let denied = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Approved worktree is no longer active",
            )
        };
        let project = store
            .list()?
            .into_iter()
            .find(|p| p.path == Path::new(&self.project))
            .ok_or_else(denied)?;
        if !store
            .workspaces(&project, false)?
            .iter()
            .any(|w| w.path == Path::new(&self.worktree))
        {
            return Err(denied());
        }
        Ok(())
    }

    fn check(&self, cwd: &Path, program: &Path) -> io::Result<()> {
        let observed = Self::capture(
            Path::new(&self.project),
            Path::new(&self.worktree),
            &control::open_directory(cwd)?,
            &fs::File::open(program)?,
        )?;
        if self != &observed {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Approved launch directory or executable changed",
            ));
        }
        Ok(())
    }
}

impl Store {
    pub fn open_default() -> io::Result<Self> {
        Self::at(&ruca_workspace::default_profile_dir()?)
    }
    pub fn at(profile: &Path) -> io::Result<Self> {
        if !profile.is_absolute() {
            return Err(invalid("session profile must be an absolute path"));
        }
        let root = private::profile(profile)?.join("sessions");
        private::directory(&root)?;
        Ok(Self {
            root,
            ended: Default::default(),
            closing: Default::default(),
            view: Default::default(),
            uncopied: Default::default(),
        })
    }
    /// How the window shows its terminals, for this store and its copies: a program can ask for
    /// it before the window shows its session for the first time.
    pub fn set_view(&self, view: ruca_terminal::View) {
        *self.view.lock().unwrap_or_else(|e| e.into_inner()) = view;
    }
    /// To set when this process is about to end, for this store and its copies: nothing further
    /// starts by itself, and what waits for room under the terminal limit gives up. Ending it
    /// there would look like a crash and pause every automation.
    pub fn closing(&self) -> Arc<AtomicBool> {
        self.closing.clone()
    }
    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }
    pub fn open(&self, id: Uuid) -> io::Result<Session> {
        let directory = self.root.join(id.to_string());
        // Never create directories while reading stale session IDs.
        private::existing_directory(&directory).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => io::Error::new(e.kind(), "unknown session"),
            _ => e,
        })?;
        let db = connect(&directory.join("session.sqlite3"), false)?;
        Session::from_db(id, directory, db)
    }
    /// Every session, for who has to know all that run in a folder. It fails when one may run
    /// and cannot tell where.
    pub fn placed(&self) -> io::Result<Vec<Info>> {
        let rows = self.list()?;
        match rows.iter().find_map(Info::unplaced_reason) {
            Some(why) => Err(io::Error::other(why)),
            None => Ok(rows),
        }
    }
    /// Every session, newest first. One whose record cannot be read is listed too,
    /// with its folder only when it may run and that can still be told.
    pub fn list(&self) -> io::Result<Vec<Info>> {
        let rows = self.list_for_desktop(|_| true)?;
        Ok(rows.into_iter().map(|(info, _)| info).collect())
    }

    /// The desktop can launch a pane outside its owning workspace. This
    /// association is for placement only. Session control, approvals and
    /// the public session catalog always use the actual starting directory.
    ///
    /// Lists every session that may run, and of the others those that `also` names. What it
    /// leaves out costs no look into its database.
    pub fn list_for_desktop(&self, also: impl Fn(Uuid) -> bool) -> io::Result<Vec<Placed>> {
        let mut result = vec![];
        for entry in self.root.read_dir()? {
            let entry = entry?;
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let ended = self.ended().get(&id).cloned();
            if !also(id) && (ended.is_some() || !self.may_run(id)) {
                continue;
            }
            if let Some(row) = ended {
                result.push(row);
                continue;
            }
            let read = self
                .open(id)
                .and_then(|session| Ok((session.info()?, session.desktop_workspace())));
            // One deleted since the folder was listed is not unreadable, only gone.
            let gone = |e: io::Error| e.kind() == io::ErrorKind::NotFound;
            if read.is_err() && entry.path().symlink_metadata().is_err_and(gone) {
                continue;
            }
            let (info, owner) =
                read.unwrap_or_else(|e| (Info::unreadable(id, &entry.path(), &e), Ok(None)));
            // Where the desktop shows it is no reason to call the session itself unreadable.
            let whole = owner.is_ok();
            let row = (info, owner.unwrap_or_default());
            if whole && matches!(row.0.state, State::Exited | State::Stopped) {
                self.ended().insert(id, row.clone());
            }
            result.push(row);
        }
        result.sort_by_key(|(i, _)| std::cmp::Reverse((i.created_ms, i.id)));
        Ok(result)
    }

    fn ended(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Placed>> {
        self.ended.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a worker holds the session or may still take it, by its lock alone.
    fn may_run(&self, id: Uuid) -> bool {
        let lock = self.root.join(id.to_string()).join("owner.lock");
        let lock = match fs::File::open(lock) {
            Ok(lock) => lock,
            Err(e) => return e.kind() != io::ErrorKind::NotFound,
        };
        // A look at a new one's lock could keep its worker from taking it.
        !older(&lock.metadata(), LATEST_START) || lock.try_lock().is_err()
    }

    /// Removes what stayed of session starts that were killed, and of records whose deletion was.
    /// The caller holds the reservation, which every start holds while it has such a folder; the
    /// age is for clocks and strangers.
    fn clear_abandoned_starts(&self) -> io::Result<()> {
        for entry in self.root.read_dir()? {
            let entry = entry?;
            let name = entry.file_name();
            let id = name.to_str().and_then(|name| {
                name.strip_prefix(".new-")
                    .or_else(|| name.strip_prefix(records::GONE))
            });
            if id.is_some_and(|id| Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id))
                && entry.file_type()?.is_dir()
                && older(&entry.metadata(), Duration::from_secs(60 * 60))
            {
                // One that cannot go now stays for the next start.
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        Ok(())
    }

    pub fn start(&self, cwd: &Path, argv: &[OsString], worker_exe: &Path) -> io::Result<Session> {
        self.start_as(Uuid::new_v4(), cwd, argv, worker_exe, None, None)
    }

    /// Publish the owning desktop workspace with the record, before the
    /// worker can become visible to a different workspace's session scan.
    /// `variables` is what the command finds in its environment beside the usual.
    pub fn start_for_desktop(
        &self,
        workspace: &Path,
        cwd: &Path,
        argv: &[OsString],
        variables: &[(OsString, OsString)],
        worker_exe: &Path,
    ) -> io::Result<Session> {
        let root = ruca_workspace::canonical_path(workspace)?;
        if root != ruca_workspace::simplified_path(workspace) || !root.is_dir() {
            return Err(invalid("The original workspace is no longer available."));
        }
        self.start_as(
            Uuid::new_v4(),
            cwd,
            argv,
            worker_exe,
            Some(Purpose::Desktop(&root, variables)),
            None,
        )
    }

    /// One user-approved local login shell, with transient variables. Neither
    /// its bootstrap record nor its session database holds the values.
    pub fn start_project_shell(
        &self,
        workspace: &Path,
        variables: &[(OsString, OsString)],
        worker_exe: &Path,
    ) -> io::Result<Session> {
        let root = ruca_workspace::canonical_path(workspace)?;
        if root != ruca_workspace::simplified_path(workspace) || !root.is_dir() {
            return Err(invalid("The original workspace is no longer available."));
        }
        if variables.is_empty()
            || variables.len() > 32
            || variables.iter().any(|(name, value)| {
                !name.to_str().is_some_and(chat::shell_env::is_name) || value.is_empty()
            })
        {
            return Err(invalid("Check the project variable references."));
        }
        self.start_as(
            Uuid::new_v4(),
            &root,
            &[],
            worker_exe,
            Some(Purpose::ProjectShell(&root, variables)),
            None,
        )
    }

    /// Launch or recover the same operator-approved PTY, including after host restart.
    pub fn start_approved(
        &self,
        id: Uuid,
        cwd: &Path,
        argv: &[OsString],
        worker_exe: &Path,
        approval: &LaunchApproval,
    ) -> io::Result<Session> {
        let program = argv
            .first()
            .map(Path::new)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| invalid("Approved executable must be absolute"))?;
        approval.check(cwd, program)?;
        self.start_as(
            id,
            cwd,
            argv,
            worker_exe,
            None,
            Some(ApprovedLaunch {
                approval,
                recovered: false,
            }),
        )
    }

    /// Where the terminal limit is reached, first ends what finished runs of automations left open.
    /// Another start can take that room, so it goes on while there is more to make. A start that
    /// Ruca closing cuts short is `Interrupted`.
    fn start_as(
        &self,
        id: Uuid,
        cwd: &Path,
        argv: &[OsString],
        worker_exe: &Path,
        purpose: Option<Purpose<'_>>,
        launch: Option<ApprovedLaunch<'_>>,
    ) -> io::Result<Session> {
        loop {
            match self.start_once(id, cwd, argv, worker_exe, purpose, launch) {
                Err(e) if capacity::full(&e) && self.make_room().unwrap_or(false) => {}
                Err(e) if capacity::full(&e) && self.is_closing() => {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, CLOSED));
                }
                done => return done,
            }
        }
    }

    fn start_once(
        &self,
        id: Uuid,
        cwd: &Path,
        argv: &[OsString],
        worker_exe: &Path,
        purpose: Option<Purpose<'_>>,
        launch: Option<ApprovedLaunch<'_>>,
    ) -> io::Result<Session> {
        // Continue also creates an interactive PTY. A reviewed shutdown
        // must not reopen one while the window is preparing to close.
        if self.is_closing() && !matches!(purpose, Some(Purpose::Turn(..))) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, CLOSED));
        }
        let approval = launch.map(|l| l.approval);
        let cwd = cwd.canonicalize()?;
        if !cwd.is_dir() {
            return Err(invalid("workspace must be a directory"));
        }
        let title = match purpose {
            Some(Purpose::Turn(title, _)) => Some(title),
            Some(Purpose::Continue(source)) => {
                source.verify(&self.chats()?, &cwd)?;
                None
            }
            Some(Purpose::Desktop(..) | Purpose::ProjectShell(..) | Purpose::Automation(..))
            | None => None,
        };
        let worker_exe = worker_exe.canonicalize()?;
        // Serialize reservation and publication so independent CLI processes see a starting worker.
        let mut policy = self.capacity_db()?;
        let reservation = policy
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if ruca_workspace::index::activity::closed(self.root.parent().unwrap(), &cwd)? {
            return Err(io::Error::other(
                "This folder is being deleted, or its files are being put back. Try again in a moment",
            ));
        }
        let claim = approval.map(|a| a.fingerprint(&cwd, argv)).transpose()?;
        if let Some(claim) = &claim
            && self.root.join(id.to_string()).try_exists()?
        {
            let existing = self.open(id)?;
            if existing.approval_matches(claim)? {
                return Ok(existing);
            }
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Request ID belongs to another terminal launch",
            ));
        }
        if let Some(limit) = Self::read_limit(&reservation)?
            && self.capacity_counts(Some(limit))?.available == Some(0)
        {
            return Err(io::Error::new(
                if approval.is_some() {
                    io::ErrorKind::WouldBlock
                } else {
                    io::ErrorKind::Other
                },
                capacity::Full,
            ));
        }
        // Nothing here is worth refusing a start.
        let _ = self.clear_abandoned_starts();
        let init = self.root.join(format!(".new-{id}"));
        if approval.is_some() && init.try_exists()? {
            // This lock excludes live creators. A crash can leave an unpublished partial database.
            private::directory(&init)?;
            fs::remove_dir_all(&init)?;
        }
        private::directory(&init)?;
        let interactive_workspace = title.is_none();
        let title = title.map(str::to_owned).unwrap_or_else(|| {
            argv.first()
                .and_then(|s| Path::new(s).file_name())
                .map_or_else(|| "Shell".to_owned(), |s| s.to_string_lossy().into_owned())
        });
        let directory = self.root.join(id.to_string());
        let view = *self.view.lock().unwrap_or_else(|e| e.into_inner());
        let initialized = (|| -> io::Result<()> {
            let db = connect(&init.join("session.sqlite3"), true)?;
            db.execute_batch("PRAGMA journal_mode=WAL;
                CREATE TABLE session(id INTEGER PRIMARY KEY CHECK(id=1), cwd BLOB NOT NULL, title TEXT NOT NULL, created INTEGER NOT NULL, state TEXT NOT NULL, code INTEGER, error TEXT, stop INTEGER NOT NULL DEFAULT 0,
                     rows INTEGER NOT NULL DEFAULT 24, cols INTEGER NOT NULL DEFAULT 80, revision INTEGER NOT NULL DEFAULT 0, position INTEGER NOT NULL DEFAULT 0, screen BLOB NOT NULL DEFAULT X'',
                     reset_pending INTEGER, reset_at INTEGER, keyboard_flags INTEGER, desktop_workspace BLOB,
                     clear_requests INTEGER, cleared_at INTEGER, picture_cell TEXT, resize_epoch INTEGER);
                CREATE TABLE output(end INTEGER PRIMARY KEY, data BLOB NOT NULL);
                CREATE TABLE input_resets(position INTEGER PRIMARY KEY);
                CREATE TRIGGER remember_reset AFTER UPDATE OF reset_at ON session
                WHEN NEW.reset_at IS NOT NULL BEGIN
                    INSERT OR IGNORE INTO input_resets(position) VALUES(NEW.reset_at);
                END;
                CREATE TRIGGER trim_resets AFTER DELETE ON output BEGIN
                    DELETE FROM input_resets WHERE position < (
                        SELECT max(position) FROM input_resets WHERE position <= OLD.end
                    );
                END;
                CREATE TABLE input(id INTEGER PRIMARY KEY, data BLOB NOT NULL);
                CREATE TABLE size(id INTEGER PRIMARY KEY CHECK(id=1), rows INTEGER NOT NULL, cols INTEGER NOT NULL);
                CREATE TABLE view(id INTEGER PRIMARY KEY CHECK(id=1), shown TEXT NOT NULL);").map_err(db_err)?;
            if interactive_workspace {
                db.execute(
                    "INSERT INTO view VALUES(1,?)",
                    [serde_json::to_string(&view)?],
                )
                .map_err(db_err)?;
            }
            let workspace = match purpose {
                Some(
                    Purpose::Desktop(root, _)
                    | Purpose::ProjectShell(root, _)
                    | Purpose::Automation(root, ..),
                ) => Some(serde_json::to_vec(root.as_os_str())?),
                _ => None,
            };
            db.execute(
                "INSERT INTO session(id,cwd,title,created,state,desktop_workspace) VALUES(1,?,?,?,'starting',?)",
                params![serde_json::to_vec(cwd.as_os_str())?, title, now(), workspace],
            )
            .map_err(db_err)?;
            if let Some(Purpose::Continue(source)) = purpose {
                source.record(&db, id)?;
            }
            if let Some(Purpose::Automation(_, run, _)) = purpose {
                agent_run::record(&db, run)?;
            }
            if let Some(claim) = &claim {
                db.execute_batch("CREATE TABLE approved_start(fingerprint BLOB NOT NULL, recovered INTEGER NOT NULL)")
                    .map_err(db_err)?;
                db.execute(
                    "INSERT INTO approved_start VALUES(?,?)",
                    params![claim, launch.is_some_and(|l| l.recovered)],
                )
                .map_err(db_err)?;
            }
            drop(db);
            fs::File::create_new(init.join("owner.lock"))?;
            fs::rename(&init, &directory)
        })();
        if let Err(e) = initialized {
            let _ = fs::remove_dir_all(init);
            return Err(e);
        }
        drop(reservation);
        let mut session = self.open(id)?;
        let boot = Bootstrap {
            profile: self.root.parent().unwrap().as_os_str().into(),
            cwd: cwd.into_os_string(),
            id,
            argv: argv.to_vec(),
            interactive_workspace,
            private_names: match purpose {
                Some(Purpose::ProjectShell(_, variables)) => variables
                    .iter()
                    .map(|(name, _)| name.to_string_lossy().into_owned())
                    .collect(),
                _ => Vec::new(),
            },
            automation: matches!(purpose, Some(Purpose::Automation(..))),
            approval: approval.cloned(),
        };
        let started = (|| {
            let mut command = Command::new(&worker_exe);
            command
                .arg(WORKER)
                .current_dir(&boot.cwd)
                .env("RUCA_HOME", &boot.profile)
                .env("ORCA_RUST_HOME", &boot.profile)
                // Of the chat whose agent may have started this session.
                .env_remove(chat::bots::made_in::CHAT_ENV)
                .env_remove(chat::bots::made_in::TURN_ENV)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // A shell makes its own from its profile.
            if !boot.argv.is_empty()
                && let Some(path) = ruca_terminal::agents::search_path()
            {
                command.env("PATH", path);
            }
            if let Some(
                Purpose::Turn(_, variables)
                | Purpose::Desktop(_, variables)
                | Purpose::ProjectShell(_, variables)
                | Purpose::Automation(_, _, variables),
            ) = purpose
            {
                command.envs(variables.iter().map(|(name, value)| (name, value)));
            }
            // Check the launch directory of terminals and chats alike. Leave the Git
            // environment of a separately approved paired command alone.
            if approval.is_none() {
                first_push::offer(&mut command, Path::new(&boot.profile), &directory);
            }
            own_programs::lend(&mut command, Path::new(&boot.profile), &worker_exe);
            if interactive_workspace {
                // The launcher may be a colorless log client or another agent.
                // Its output preferences should not disable the workspace PTY.
                // Startup files and explicit commands still run after this.
                command
                    .env("RUCA_TERMINAL_HANDLE", id.to_string())
                    .env("TERM_PROGRAM", "Ruca")
                    .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
                    .env_remove("NO_COLOR")
                    .env_remove("CODEX_CI");
                // Whether a Windows console lets pictures through is not known.
                if cfg!(unix) && view.cell.is_some() {
                    show_pictures(&mut command, &boot.argv);
                }
                let profile = Path::new(&boot.profile);
                let named = env::var_os(agent_report::PLUGIN_VARIABLE);
                agent_report::offer_plugin(&mut command, profile, named);
                for key in ["FORCE_COLOR", "CLICOLOR"] {
                    if env::var_os(key).is_some_and(|value| value == "0") {
                        command.env_remove(key);
                    }
                }
            } else {
                command.env_remove("RUCA_TERMINAL_HANDLE");
            }
            detach(&mut command);
            #[cfg(windows)]
            if interactive_workspace {
                // The PTY worker must have no console of its own to query
                // the input mode of its ConPTY. Its bootstrap uses a pipe.
                use std::os::windows::process::CommandExt;
                use windows_sys::Win32::System::Threading::{
                    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
                };
                command.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
            }
            let mut child = command.spawn()?;
            let live = std::sync::Arc::new(());
            session.worker = Some(WorkerProcess {
                pid: child.id(),
                live: std::sync::Arc::downgrade(&live),
            });
            let input = child.stdin.take().unwrap();
            let sent = serde_json::to_writer(input, &boot);
            thread::Builder::new()
                .name("ruca-session-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                    drop(live);
                })?;
            let replaced = ruca_workspace::program::replaced();
            // It takes no request when it has ended.
            sent.map_err(|_| ended_early(replaced))?;
            let wait = start_wait(replaced);
            let deadline = Instant::now() + wait;
            loop {
                // Before its state, so that this is the last one if it has ended.
                let ended = (session.worker.as_ref()).is_none_or(|w| w.live.strong_count() == 0);
                // Whoever stops it does not wait for one that cannot begin any more.
                let stopped = session.stop_requested()?;
                let info = session.info()?;
                match info.state {
                    State::Running | State::Exited => return Ok(()),
                    State::Starting if !ended && !stopped && Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(20))
                    }
                    State::Starting | State::Lost => {
                        // It can have begun since.
                        if session.give_up()? {
                            return Err(if stopped {
                                io::Error::other("It was stopped before it started.")
                            } else if ended {
                                ended_early(replaced)
                            } else {
                                never_began(wait, replaced)
                            });
                        }
                        if info.state == State::Lost {
                            return Err(io::Error::other("worker Lost"));
                        }
                    }
                    _ => {
                        return Err(io::Error::other(
                            info.error
                                .unwrap_or_else(|| format!("worker {:?}", info.state)),
                        ));
                    }
                }
            }
        })();
        if let Err(e) = started {
            session
                .db
                .execute(
                    "UPDATE session SET state='failed', error=?,stop=1 WHERE state='starting'",
                    [e.to_string()],
                )
                .map_err(db_err)?;
            return Err(e);
        }
        Ok(session)
    }
}

impl Session {
    fn from_db(id: Uuid, directory: PathBuf, db: Connection) -> io::Result<Self> {
        let has_mode_reset = db
            .column_exists(None, "session", "reset_at")
            .map_err(db_err)?;
        let has_keyboard = has_mode_reset
            && db
                .column_exists(None, "session", "keyboard_flags")
                .map_err(db_err)?;
        let has_clear = has_keyboard
            && db
                .column_exists(None, "session", "cleared_at")
                .map_err(db_err)?;
        let has_pictures = has_clear
            && db
                .column_exists(None, "session", "picture_cell")
                .map_err(db_err)?;
        let has_resize_epoch = db
            .column_exists(None, "session", "resize_epoch")
            .map_err(db_err)?;
        Ok(Session {
            has_clear,
            has_pictures,
            has_resize_epoch,
            has_keyboard,
            has_mode_reset,
            worker: None,
            id,
            directory,
            db,
        })
    }
    fn approval_matches(&self, expected: &[u8]) -> io::Result<bool> {
        let claimed = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='approved_start' AND type='table')",
                [], |row| row.get::<_,bool>(0)).map_err(db_err)?;
        if !claimed {
            return Ok(false);
        }
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM approved_start WHERE fingerprint=?1)",
                [expected],
                |r| r.get(0),
            )
            .map_err(db_err)
    }
    pub fn id(&self) -> Uuid {
        self.id
    }
    fn desktop_workspace(&self) -> io::Result<Option<PathBuf>> {
        if !self
            .db
            .column_exists(None, "session", "desktop_workspace")
            .map_err(db_err)?
        {
            return Ok(None);
        }
        let bytes: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT desktop_workspace FROM session WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        bytes
            .map(|b| Ok(PathBuf::from(serde_json::from_slice::<OsString>(&b)?)))
            .transpose()
    }
    pub fn info(&self) -> io::Result<Info> {
        let (cwd, title, created_ms, state, exit_code, error): (
            Vec<u8>,
            String,
            u64,
            String,
            Option<u32>,
            Option<String>,
        ) = self
            .db
            .query_row(
                "SELECT cwd,title,created,state,code,error FROM session",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .map_err(db_err)?;
        let state = match state.as_str() {
            "starting" => State::Starting,
            "running" => State::Running,
            "exited" => State::Exited,
            "stopped" => State::Stopped,
            "failed" => State::Failed,
            _ => return Err(io::Error::other("invalid session state")),
        };
        let probe = state == State::Running
            || (state == State::Starting
                // Either way, as the clock can have moved back.
                && now().abs_diff(created_ms) > LATEST_START.as_millis() as u64);
        let state = if probe {
            let lock = fs::File::options()
                .read(true)
                .write(true)
                .open(self.directory.join("owner.lock"))?;
            match lock.try_lock() {
                Ok(()) => {
                    // A worker can publish its exit and release the lock between our reads.
                    let latest: String = self
                        .db
                        .query_row("SELECT state FROM session", [], |r| r.get(0))
                        .map_err(db_err)?;
                    if latest != "starting" && latest != "running" {
                        drop(lock);
                        return self.info();
                    }
                    State::Lost
                }
                Err(fs::TryLockError::WouldBlock) => state,
                Err(fs::TryLockError::Error(e)) => return Err(e),
            }
        } else {
            state
        };
        Ok(Info {
            id: self.id,
            cwd: PathBuf::from(serde_json::from_slice::<OsString>(&cwd)?),
            title,
            created_ms,
            state,
            exit_code,
            error,
        })
    }
    pub fn screen(&self) -> io::Result<Snapshot> {
        self.screen_since(u64::MAX)?
            .ok_or_else(|| invalid("missing session screen"))
    }
    pub fn screen_since(&self, revision: u64) -> io::Result<Option<Snapshot>> {
        let sql = if self.has_pictures {
            "SELECT revision,rows,cols,screen,position,reset_at,keyboard_flags,cleared_at,picture_cell FROM session WHERE revision<>?"
        } else if self.has_clear {
            "SELECT revision,rows,cols,screen,position,reset_at,keyboard_flags,cleared_at,NULL FROM session WHERE revision<>?"
        } else if self.has_keyboard {
            "SELECT revision,rows,cols,screen,position,reset_at,keyboard_flags,NULL,NULL FROM session WHERE revision<>?"
        } else if self.has_mode_reset {
            "SELECT revision,rows,cols,screen,position,reset_at,NULL,NULL,NULL FROM session WHERE revision<>?"
        } else {
            "SELECT revision,rows,cols,screen,position,NULL,NULL,NULL,NULL FROM session WHERE revision<>?"
        };
        self.db
            .query_row(sql, [i64::try_from(revision).unwrap_or(-1)], |r| {
                Ok(Snapshot {
                    revision: r.get(0)?,
                    position: r.get(4)?,
                    reset_at: r.get(5)?,
                    keyboard_flags: r.get(6)?,
                    cleared_at: r.get(7)?,
                    cell: r
                        .get::<_, Option<String>>(8)?
                        .and_then(|cell| serde_json::from_str(&cell).ok()),
                    rows: r.get(1)?,
                    cols: r.get(2)?,
                    bytes: r.get(3)?,
                })
            })
            .optional()
            .map_err(db_err)
    }

    /// Read a contiguous update. A reset is a zero-width operation. Repeated
    /// clicks at one position coalesce, and journal trimming keeps just one
    /// predecessor so an older view can release modes across a byte gap.
    pub fn replay_since(
        &self,
        revision: u64,
        position: u64,
        last_reset: Option<u64>,
    ) -> io::Result<Option<Replay>> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let Some(screen) = self.screen_since(revision)? else {
            return Ok(None);
        };
        let (first, bytes) = self.output_between(position, screen.position)?;
        let mut resets = Vec::new();
        if let Some(newest) = screen.reset_at.filter(|at| Some(*at) > last_reset) {
            if tx.table_exists(None, "input_resets").map_err(db_err)? {
                let after = last_reset.map_or(-1, |at| at as i64);
                let mut statement = tx.prepare(
                    "SELECT position FROM input_resets WHERE position>?1 AND position<=?2 ORDER BY position"
                ).map_err(db_err)?;
                let records = statement
                    .query_map(params![after, newest], |r| r.get(0))
                    .map_err(db_err)?;
                resets = records.collect::<Result<_, _>>().map_err(db_err)?;
            } else {
                // Existing owners may have only the most recent boundary.
                resets.push(newest);
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(Some(Replay {
            screen,
            first,
            bytes,
            resets,
        }))
    }

    /// Ask the PTY owner to reset its emulator without typing into the child.
    /// Older workers and closed sessions can only be reset in the local view.
    pub fn request_input_mode_reset(&self) -> io::Result<bool> {
        if !self.has_mode_reset {
            return Ok(false);
        }
        self.db
            .execute(
                "UPDATE session SET reset_pending=1
                 WHERE state='running' AND stop=0 AND reset_pending IS NOT NULL",
                [],
            )
            .map(|rows| rows == 1)
            .map_err(db_err)
    }
    /// Ask the PTY owner to drop the output so far, before it takes input that is sent after
    /// this. Older workers and closed sessions cannot: only the local view is cleared then.
    pub fn request_clear(&self) -> io::Result<bool> {
        if !self.has_clear {
            return Ok(false);
        }
        self.db
            .execute(
                "UPDATE session SET clear_requests=clear_requests+1
                 WHERE state='running' AND stop=0 AND clear_requests IS NOT NULL",
                [],
            )
            .map(|rows| rows == 1)
            .map_err(db_err)
    }
    /// Where the output starts that the user has not cleared.
    pub fn cleared_at(&self) -> io::Result<u64> {
        if !self.has_clear {
            return Ok(0);
        }
        self.db
            .query_row("SELECT coalesce(cleared_at,0) FROM session", [], |r| {
                r.get(0)
            })
            .map_err(db_err)
    }
    /// Exact PTY output in order since it was last cleared, retaining the most recent 4 MiB plus
    /// one partial read.
    pub fn transcript(&self) -> io::Result<Vec<u8>> {
        self.output_between(self.cleared_at()?, i64::MAX as u64)
            .map(|(_, data)| data)
    }

    /// Retained PTY bytes since the terminal was last cleared, and cumulative completed lines
    /// from the same SQLite snapshot. The offset is 0 if none of those bytes is missing.
    /// Older workers only provide the line count while their entire journal is still retained.
    pub fn transcript_with_cursor(&self) -> io::Result<(u64, Vec<u8>, Option<u64>)> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let cleared = self.cleared_at()?;
        let (mut first, mut data) = self.output_between(cleared, i64::MAX as u64)?;
        if first > cleared {
            // What is left of a picture is no text.
            let rest = ruca_terminal::picture_rest(&data);
            data.drain(..rest);
            first += rest as u64;
        } else {
            first = 0;
        }
        let counted:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='journal_cursor')",[],|row|row.get(0)).map_err(db_err)?;
        let completed = if counted {
            Some(
                tx.query_row("SELECT completed FROM journal_cursor", [], |row| row.get(0))
                    .map_err(db_err)?,
            )
        } else if first == 0 {
            Some(data.iter().filter(|&&b| b == b'\n').count() as u64)
        } else {
            None
        };
        tx.commit().map_err(db_err)?;
        Ok((first, data, completed))
    }

    /// Read a bounded journal page. Return its real start and the last published position
    /// from the same SQLite snapshot so a reader can detect retention gaps or catch up.
    pub fn output_page(&self, after: u64, limit: usize) -> io::Result<(u64, Vec<u8>, u64)> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let (first, end): (u64, u64) = tx
            .query_row(
                "SELECT coalesce((SELECT end-length(data) FROM output ORDER BY end LIMIT 1),0),
                    coalesce((SELECT max(end) FROM output),0)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_err)?;
        let start = after.max(first);
        let (_, bytes) = self.output_between(start, start.saturating_add(limit as u64))?;
        tx.commit().map_err(db_err)?;
        Ok((start, bytes, end))
    }

    /// (First retained byte offset, bytes) for journal positions in [after, through).
    pub fn output_between(&self, after: u64, through: u64) -> io::Result<(u64, Vec<u8>)> {
        let mut result = Vec::new();
        let mut first = after;
        let mut statement = self
            .db
            .prepare("SELECT end,data FROM output WHERE end>? AND end-length(data)<? ORDER BY end")
            .map_err(db_err)?;
        if after >= through || after > i64::MAX as u64 {
            return Ok((after, result));
        }
        let mut rows = statement
            .query(params![after, through.min(i64::MAX as u64)])
            .map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let end: u64 = row.get(0).map_err(db_err)?;
            let bytes = row
                .get_ref(1)
                .map_err(db_err)?
                .as_blob()
                .map_err(io::Error::other)?;
            let start = end - bytes.len() as u64;
            if result.is_empty() {
                first = start.max(after);
            }
            result.extend_from_slice(
                &bytes[after.saturating_sub(start) as usize..(through.min(end) - start) as usize],
            );
        }
        Ok((first, result))
    }
    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > INPUT_LIMIT {
            return Err(invalid("terminal input exceeds 1 MiB"));
        }
        if self.info()?.state != State::Running {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "session is not running",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::queue_input(&tx, bytes)?;
        tx.commit().map_err(db_err)
    }
    /// Caller holds the transaction, and may ask for the number of the input after this.
    fn queue_input(db: &Connection, bytes: &[u8]) -> io::Result<()> {
        Self::mark_used(db)?;
        Self::queue_unused(db, bytes)
    }
    /// It is in use from now on, see `used`.
    fn mark_used(db: &Connection) -> io::Result<()> {
        db.execute(
            "INSERT OR IGNORE INTO size(id,rows,cols) SELECT 1,rows,cols FROM session",
            [],
        )
        .map_err(db_err)?;
        Ok(())
    }
    /// The same for what an automation types, which is no use by anybody.
    fn queue_unused(db: &Connection, bytes: &[u8]) -> io::Result<()> {
        let changed=db.execute("INSERT INTO input(data) SELECT ?1 WHERE EXISTS(SELECT 1 FROM session WHERE state='running' AND stop=0) AND (SELECT COUNT(*)<32 AND coalesce(sum(length(data)),0)+length(?1)<=2097152 FROM input)",[bytes]).map_err(db_err)?;
        if changed == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session closed or input queue full",
            ));
        }
        Ok(())
    }
    pub fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
        self.local_grid(rows.clamp(1, 200), cols.clamp(1, 400))
    }
    /// Tells the session how its window shows it, for the programs that ask.
    pub fn set_view(&self, view: &ruca_terminal::View) -> io::Result<()> {
        // A session of an earlier version tells nobody.
        if self.db.table_exists(None, "view").map_err(db_err)? {
            self.db
                .execute(
                    "INSERT OR REPLACE INTO view SELECT 1,?1 WHERE (SELECT state='running' FROM session)",
                    [serde_json::to_string(view)?],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
    pub fn wait_stopped(&self, deadline: Instant) -> io::Result<()> {
        while matches!(self.info()?.state, State::Starting | State::Running) {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "session owner has not stopped yet",
                ));
            }
            thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    }
    /// Whether a window ever showed this terminal or anything was typed in it: both leave a size.
    fn used(&self) -> io::Result<bool> {
        self.db
            .query_row("SELECT EXISTS(SELECT 1 FROM size)", [], |r| r.get(0))
            .map_err(db_err)
    }
    /// Stops it if it runs and still nobody ever used it. Whether it did.
    fn stop_unused(&self) -> io::Result<bool> {
        self.db
            .execute(
                "UPDATE session SET stop=1 WHERE state='running' AND NOT EXISTS(SELECT 1 FROM size)",
                [],
            )
            .map(|changed| changed == 1)
            .map_err(db_err)
    }
    pub fn stop(&self) -> io::Result<()> {
        self.db
            .execute(
                "UPDATE session SET stop=1 WHERE state IN ('starting','running')",
                [],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Has a worker that has not begun never begin. Whether it had not.
    fn give_up(&self) -> io::Result<bool> {
        self.db
            .execute("UPDATE session SET stop=1 WHERE state='starting'", [])
            .map(|rows| rows == 1)
            .map_err(db_err)
    }

    /// A stop waits a moment for this session's program to end by itself.
    fn ends_itself(&self) -> io::Result<()> {
        self.db
            .execute_batch("CREATE TABLE IF NOT EXISTS ends_itself(id INTEGER)")
            .map_err(db_err)
    }

    pub fn stop_requested(&self) -> io::Result<bool> {
        self.db
            .query_row("SELECT stop FROM session WHERE id=1", [], |row| row.get(0))
            .map_err(db_err)
    }
}

fn start_wait(replaced: bool) -> Duration {
    if replaced { LATEST_START } else { START_WAIT }
}

fn never_began(wait: Duration, replaced: bool) -> io::Error {
    let why = format!(
        "Ruca's background program did not start within {} seconds, so nothing was run. {}",
        wait.as_secs(),
        try_again(replaced)
    );
    io::Error::new(io::ErrorKind::TimedOut, why)
}

fn ended_early(replaced: bool) -> io::Error {
    io::Error::other(format!(
        "Ruca's background program ended before it could start this. {}",
        try_again(replaced)
    ))
}

fn try_again(replaced: bool) -> String {
    if replaced {
        // The new program may not know how this one asks.
        return ruca_workspace::program::update_to("try again.");
    }
    "Try again. If that does not help, restart Ruca.".to_owned()
}

/// Lets a worker outlive the process, terminal or window that starts it.
fn detach(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

pub fn run_worker_if_requested() -> bool {
    chat::run_turn_if_requested()
        || chat::schedule::precheck::run_if_requested()
        || chat::bots::own_tools::launch::run_if_requested()
        || run_pty_worker_if_requested()
}

/// The paired host can be its own detached PTY worker without exposing chat runner entry points.
pub fn run_pty_worker_if_requested() -> bool {
    if env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(WORKER)) {
        return false;
    }
    let result = (|| -> io::Result<()> {
        let mut boot = Vec::new();
        io::stdin()
            .lock()
            .take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut boot)?;
        if boot.len() > 8 * 1024 * 1024 {
            return Err(invalid("session start request too large"));
        }
        let boot: Bootstrap = serde_json::from_slice(&boot)?;
        let session = Store::at(Path::new(&boot.profile))?.open(boot.id)?;
        worker::run(session, &boot)
    })();
    if let Err(e) = result {
        eprintln!("ruca-session worker: {e}");
    }
    true
}

/// Tells the agents that know Ruca for no terminal with pictures that it is one, as Orca does.
/// What the user set for them stays.
fn show_pictures(command: &mut Command, argv: &[OsString]) {
    let agent = ruca_terminal::agents::program(argv).and_then(ruca_terminal::agents::agent_id);
    // Every terminal, for one that is typed into a shell. The other name would mean more to others.
    let claude = Some(("CLAUDE_CODE_FORCE_TERMINAL_IMAGES", "1"));
    let codex = (agent == Some("codex")).then_some(("KITTY_WINDOW_ID", "0"));
    for (name, value) in claude.into_iter().chain(codex) {
        let chosen = command.get_envs().any(|(key, _)| key == name) || env::var_os(name).is_some();
        if !chosen {
            command.env(name, value);
        }
    }
}

/// Text for history viewers, without live-terminal control sequences.
pub fn plain_transcript(bytes: &[u8]) -> String {
    let stripped = strip_ansi_escapes::strip(ruca_terminal::normalize_osc_terminators(bytes));
    String::from_utf8_lossy(&stripped)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}
