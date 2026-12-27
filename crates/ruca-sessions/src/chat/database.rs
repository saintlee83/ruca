//! The file the chats are kept in: what is said when it cannot be used, the copy that is kept before
//! its form changes, and how a damaged one is set aside.
use super::*;
use crate::terminal_recovery::entry_id;
use rusqlite::{
    ErrorCode, ffi,
    types::{ToSqlOutput, ValueRef},
};
use std::sync::atomic::AtomicU64;

/// The chats as they were before a change of their form.
const COPY: &str = "chats.before-update.sqlite3";
/// A copy on its way. One that was cut short is written over by the next.
const PARTIAL: &str = "chats.copying.sqlite3";
/// How long a copy that failed is not tried again: a window asks for its chats every few seconds.
const PAUSE: Duration = Duration::from_secs(60);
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
    let reason = "A newer version of Ruca saved it. Update Ruca to open it.";
    trouble(reason.into(), false)
}

/// Takes the place of the crate's own here, as it says in words that the chats are damaged. The
/// text index has an error of its own, which says nothing about them.
pub(super) fn db_err(e: rusqlite::Error) -> io::Error {
    let index = e
        .sqlite_error()
        .is_some_and(|e| e.extended_code == ffi::SQLITE_CORRUPT_VTAB);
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

/// Takes one of SQLite's own locks on the file, which `db` keeps until it closes, and tells whether
/// nobody was in the way for as long as `wait`. With a write-ahead log, every connection has a shared
/// one from its first read until it closes, also in an earlier Ruca, so an exclusive one is only to
/// be had alone. A statement could not take that for a damaged file: SQLite reads the content first.
fn lock(db: &Connection, level: std::ffi::c_int, wait: Duration) -> io::Result<bool> {
    let until = Instant::now() + wait;
    loop {
        let mut file: *mut ffi::sqlite3_file = std::ptr::null_mut();
        // SAFETY: the handle lives as long as `db`. SQLite answers with its own object for the file,
        // which lives as long. It has no methods when it is not open.
        let result = unsafe {
            ffi::sqlite3_file_control(
                db.handle(),
                c"main".as_ptr(),
                ffi::SQLITE_FCNTL_FILE_POINTER,
                (&raw mut file).cast(),
            );
            let methods = file.as_ref().and_then(|file| file.pMethods.as_ref());
            let lock = methods.and_then(|methods| methods.xLock);
            lock.map_or(ffi::SQLITE_CANTOPEN, |lock| lock(file, level))
        };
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
    let current = current_wal_schema(&db)? && schedule::has_added(&db)?;
    Ok(current.then_some(db))
}

impl Store {
    pub fn chats(&self) -> io::Result<Chats> {
        // Who is in the way for a moment is waited for behind the gate.
        let opened = self
            .current_chats(Duration::ZERO)
            .and_then(|db| db.map_or_else(|| self.prepared_chats(), Ok));
        Ok(Chats {
            db: opened.map_err(|e| self.named(e))?,
            store: self.clone(),
            scheduler_run: Default::default(),
            before_terminal: None,
            observe_pressure: false,
            attended: false,
        })
    }

    fn chat_file(&self, end: &str) -> PathBuf {
        self.root.join(format!("{DATABASE}{end}"))
    }

    fn chat_file_size(&self, end: &str) -> u64 {
        fs::metadata(self.chat_file(end)).map_or(0, |meta| meta.len())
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
        if path.exists() && self.chat_file_size("") == 0 && self.chat_file_size("-wal") > 0 {
            // SQLite would begin a new database and delete the log of the old one.
            return Err(damaged("it is empty, but its log is not"));
        }
        let mut db = connect(&path, true)?;
        let (version, used) = patiently(|| {
            let version = db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?;
            let used = "SELECT EXISTS(SELECT 1 FROM sqlite_master)";
            Ok((version, db.query_row(used, [], |r| r.get::<_, bool>(0))?))
        })?;
        if version > CHAT_SCHEMA_VERSION {
            return Err(newer());
        }
        if used {
            self.keep_chat_copy(&db)?;
        }
        prepare_chat_database(&mut db)?;
        schedule::added_schema(&db)?;
        Ok(db)
    }

    fn chat_gate(&self) -> io::Result<fs::File> {
        private::ownership_file(&self.root.join("chat-schema.lock"), true)
    }

    /// Keeps the chats as they are before their form changes, in the place of the copy before.
    /// Without it nothing changes and the chats stay closed: the change cannot be taken back, a
    /// full disk is where it is most likely to be needed, and until then the version of Ruca
    /// from before still opens the file.
    fn keep_chat_copy(&self, db: &Connection) -> io::Result<()> {
        let failed = || self.uncopied.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, trouble)) = failed().as_ref().filter(|(at, _)| at.elapsed() < PAUSE) {
            return Err(refused(trouble.clone()));
        }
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
        *failed() = Some((Instant::now(), error.clone()));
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

    /// Whether [`Self::update_chats`] has something to do, which takes a while when there are many.
    pub fn chats_outdated(&self) -> bool {
        self.chat_file("").exists()
            && self
                .current_chats(Duration::ZERO)
                .map_err(|e| self.named(e))
                .is_ok_and(|current| current.is_none())
    }

    /// The chats, also when a copy of them failed a moment ago.
    fn chats_again(&self) -> io::Result<Chats> {
        *self.uncopied.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.chats()
    }

    /// Brings the chats to the form of this version, and tells what keeps them from being used. An
    /// error says that it cannot be told now, as somebody else is at them.
    pub fn update_chats(&self) -> io::Result<Option<ChatTrouble>> {
        match self.chats_again() {
            Ok(_) => Ok(None),
            Err(e) => e.downcast().map(Some),
        }
    }

    /// [`Self::update_chats`] with a look at the whole file, for who saw [`chat_troubles_met`]
    /// grow or was asked to look again.
    pub fn chat_trouble(&self) -> io::Result<Option<ChatTrouble>> {
        if !self.chat_file("").exists() {
            return Ok(None);
        }
        match self.chats_again().and_then(|chats| chats.check()) {
            Ok(()) => Ok(None),
            Err(e) => self.named(e).downcast().map(Some),
        }
    }

    /// Gives a damaged file and what belongs to it a name with the time, so that the next opener
    /// begins a new one, and returns where it is. Nothing happens while anybody else has it open:
    /// that program would go on writing to the old one.
    pub fn set_chats_aside(&self) -> io::Result<PathBuf> {
        let changed = || {
            io::Error::other(
                "The chats can be opened again or changed meanwhile. Nothing was moved.",
            )
        };
        let path = self.chat_file("");
        let shown = entry_id(&path)?;
        if !self.chat_trouble()?.is_some_and(|trouble| trouble.damaged) {
            return Err(changed());
        }
        let gate = self.chat_gate()?;
        gate.lock()?;
        let db = connect(&path, false)?;
        if !lock(&db, ffi::SQLITE_LOCK_SHARED, WAIT)?
            || !lock(&db, ffi::SQLITE_LOCK_EXCLUSIVE, WAIT)?
        {
            return Err(in_use());
        }
        if entry_id(&path)? != shown {
            return Err(changed());
        }
        let stamp = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S");
        let aside = |end: &str| self.root.join(format!("chats.damaged-{stamp}{end}"));
        let kept = aside(".sqlite3");
        if kept.try_exists()? {
            return Err(io::Error::other(format!(
                "{} is there already. Try again in a moment.",
                kept.display()
            )));
        }
        // The copy may now be the last that can be read, and the next change would replace it.
        let copy = (self.root.join(COPY), aside(".before-update.sqlite3"));
        // Attached files that no chat in the new file has would be tidied away.
        let files = (self.root.join(files::DIRECTORY), aside(".files"));
        let log = (self.chat_file("-wal"), aside(".sqlite3-wal"));
        let index = (self.chat_file("-shm"), aside(".sqlite3-shm"));
        let main = (path, kept.clone());
        let moves = if cfg!(windows) {
            // An open file cannot be renamed there, not even by who opened it. If it goes, nobody
            // else has it, and nobody opens a new one before the gate is released.
            drop(db);
            [main, log, index, copy, files]
        } else {
            // Last, as an earlier Ruca does not know the gate: without the file it would begin a
            // new one, and SQLite would delete the log.
            [copy, files, log, index, main]
        };
        rename_all(&moves).map(|()| kept)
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

impl Chats {
    /// Reads every page. Only what makes a page unreadable counts: the text index is made anew
    /// from the chats, and a value that breaks a rule can still be read.
    fn check(&self) -> io::Result<()> {
        let mut query = self.db.prepare("PRAGMA quick_check(20)").map_err(db_err)?;
        let mut rows = query.query([]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let said: String = row.get(0).map_err(db_err)?;
            if let Some(faults) = said.strip_prefix("*** in database main ***") {
                return Err(damaged(faults.trim().lines().next().unwrap_or_default()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
