//! The file the chats are kept in: what is said when it cannot be used, the copy that is kept before
//! its form changes, and how a damaged one is set aside.
use super::*;
use crate::terminal_recovery::entry_id;
use ruca_workspace::file_snapshots;
use rusqlite::{
    ErrorCode,
    config::DbConfig,
    ffi,
    types::{ToSqlOutput, ValueRef},
};
use std::sync::atomic::AtomicU64;

/// The chats as they were before a change of their form.
const COPY: &str = "chats.before-update.sqlite3";
/// How long that copy stays: it still has what was deleted since.
const COPY_KEPT: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// A copy on its way.
const PARTIAL: &str = "chats.copying.sqlite3";
/// Who prepares the file or sets it aside locks this. It is empty until there are chats.
const GATE: &str = "chat-schema.lock";
/// How long another connection may be in the way.
const WAIT: Duration = Duration::from_secs(3);

/// What every message of a [`ChatTrouble`] begins with.
pub const CHATS_UNUSABLE: &str = "Ruca cannot open its chats";

/// Why the chats cannot be used. A file that is only busy has no trouble.
#[derive(Clone, Debug)]
pub struct ChatTrouble {
    pub path: PathBuf,
    /// What is wrong, and what to do where Ruca cannot help.
    pub reason: String,
    /// Only such a file may be set aside. One of a newer Ruca, or one the system does not let
    /// Ruca open, says nothing about its content.
    pub damaged: bool,
}

impl std::fmt::Display for ChatTrouble {
    /// For a command line and a host, which can only point to the app.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (path, reason) = (self.path.display(), &self.reason);
        write!(f, "{CHATS_UNUSABLE}, {path}. {reason}")?;
        if self.damaged {
            f.write_str(
                " Ruca's window offers to set the file aside and begin with an empty one.",
            )?;
        }
        Ok(())
    }
}
impl std::error::Error for ChatTrouble {}

static MET: AtomicU64 = AtomicU64::new(0);

/// How often this process met chats that it cannot use, of any profile and also where the error
/// went unseen. A window that sees it grow asks [`Store::chat_trouble`].
pub fn chat_troubles_met() -> u64 {
    MET.load(Ordering::Relaxed)
}

fn refused(trouble: ChatTrouble) -> io::Error {
    MET.fetch_add(1, Ordering::Relaxed);
    io::Error::other(trouble)
}

fn trouble(reason: String, damaged: bool) -> io::Error {
    // `named` gives the whole path where it is known.
    refused(ChatTrouble {
        path: DATABASE.into(),
        reason,
        damaged,
    })
}

fn damaged(detail: &str) -> io::Error {
    trouble(format!("The file is damaged: {detail}."), true)
}

pub(super) fn newer() -> io::Error {
    let way = ruca_workspace::program::update_to("open it.");
    trouble(format!("A newer version of Ruca saved it. {way}"), false)
}

/// Refuses chats of a newer Ruca, and leaves them as they are.
pub(super) fn refuse_newer(db: &Connection, version: i64) -> io::Result<()> {
    if version <= CHAT_SCHEMA_VERSION {
        return Ok(());
    }
    // Closing would write what is still in their log into the file.
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(crate::db_err)?;
    Err(newer())
}

/// Takes the place of the crate's own here, as it says in words that the chats are damaged. The
/// text index has an error of its own, and so has an index that lacks a row: the chats are there.
pub(super) fn db_err(e: rusqlite::Error) -> io::Error {
    let index = e.sqlite_error().is_some_and(|e| {
        matches!(
            e.extended_code,
            ffi::SQLITE_CORRUPT_VTAB | ffi::SQLITE_CORRUPT_INDEX
        )
    });
    match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) if !index => {
            damaged(&e.to_string())
        }
        _ => crate::db_err(e),
    }
}

fn code(error: &io::Error) -> Option<ErrorCode> {
    let sqlite = error.get_ref()?.downcast_ref::<rusqlite::Error>()?;
    sqlite.sqlite_error_code()
}

/// Whether the file was renamed or replaced since `db` opened it. Never on Windows, where the
/// system refuses that.
fn moved(db: &Connection) -> bool {
    let mut moved: std::ffi::c_int = 0;
    // SAFETY: the handle lives as long as `db`, and this request writes one int.
    unsafe {
        ffi::sqlite3_file_control(
            db.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_HAS_MOVED,
            (&raw mut moved).cast(),
        );
    }
    moved != 0
}

/// SQLite's own object for the file, which lives as long as `db`. Opening the file once more could
/// cost this process its locks: the system drops them when any descriptor of it is closed.
fn file(db: &Connection) -> Option<(*mut ffi::sqlite3_file, &ffi::sqlite3_io_methods)> {
    let mut file: *mut ffi::sqlite3_file = std::ptr::null_mut();
    // SAFETY: the handle lives as long as `db`, and this request writes one pointer. The object has
    // no methods when it is not open.
    unsafe {
        ffi::sqlite3_file_control(
            db.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            (&raw mut file).cast(),
        );
        Some((file, file.as_ref()?.pMethods.as_ref()?))
    }
}

/// Whether the beginning of the file says that a newer Ruca saved it. SQLite would make a log to
/// find that out.
fn begins_newer(db: &Connection) -> bool {
    let mut start = [0_u8; 64];
    let read = file(db).and_then(|(file, methods)| {
        let read = methods.xRead?;
        // SAFETY: SQLite writes at most as many bytes as it is told, from the start of the file.
        Some(unsafe { read(file, start.as_mut_ptr().cast(), start.len() as _, 0) })
    });
    read == Some(ffi::SQLITE_OK)
        && start.starts_with(b"SQLite format 3\0")
        && i64::from(i32::from_be_bytes([
            start[60], start[61], start[62], start[63],
        ])) > CHAT_SCHEMA_VERSION
}

/// Takes one of SQLite's own locks on the file, which `db` keeps until it closes, and tells whether
/// nobody was in the way for as long as `wait`. With a write-ahead log, every connection has a shared
/// one from its first read until it closes, also in an earlier Ruca, so an exclusive one is only to
/// be had alone. Without one, as on some network disks, SQLite refuses to write to a file that was
/// moved. A statement could not take the lock of a damaged file: SQLite reads the content first.
fn lock(db: &Connection, level: std::ffi::c_int, wait: Duration) -> io::Result<bool> {
    let until = Instant::now() + wait;
    loop {
        let taken = file(db).and_then(|(file, methods)| {
            let lock = methods.xLock?;
            // SAFETY: the object is open, and a shared lock is asked for before an exclusive one.
            Some(unsafe { lock(file, level) })
        });
        let result = taken.unwrap_or(ffi::SQLITE_CANTOPEN);
        match result & 0xff {
            ffi::SQLITE_OK => return Ok(true),
            ffi::SQLITE_BUSY if Instant::now() < until => thread::sleep(Duration::from_millis(5)),
            ffi::SQLITE_BUSY => return Ok(false),
            _ => {
                let error = rusqlite::Error::SqliteFailure(ffi::Error::new(result), None);
                return Err(crate::db_err(error));
            }
        }
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

/// Why no copy can be made, when the disk has too little room for one of `size` bytes.
fn no_room(size: u64, free: u64, folder: &Path) -> Option<String> {
    (free < size).then(|| {
        format!(
            "The copy needs {} in {}, and {} are free. Free some space, then try again.",
            megabytes(size),
            folder.display(),
            megabytes(free)
        )
    })
}

/// `db`, if the file is still in its place and in the form of this version.
fn kept_current(db: Connection, wait: Duration) -> io::Result<Option<Connection>> {
    // From here on nobody can set it aside. That may have happened since it was opened.
    if !lock(&db, ffi::SQLITE_LOCK_SHARED, wait)? || moved(&db) {
        return Ok(None);
    }
    if begins_newer(&db) {
        return Err(newer());
    }
    let current = current_wal_schema(&db)? && schedule::has_added(&db)?;
    Ok(current.then_some(db))
}

impl Store {
    pub fn chats(&self) -> io::Result<Chats> {
        // Who is in the way for a moment is waited for behind the gate.
        let opened = self
            .current_chats(Duration::ZERO)
            .and_then(|db| db.map_or_else(|| self.prepared_chats(), Ok));
        let db = opened.map_err(|e| self.named(e))?;
        if fs::metadata(self.root.join(GATE)).map_or(true, |gate| gate.len() == 0) {
            // Without this mark a file that is lost later could pass for one that never was.
            let _ = self.chat_gate().and_then(|gate| gate.set_len(1));
        }
        Ok(Chats {
            db,
            store: self.clone(),
            scheduler_run: Default::default(),
            before_terminal: None,
            observe_pressure: false,
            attended: false,
            draft: vec![],
        })
    }

    fn chat_file(&self, end: &str) -> PathBuf {
        self.root.join(format!("{DATABASE}{end}"))
    }

    fn chat_file_size(&self, end: &str) -> u64 {
        fs::metadata(self.chat_file(end)).map_or(0, |meta| meta.len())
    }

    /// Whether chats were kept here once. Then one does not begin anew without a word when their file
    /// is gone or empty: what else belongs to them would be tidied away.
    fn had_chats(&self) -> bool {
        let size = |name| fs::metadata(self.root.join(name)).map_or(0, |meta| meta.len());
        size(GATE) > 0
            || self.chat_file_size("-wal") > 0
            || self.root.join(files::DIRECTORY).exists()
            || self.root.join(COPY).exists()
    }

    /// Looking must not make a file.
    fn never_had_chats(&self) -> bool {
        !self.chat_file("").exists() && !self.had_chats()
    }

    /// `error` with the whole path, also when it is the system that does not let SQLite open or
    /// write the file.
    fn named(&self, error: io::Error) -> io::Error {
        use ErrorCode::{CannotOpen, PermissionDenied, ReadOnly};
        let path = self.chat_file("");
        if error.raw_os_error().is_some()
            || matches!(code(&error), Some(CannotOpen | PermissionDenied | ReadOnly))
        {
            return refused(ChatTrouble {
                path,
                reason: format!(
                    "{error}. Check that the file and its folder belong to you and can be written."
                ),
                damaged: false,
            });
        }
        match error.downcast::<ChatTrouble>() {
            Ok(trouble) => io::Error::other(ChatTrouble { path, ..trouble }),
            Err(error) => error,
        }
    }

    /// A connection to chats that are there in the form of this version. Without one,
    /// [`Self::prepared_chats`] has to see to them first.
    fn current_chats(&self, wait: Duration) -> io::Result<Option<Connection>> {
        // SQLite takes an empty file for a new database.
        if self.chat_file_size("") == 0 {
            return Ok(None);
        }
        match connect(&self.chat_file(""), false) {
            // It may have been set aside since the look above. Behind the gate that is certain.
            Err(e) if code(&e) == Some(ErrorCode::CannotOpen) => Ok(None),
            db => kept_current(db?, wait),
        }
    }

    fn prepared_chats(&self) -> io::Result<Connection> {
        // A second first-time opener must wait outside SQLite while the first migrates, and
        // everybody while a damaged file is set aside.
        let gate = self.chat_gate()?;
        gate.lock()?;
        if let Some(db) = self.current_chats(WAIT)? {
            return Ok(db);
        }
        let path = self.chat_file("");
        // An empty one of a new profile is from an opener that got no further.
        if self.chat_file_size("") == 0 && self.had_chats() {
            let is = if path.exists() { "empty" } else { "gone" };
            return Err(trouble(
                format!(
                    "The file is {is}, though Ruca kept chats in it. If you moved it, or are \
                     restoring it, put it back and check again."
                ),
                true,
            ));
        }
        let mut db = connect(&path, true)?;
        let (version, used) = patiently(|| {
            let version = db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?;
            let used = "SELECT EXISTS(SELECT 1 FROM sqlite_master)";
            Ok((version, db.query_row(used, [], |r| r.get::<_, bool>(0))?))
        })?;
        refuse_newer(&db, version)?;
        // Where the disk has no write-ahead log, everybody comes by here each time.
        if used && (version != CHAT_SCHEMA_VERSION || !schedule::has_added(&db)?) {
            self.keep_chat_copy(&db)?;
        }
        prepare_chat_database(&mut db)?;
        schedule::added_schema(&db)?;
        Ok(db)
    }

    fn chat_gate(&self) -> io::Result<fs::File> {
        private::ownership_file(&self.root.join(GATE), true)
    }

    /// Keeps the chats as they are before their form changes, in the place of the copy before.
    /// Without it nothing changes and the chats stay closed: the change cannot be taken back, a
    /// full disk is where it is most likely to be needed, and until then the version of Ruca
    /// from before still opens the file. One that failed is only tried again when that is asked for:
    /// a window looks at its chats all the time, and would stand still while it is made.
    fn keep_chat_copy(&self, db: &Connection) -> io::Result<()> {
        let failed = || self.uncopied.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(trouble) = &*failed() {
            return Err(refused(trouble.clone()));
        }
        // One that was cut short may be what fills the disk.
        let _ = fs::remove_file(self.root.join(PARTIAL));
        let size = self.chat_file_size("") + self.chat_file_size("-wal");
        let free = ruca_workspace::diagnostics::disk_space_at(&self.root).map(|d| d.available);
        let error = match free.and_then(|free| no_room(size, free, &self.root)) {
            Some(why) => io::Error::other(why),
            None => match self.copy_chats(db) {
                Ok(()) => return Ok(()),
                Err(e) if code(&e) == Some(ErrorCode::DatabaseBusy) => return Err(e),
                Err(e) if code(&e) == Some(ErrorCode::DiskFull) => io::Error::other(format!(
                    "The disk filled up. Free {}, then try again.",
                    megabytes(size)
                )),
                Err(e) => e,
            },
        };
        let error = match error.downcast::<ChatTrouble>() {
            Ok(trouble) => trouble,
            Err(error) => ChatTrouble {
                path: self.chat_file(""),
                reason: format!(
                    "This version stores chats in another form, and keeps a copy of the file \
                     before it changes it. That failed, so nothing was changed. {error}"
                ),
                damaged: false,
            },
        };
        *failed() = Some(error.clone());
        Err(refused(error))
    }

    fn copy_chats(&self, db: &Connection) -> io::Result<()> {
        let partial = self.root.join(PARTIAL);
        let name = ToSqlOutput::Borrowed(ValueRef::Text(partial.as_os_str().as_encoded_bytes()));
        let made = (|| {
            // SQLite fills an empty file, which only this user can read.
            let file = private::ownership_file(&partial, true)?;
            file.set_len(0)?;
            db.execute("VACUUM INTO ?", [name]).map_err(db_err)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&partial, self.root.join(COPY))
        })();
        if made.is_err() {
            let _ = fs::remove_file(&partial);
        }
        made
    }

    /// Deletes the copy from before a change of the form once it is old and the chats are whole. All
    /// that it has beyond them was deleted since, or changed.
    pub fn tidy_chat_copy(&self) -> io::Result<()> {
        let copy = self.root.join(COPY);
        let old = || {
            let made = fs::metadata(&copy).and_then(|meta| meta.modified());
            made.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > COPY_KEPT))
        };
        if !old() {
            return Ok(());
        }
        self.chats()?.check().map_err(|e| self.named(e))?;
        // A newer Ruca may have made another one meanwhile, which it does behind the gate.
        let gate = self.chat_gate()?;
        gate.lock()?;
        if old() {
            fs::remove_file(&copy)?;
        }
        Ok(())
    }

    /// Whether [`Self::update_chats`] has something to do, which takes a while when there are many.
    pub fn chats_outdated(&self) -> bool {
        !self.never_had_chats()
            && self
                .current_chats(Duration::ZERO)
                .map_err(|e| self.named(e))
                .is_ok_and(|current| current.is_none())
    }

    fn forget_failed_copy(&self) {
        *self.uncopied.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Brings the chats to the form of this version, and tells what keeps them from being used. An
    /// error says that it cannot be told now, as somebody else is at them.
    pub fn update_chats(&self) -> io::Result<Option<ChatTrouble>> {
        self.forget_failed_copy();
        match self.chats() {
            Ok(_) => Ok(None),
            Err(e) => e.downcast().map(Some),
        }
    }

    /// [`Self::update_chats`] with a look at the whole file.
    pub fn chat_trouble(&self) -> io::Result<Option<ChatTrouble>> {
        self.forget_failed_copy();
        self.chat_trouble_still()
    }

    /// [`Self::chat_trouble`] for a look that nobody asked for, as [`chat_troubles_met`] grew or
    /// some time went by. It does not begin a copy again that failed: the window would stand still.
    pub fn chat_trouble_still(&self) -> io::Result<Option<ChatTrouble>> {
        if self.never_had_chats() {
            return Ok(None);
        }
        match self.chats().and_then(|chats| chats.check()) {
            Ok(()) => Ok(None),
            Err(e) => self.named(e).downcast().map(Some),
        }
    }

    /// Gives a damaged file and what belongs to it a name with the time, so that the next opener
    /// begins a new one, and returns that of the file, also if it was gone. Nothing happens while
    /// anybody else has it open: that program would go on writing to the old one.
    pub fn set_chats_aside(&self) -> io::Result<PathBuf> {
        let changed = || {
            io::Error::other(
                "The chats can be opened again or changed meanwhile. Nothing was moved.",
            )
        };
        let path = self.chat_file("");
        let shown = entry_id(&path).ok();
        if !self.chat_trouble()?.is_some_and(|trouble| trouble.damaged) {
            return Err(changed());
        }
        let gate = self.chat_gate()?;
        gate.lock()?;
        let db = match shown {
            None if !path.exists() => None,
            _ => Some(connect(&path, false)?),
        };
        if let Some(db) = &db
            && !(lock(db, ffi::SQLITE_LOCK_SHARED, WAIT)?
                && lock(db, ffi::SQLITE_LOCK_EXCLUSIVE, WAIT)?)
        {
            return Err(in_use());
        }
        if entry_id(&path).ok() != shown {
            return Err(changed());
        }
        let stamp = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S");
        let aside = |end: &str| self.root.join(format!("chats.damaged-{stamp}{end}"));
        let kept = aside(".sqlite3");
        // The copy may now be the last that can be read, and the next change would replace it.
        let copy = (self.root.join(COPY), aside(".before-update.sqlite3"));
        // What no chat in the new file has would be tidied away: attached files, and the files of
        // workspaces as they were before each message.
        let files = (self.root.join(files::DIRECTORY), aside(".files"));
        let profile = self.root.parent().unwrap();
        let snapshots = file_snapshots::FOLDER;
        let snapshots = (
            profile.join(snapshots),
            profile.join(format!("{snapshots}.damaged-{stamp}")),
        );
        let [log, index, journal] = ["-wal", "-shm", "-journal"]
            .map(|end| (self.chat_file(end), aside(&format!(".sqlite3{end}"))));
        let main = (path, kept.clone());
        let moves = if cfg!(windows) {
            // An open file cannot be renamed there, not even by who opened it. If it goes, nobody
            // else has it, and nobody opens a new one before the gate is released.
            drop(db);
            [main, log, index, journal, copy, files, snapshots]
        } else {
            // Last, as an earlier Ruca does not know the gate: without the file it would begin a
            // new one, and SQLite would delete the log.
            [copy, files, snapshots, log, index, journal, main]
        };
        if let Some((_, taken)) = moves.iter().find(|(_, to)| to.symlink_metadata().is_ok()) {
            return Err(io::Error::other(format!(
                "{} is there already. Try again in a moment.",
                taken.display()
            )));
        }
        // If Ruca is ended between two of them, the next opener misses the file.
        gate.set_len(1)?;
        rename_all(&moves)?;
        gate.set_len(0)?;
        Ok(kept)
    }
}

fn in_use() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "Another Ruca program still has the file open: a chat that is at work, another window, a \
         ruca-host or a command in a terminal. End it, then try again. Nothing was moved.",
    )
}

/// Renames all that are there, or none. On Windows it waits for whoever has one open.
fn rename_all(moves: &[(PathBuf, PathBuf)]) -> io::Result<()> {
    let until = Instant::now() + WAIT;
    // ERROR_SHARING_VIOLATION
    let open = |e: &io::Error| cfg!(windows) && e.raw_os_error() == Some(32);
    let mut done = Vec::new();
    for (from, to) in moves {
        let renamed = loop {
            match fs::rename(from, to) {
                Err(e) if open(&e) && Instant::now() < until => {
                    thread::sleep(Duration::from_millis(50))
                }
                renamed => break renamed,
            }
        };
        match renamed {
            Ok(()) => done.push((from, to)),
            Err(e) if e.kind() == io::ErrorKind::NotFound && !from.exists() => {}
            Err(e) => {
                for (from, to) in done.into_iter().rev() {
                    fs::rename(to, from).map_err(|e| {
                        io::Error::new(
                            e.kind(),
                            format!("Rename {} back to {}: {e}", to.display(), from.display()),
                        )
                    })?;
                }
                return Err(if open(&e) {
                    in_use()
                } else {
                    io::Error::new(e.kind(), format!("{e}. Nothing was moved."))
                });
            }
        }
    }
    Ok(())
}

/// What makes a page unreadable, in a line of SQLite's check. One that nothing uses only takes room.
fn fault(said: &str) -> io::Result<Option<&str>> {
    let Some(faults) = said.strip_prefix("*** in database main ***") else {
        return Ok(None);
    };
    // SQLite puts it like that when the system did not give it the page.
    let unread = |line: &str| {
        line.contains("failed to get page ") || line.contains("unable to get the page. error code=")
    };
    if faults.lines().any(unread) {
        return Err(io::Error::other(
            "The disk did not give Ruca all of the file, so it cannot be told whether it is damaged. \
             Check the disk, then try again.",
        ));
    }
    let mut faults = faults
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    Ok(faults.find(|line| !line.ends_with(": never used")))
}

impl Chats {
    /// Reads every page. Only what makes a page unreadable counts: the text index is made anew
    /// from the chats, and a value that breaks a rule can still be read.
    fn check(&self) -> io::Result<()> {
        let mut query = self.db.prepare("PRAGMA quick_check(20)").map_err(db_err)?;
        let mut rows = query.query([]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let said: String = row.get(0).map_err(db_err)?;
            if let Some(fault) = fault(&said)? {
                return Err(damaged(fault));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
