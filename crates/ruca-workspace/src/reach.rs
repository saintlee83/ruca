//! Whether the disk of a folder answers. On a share that is gone a call can stay in the kernel for
//! as long as it likes, where nothing ends the thread or the process that made it. So a folder is
//! asked by a thread of its own first, and there is a limit to how many of either are left behind.
use crate::git;
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs::{self, File},
    io::{self, ErrorKind, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

/// A disk that sleeps can take a quarter of a minute to wake up.
const ANSWER: Duration = Duration::from_secs(20);
/// A large repository on a slow disk can need a while.
const LISTING: Duration = Duration::from_secs(60);
/// How many threads may wait for one folder. Only [`ask_again`] starts another beside one.
const PROBES: usize = 4;

#[derive(Default)]
struct Folder {
    /// How often it has answered.
    answers: u64,
    probes: usize,
    /// Whether one of the probes began after the last answer.
    asking: bool,
}

static ASKED: Mutex<BTreeMap<PathBuf, Folder>> = Mutex::new(BTreeMap::new());
static TOLD: Condvar = Condvar::new();
/// Those that did not end when they were killed, by the folder they were asked about.
static STUCK: Mutex<Vec<(PathBuf, Child)>> = Mutex::new(Vec::new());

thread_local! {
    static QUICK: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// From now on this thread waits for a disk, a listing or another Ruca for at most `limit`. For
/// the one that draws a window.
pub fn be_quick(limit: Duration) {
    QUICK.set(Some(limit));
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a thread that reads a little of the folder at `path`.
fn probe(path: &Path, folder: &mut Folder) -> io::Result<()> {
    let at = path.to_owned();
    thread::Builder::new().spawn(move || {
        let _ = fs::read_dir(&at).map(|mut rows| rows.next().is_some());
        // The names in a folder can come from memory.
        for file in [".git", ".git/HEAD"] {
            let _ = File::open(at.join(file)).and_then(|mut file| file.read(&mut [0]));
        }
        let mut asked = held(&ASKED);
        if let Some(folder) = asked.get_mut(&at) {
            folder.answers += 1;
            folder.probes -= 1;
            folder.asking = false;
            if folder.probes == 0 {
                asked.remove(&at);
            }
        }
        TOLD.notify_all();
    })?;
    folder.probes += 1;
    folder.asking = true;
    Ok(())
}

/// Fails with [`ErrorKind::TimedOut`] while the disk with the folder at `path` does not answer.
/// Whether there is such a folder is not said.
pub fn answers(path: &Path) -> io::Result<()> {
    let limit = QUICK.get().map_or(ANSWER, |quick| quick.min(ANSWER));
    let mut asked = held(&ASKED);
    let folder = asked.entry(path.to_owned()).or_default();
    if !folder.asking && folder.probes < PROBES {
        probe(path, folder)?;
    }
    let before = folder.answers;
    let silent = |asked: &mut BTreeMap<PathBuf, Folder>| {
        (asked.get(path)).is_some_and(|folder| folder.answers == before)
    };
    let (asked, waited) = TOLD
        .wait_timeout_while(asked, limit, silent)
        .unwrap_or_else(PoisonError::into_inner);
    drop(asked);
    if waited.timed_out() {
        return Err(no_answer(path));
    }
    Ok(())
}

/// Asks once more beside a probe that still waits. What has hung since before a disk was connected
/// again may never hear of it.
// shortcut: after four that never end, a folder counts as silent until Ruca starts again; count
// them by the disk's identity if anyone ever disconnects a disk that often.
pub fn ask_again(path: &Path) -> io::Result<()> {
    match held(&ASKED).get_mut(path) {
        Some(folder) if folder.probes < PROBES => probe(path, folder),
        _ => Ok(()),
    }
}

/// The error of [`answers`].
pub fn no_answer(path: &Path) -> io::Error {
    let why = format!("The disk of {} does not answer.", path.display());
    io::Error::new(ErrorKind::TimedOut, why)
}

/// What a Git says that is asked about the folder at `path`, for a list of its worktrees.
pub(crate) fn output(path: &Path, command: &mut Command) -> io::Result<Output> {
    let slow = || {
        let why = format!(
            "Git took too long at {}. That folder or one of its worktrees can be on a disk that does not answer.",
            path.display()
        );
        io::Error::new(ErrorKind::TimedOut, why)
    };
    let mut stuck = held(&STUCK);
    stuck.retain_mut(|(_, child)| matches!(child.try_wait(), Ok(None)));
    if stuck.iter().any(|(of, _)| of == path) {
        return Err(slow());
    }
    drop(stuck);
    let limit = QUICK.get().map_or(LISTING, |quick| quick.min(LISTING));
    match git::finish(command, limit)? {
        Ok(output) => Ok(output),
        Err(child) => {
            held(&STUCK).push((path.to_owned(), child));
            Err(slow())
        }
    }
}

/// Takes the lock of the project list alone, or `shared` with others that only read it.
pub(crate) fn lock_catalog(file: &File, shared: bool) -> io::Result<()> {
    let Some(limit) = QUICK.get() else {
        return if shared {
            file.lock_shared()
        } else {
            file.lock()
        };
    };
    crate::lock_within(file, shared, limit).map_err(|e| match e.kind() {
        ErrorKind::WouldBlock => io::Error::new(
            ErrorKind::WouldBlock,
            "The project list is being changed right now, maybe by another Ruca. Nothing was changed. Try again.",
        ),
        _ => e,
    })
}

#[cfg(all(test, unix))]
mod tests;
