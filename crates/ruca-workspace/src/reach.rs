//! Whether the disk of a folder answers. On a share that is gone a call can stay in the kernel for
//! as long as it likes, where nothing ends the thread or the process that made it. So a folder is
//! asked by a thread of its own first, and there is a limit to how many of either are left behind.
use crate::{git, index::remote::GRACE};
use std::{
    cell::Cell,
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, ErrorKind, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    sync::{Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

/// A disk that sleeps can take a quarter of a minute to wake up.
const ANSWER: Duration = Duration::from_secs(20);
/// A large repository on a slow disk can need a while.
const LISTING: Duration = Duration::from_secs(60);
/// How many threads [`ask_again`] lets wait for one folder, unless the last one is this old.
const PROBES: usize = 4;
const MINUTE: Duration = Duration::from_secs(60);
/// How long [`real`] and [`within`] do not ask again.
const FRESH: Duration = Duration::from_secs(5);
/// How long [`real`] waits for a newer answer than the one it has: a disk that is well needs less.
const GLANCE: Duration = Duration::from_millis(if cfg!(test) { 60_000 } else { 100 });

#[derive(Default)]
struct Folder {
    /// How often it has answered.
    answers: u64,
    probes: usize,
    /// When the last probe began, if nothing was answered since.
    asking: Option<Instant>,
    /// Somebody waited in vain since it answered the last time.
    silent: bool,
    /// Where its path led when it answered the last time, and when that was.
    real: Option<(PathBuf, Instant)>,
}

/// Whether what began at `began` can be taken for lost, with `left` such behind. What hangs since
/// before a disk was connected again may never end, though the disk answers now. Each wait is twice
/// as long as the one before, so that not even a day leaves more than about ten behind.
fn lost(began: Instant, left: usize) -> bool {
    began.elapsed() >= MINUTE * (1 << left.min(16))
}

static ASKED: Mutex<BTreeMap<PathBuf, Folder>> = Mutex::new(BTreeMap::new());
static TOLD: Condvar = Condvar::new();
/// Those that did not end when they were killed, by the folder they were asked about, and since
/// when, unless it was asked for again.
static STUCK: Mutex<Vec<(PathBuf, Option<Instant>, Child)>> = Mutex::new(Vec::new());
/// How long Git took the last time for what is slow, by its arguments, which name the folder.
static SLOW: Mutex<BTreeMap<Vec<OsString>, Duration>> = Mutex::new(BTreeMap::new());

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
        let real = at.canonicalize().ok();
        let _ = fs::read_dir(&at).map(|mut rows| rows.next().is_some());
        // The names in a folder can come from memory.
        for file in [".git", ".git/HEAD"] {
            let _ = File::open(at.join(file)).and_then(|mut file| file.read(&mut [0]));
        }
        let mut asked = held(&ASKED);
        if let Some(folder) = asked.get_mut(&at) {
            folder.answers += 1;
            folder.probes -= 1;
            folder.asking = None;
            folder.silent = false;
            folder.real = real.map(|real| (real, Instant::now()));
        }
        TOLD.notify_all();
    })?;
    folder.probes += 1;
    folder.asking = Some(Instant::now());
    Ok(())
}

/// Fails with [`ErrorKind::TimedOut`] while the disk with the folder at `path` does not answer, for
/// a thread that is quick at once if that is known. Whether there is such a folder is not said.
pub fn answers(path: &Path) -> io::Result<()> {
    let quick = QUICK.get();
    let limit = quick.map_or(ANSWER, |quick| quick.min(ANSWER));
    let mut asked = held(&ASKED);
    let folder = asked.entry(path.to_owned()).or_default();
    if folder.asking.is_none_or(|at| lost(at, folder.probes)) {
        probe(path, folder)?;
    }
    if folder.silent && quick.is_some() {
        return Err(no_answer(path));
    }
    let before = folder.answers;
    let silent = |asked: &mut BTreeMap<PathBuf, Folder>| {
        (asked.get(path)).is_some_and(|folder| folder.answers == before)
    };
    let (mut asked, waited) = TOLD
        .wait_timeout_while(asked, limit, silent)
        .unwrap_or_else(PoisonError::into_inner);
    if waited.timed_out() {
        if let Some(folder) = asked.get_mut(path) {
            folder.silent = true;
        }
        return Err(no_answer(path));
    }
    Ok(())
}

/// Whether the disk with the folder at `path` is known not to answer. Asks nothing.
pub fn silent(path: &Path) -> bool {
    held(&ASKED).get(path).is_some_and(|folder| folder.silent)
}

/// The same for what is asked in one frame after the other: one that answered shortly before is
/// not asked again.
pub fn answered(path: &Path) -> io::Result<()> {
    let lately = held(&ASKED).get(path).is_some_and(|folder| {
        let last = folder.real.as_ref();
        !folder.silent && last.is_some_and(|(_, at)| at.elapsed() < FRESH)
    });
    if lately { Ok(()) } else { answers(path) }
}

/// Where the folder at `path` really is. A thread that is quick is told what is known if the disk
/// does not say it at once, and so still knows it while that does not answer.
pub fn real(path: &Path) -> io::Result<PathBuf> {
    if QUICK.get().is_some() {
        let mut asked = held(&ASKED);
        if let Some(folder) = asked.get_mut(path)
            && let Some(at) = folder.real.as_ref().map(|(_, at)| *at)
        {
            if at.elapsed() >= FRESH && folder.asking.is_none_or(|at| lost(at, folder.probes)) {
                probe(path, folder)?;
                let before = folder.answers;
                let waits = |asked: &mut BTreeMap<PathBuf, Folder>| {
                    (asked.get(path)).is_some_and(|folder| folder.answers == before)
                };
                let waited = TOLD.wait_timeout_while(asked, GLANCE, waits);
                asked = waited.unwrap_or_else(PoisonError::into_inner).0;
            }
            // None if it answered that there is no such folder now.
            let now = asked.get(path).and_then(|folder| folder.real.as_ref());
            if let Some((now, _)) = now {
                return Ok(now.clone());
            }
        }
    }
    answers(path)?;
    path.canonicalize()
}

/// What `work` gives, which can take long on the disk with the folder at `path`. For a thread that
/// is quick another one does it, and the disk is only asked before if it has not answered shortly
/// before. It fails as [`answers`] when that takes too long, but the work goes on, and can still be
/// done later.
pub fn within<T: Send + 'static>(
    path: &Path,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    let Some(limit) = QUICK.get() else {
        return Ok(work());
    };
    answered(path)?;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new().spawn(move || {
        let _ = tx.send(work());
    })?;
    rx.recv_timeout(limit).map_err(|e| {
        if e == mpsc::RecvTimeoutError::Disconnected {
            return io::Error::other("The background task stopped unexpectedly.");
        }
        // What comes next does not wait as long again, unless only this was slow.
        let mut asked = held(&ASKED);
        let folder = asked.entry(path.to_owned()).or_default();
        folder.silent = folder.asking.is_some() || probe(path, folder).is_ok();
        no_answer(path)
    })
}

/// Whether something is at `path`, or the error of [`answers`].
pub fn there(path: &Path) -> io::Result<bool> {
    answers(path)?;
    path.try_exists()
}

/// Asks once more beside what still waits, at once and not only when that counts as lost. For a
/// click of the user.
pub fn ask_again(path: &Path) -> io::Result<()> {
    let old = |began: &Option<Instant>| began.is_none_or(|at| at.elapsed() >= MINUTE);
    for (_, began, _) in held(&STUCK).iter_mut().filter(|(of, ..)| of == path) {
        if old(began) {
            *began = None;
        }
    }
    match held(&ASKED).get_mut(path) {
        Some(folder) if folder.probes < PROBES || old(&folder.asking) => probe(path, folder),
        _ => Ok(()),
    }
}

/// What was read of one of several projects. Where a disk did not answer, `silent` keeps that:
/// what is not found elsewhere can be there.
pub fn known<T>(read: io::Result<T>, silent: &mut Option<io::Error>) -> Option<T> {
    read.map_err(|e| {
        if e.kind() == ErrorKind::TimedOut {
            silent.get_or_insert(e);
        }
    })
    .ok()
}

/// The error of [`answers`].
pub fn no_answer(path: &Path) -> io::Error {
    let why = format!("The disk of {} does not answer.", path.display());
    io::Error::new(ErrorKind::TimedOut, why)
}

/// What a Git says that is asked about the folder at `path`, for a list of its worktrees. One that
/// took long the last time and answered gets twice that, also from a thread that is quick.
pub(crate) fn output(path: &Path, command: &mut Command) -> io::Result<Output> {
    let slow = || {
        let why = format!(
            "Git took too long at {}. That folder or one of its worktrees can be on a disk that does not answer.",
            path.display()
        );
        io::Error::new(ErrorKind::TimedOut, why)
    };
    let mut stuck = held(&STUCK);
    stuck.retain_mut(|(_, _, child)| matches!(child.try_wait(), Ok(None)));
    let left = stuck.iter().filter(|(of, ..)| of == path);
    let left: Vec<_> = left.map(|(_, began, _)| *began).collect();
    drop(stuck);
    if (left.iter().flatten().max()).is_some_and(|at| !lost(*at, left.len())) {
        return Err(slow());
    }
    let asked: Vec<_> = command.get_args().map(OsStr::to_owned).collect();
    let (limit, grace) = match QUICK.get() {
        Some(quick) => {
            let last = held(&SLOW).get(&asked).copied().unwrap_or_default();
            (quick.max(2 * last).min(LISTING), GRACE / 10)
        }
        None => (LISTING, GRACE),
    };
    let began = Instant::now();
    match git::finish(command, limit, grace)? {
        Ok(output) => {
            let took = began.elapsed();
            let mut slow = held(&SLOW);
            if took > Duration::from_secs(1) {
                slow.insert(asked, took);
            } else {
                slow.remove(&asked);
            }
            Ok(output)
        }
        Err(child) => {
            held(&STUCK).push((path.to_owned(), Some(Instant::now()), child));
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
