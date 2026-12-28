//! A stop where a process group can be ended as a whole.
use super::{
    super::{activity, keep, paused},
    Doing, Stopped,
};
use crate::{comparison, git};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Child,
    time::{Duration, Instant},
};

/// How long the programs of a group have to clean up before they are killed. A hook can have put
/// changes aside that it brings back then.
const POLITE: Duration = Duration::from_secs(5);
/// How long is waited for what was killed.
const KILLED: Duration = Duration::from_secs(5);

/// Whether the child ended. It stays unreaped, which keeps its process group ID from being reused.
pub(in crate::index) fn ended(child: &Child) -> io::Result<bool> {
    // SAFETY: a siginfo_t is plain data, and zeroed "still running" reads as pid 0.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: info is a valid siginfo_t.
    unsafe {
        if libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags) != 0 {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::Interrupted => Ok(false),
                _ => Err(error),
            };
        }
        Ok(info.si_pid() != 0)
    }
}

/// Whether anything in the group still runs, but for a leader that waits to be reaped.
#[cfg(target_os = "linux")]
fn runs(group: i32) -> bool {
    let of_group = |entry: fs::DirEntry| {
        let stat = fs::read(entry.path().join("stat")).ok()?;
        // The name before it can hold anything.
        let end = stat.iter().rposition(|byte| *byte == b')')?;
        let mut fields = std::str::from_utf8(&stat[end + 1..])
            .ok()?
            .split_ascii_whitespace();
        let (state, of) = (fields.next()?, fields.nth(1)?);
        (!matches!(state, "Z" | "X") && of.parse() == Ok(group)).then_some(())
    };
    fs::read_dir("/proc").is_ok_and(|all| all.flatten().any(|entry| of_group(entry).is_some()))
}

#[cfg(not(target_os = "linux"))]
fn runs(group: i32) -> bool {
    // SAFETY: signal 0 only asks. It finds none that wait to be reaped.
    unsafe { libc::kill(-group, 0) == 0 }
}

/// Ends the group that `child` leads: asked first, then killed. Nothing else is touched, as the
/// child is reaped last and its number is taken until then. Whether all of it is gone.
pub(in crate::index) fn end(child: &mut Child) -> bool {
    let group = child.id() as i32;
    // SAFETY: the child is not reaped yet, so the group is still its own.
    let tell = |signal| unsafe { libc::kill(-group, signal) };
    let gone = |child: &Child, limit| {
        let deadline = Instant::now() + limit;
        loop {
            if ended(child).unwrap_or(true) && !runs(group) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    tell(libc::SIGTERM);
    // What is halted hears the first signal once it goes on.
    tell(libc::SIGCONT);
    let gone = gone(child, POLITE) || {
        tell(libc::SIGKILL);
        gone(child, KILLED)
    };
    let _ = child.try_wait();
    gone
}

/// Which file a lock is: another can come under the same name.
type Identity = (u64, u64, i64, i64);

struct Seen {
    head: String,
    /// The branch that is checked out, if any.
    on: String,
    under_way: &'static str,
    /// Files with changes, as Git lists them. Not looked for before a commit.
    changed: BTreeSet<Vec<u8>>,
    /// Git began something of its own on an index with nothing staged.
    clean: bool,
    stash: Option<(String, String)>,
}

fn ask(worktree: &Path, args: &[&str]) -> String {
    let out = comparison::command(worktree).args(args).output();
    let out = out.ok().filter(|out| out.status.success());
    let text = out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned());
    text.unwrap_or_default()
}

/// Whether Git says yes to a question that it answers by how it ends.
fn holds(worktree: &Path, args: &[&str]) -> bool {
    let out = comparison::command(worktree).args(args).output();
    out.is_ok_and(|out| out.status.success())
}

fn changed(worktree: &Path) -> io::Result<BTreeSet<Vec<u8>>> {
    let out = comparison::files_command(worktree)?
        .args(["status", "--porcelain", "-z", "--no-renames"])
        .arg("--ignore-submodules=all")
        .output()?;
    let out = git::checked(out)?;
    let rows = out.split(|byte| *byte == 0).filter(|row| row.len() > 3);
    Ok(rows.map(<[u8]>::to_vec).collect())
}

impl Seen {
    fn read(worktree: &Path, doing: Doing) -> io::Result<Self> {
        let changed = match doing {
            Doing::Commit(_) => BTreeSet::new(),
            _ => changed(worktree)?,
        };
        Ok(Self {
            head: ask(worktree, &["rev-parse", "--verify", "--quiet", "HEAD"]),
            on: ask(worktree, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
            under_way: activity::conflict_operation(worktree)?,
            clean: matches!(doing, Doing::Bring(..))
                && !changed.iter().any(|row| !matches!(row[0], b' ' | b'?')),
            changed,
            stash: keep::newest(worktree),
        })
    }
}

/// The lock files that a commit, a merge or a rebase takes, and whether no other Git but one that
/// works in this very checkout has a use for them.
fn locks(worktree: &Path, on: &str) -> BTreeMap<PathBuf, (Identity, bool)> {
    let args = ["rev-parse", "--path-format=absolute", "--git-dir"];
    let folders = ask(worktree, &[&args[..], &["--git-common-dir"]].concat());
    let (own, common) = folders.split_once('\n').unwrap_or((&folders, &folders));
    let (own, common) = (Path::new(own), Path::new(common));
    let mut found = BTreeMap::new();
    let mut look = |path: PathBuf, ours: bool| {
        if let Ok(file) = fs::symlink_metadata(&path)
            && file.is_file()
        {
            let id = (file.dev(), file.ino(), file.mtime(), file.mtime_nsec());
            found.entry(path).or_insert((id, ours));
        }
    };
    if own.as_os_str().is_empty() {
        return BTreeMap::new();
    }
    look(own.join("index.lock"), true);
    look(own.join("HEAD.lock"), true);
    if !on.is_empty() {
        look(common.join(format!("refs/heads/{on}.lock")), true);
    }
    for file in [own, common]
        .into_iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
    {
        for file in file.flatten() {
            if file.file_name().as_encoded_bytes().ends_with(b".lock") {
                look(file.path(), false);
            }
        }
    }
    found
}

/// Whether a Git runs in `worktree` or in its Git folder, or one runs of which that is unknown.
// shortcut: a Git told of the repository by --git-dir from elsewhere is not seen; read its arguments if that matters.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn another_git(worktree: &Path, own: &Path) -> bool {
    let inside = |dir: PathBuf| dir.starts_with(worktree) || dir.starts_with(own);
    processes().into_iter().any(|pid| {
        name(pid).is_some_and(|name| name.starts_with(b"git"))
            && match folder(pid) {
                Ok(dir) => inside(dir),
                // It ended meanwhile, or waits to be reaped.
                Err(error) => !matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)),
            }
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn another_git(_: &Path, _: &Path) -> bool {
    true
}

#[cfg(target_os = "linux")]
fn processes() -> Vec<i32> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

#[cfg(target_os = "linux")]
fn name(pid: i32) -> Option<Vec<u8>> {
    fs::read(format!("/proc/{pid}/comm")).ok()
}

#[cfg(target_os = "linux")]
fn folder(pid: i32) -> io::Result<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd"))
}

#[cfg(target_os = "macos")]
fn processes() -> Vec<i32> {
    let mut pids = vec![0_i32; 1024];
    loop {
        let bytes = size_of_val(&pids[..]) as i32;
        // SAFETY: the buffer has room for that many bytes.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        let count = count.max(0) as usize;
        if count < pids.len() {
            pids.truncate(count);
            return pids;
        }
        pids.resize(pids.len() * 2, 0);
    }
}

#[cfg(target_os = "macos")]
fn name(pid: i32) -> Option<Vec<u8>> {
    let mut name = [0_u8; 64];
    // SAFETY: the buffer has room for that many bytes.
    let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    (len > 0).then(|| name[..len as usize].to_vec())
}

#[cfg(target_os = "macos")]
fn folder(pid: i32) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::uninit();
    let len = size_of::<libc::proc_vnodepathinfo>() as i32;
    let kind = libc::PROC_PIDVNODEPATHINFO;
    // SAFETY: the buffer has room for that many bytes.
    if unsafe { libc::proc_pidinfo(pid, kind, 0, info.as_mut_ptr().cast(), len) } != len {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel filled all of it.
    let path = unsafe { info.assume_init() }.pvi_cdir.vip_path;
    let path: Vec<_> = path.as_flattened().iter().map(|c| *c as u8).collect();
    let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Ok(std::ffi::OsStr::from_bytes(&path[..end]).into())
}

/// Removes the locks that the command left as it was killed, and returns those that can be another
/// Git's. One is this command's if it was not there `before`, does not change any more once the
/// command is gone, and no other Git is at work here.
fn unlock(worktree: &Path, on: &str, before: &BTreeMap<PathBuf, (Identity, bool)>) -> Vec<PathBuf> {
    const SETTLED: Duration = Duration::from_secs(1);
    const LIMIT: Duration = Duration::from_secs(10);
    let there = || {
        let mut now = locks(worktree, on);
        now.retain(|path, (id, _)| before.get(path).is_none_or(|(old, _)| old != id));
        now
    };
    let mut left = there();
    let (began, mut since) = (Instant::now(), Instant::now());
    let own = activity::admin(worktree).ok();
    let root = crate::canonical_path(worktree).ok();
    while !left.is_empty() && began.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(50));
        let now = there();
        if now != left {
            (left, since) = (now, Instant::now());
        } else if since.elapsed() >= SETTLED
            && let (Some(root), Some(own)) = (&root, &own)
            && !another_git(root, own)
        {
            let ours: Vec<_> = left.iter().filter(|(_, (_, ours))| *ours).collect();
            if ours.is_empty() {
                break;
            }
            // Nobody else can have made it anew while it is there.
            if there() == left {
                ours.iter()
                    .for_each(|(path, _)| drop(fs::remove_file(path)));
            }
        }
    }
    left.into_keys().collect()
}

/// Runs `change`. If that is stopped, what it left is settled and the error is a [`Stopped`].
pub(super) fn watched<T>(
    worktree: &Path,
    doing: Doing,
    change: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let before = Seen::read(worktree, doing)?;
    let locked = locks(worktree, &before.on);
    let error = match change() {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => error,
        done => return done,
    };
    let kept_locks = unlock(worktree, &before.on, &locked);
    let settled = settle(worktree, &before, doing);
    let mut stopped = told(worktree, &before, doing);
    let mut say = |more: &str| {
        stopped.text.push(' ');
        stopped.text.push_str(more);
    };
    settled.iter().for_each(|more| say(more));
    for lock in kept_locks {
        say(&format!(
            "Git's lock file {} is in the way. Another Git may be using it. Delete it once none works in this repository any more.",
            lock.display()
        ));
    }
    // What the stop itself could not do.
    if let Some(more) = error.get_ref() {
        say(&more.to_string());
    }
    Err(io::Error::new(io::ErrorKind::Interrupted, stopped))
}

/// Brings to an end what Git does itself after a hook, so that nothing is lost of which only its
/// own files know. Returns what the user has to know of that.
fn settle(worktree: &Path, before: &Seen, doing: Doing) -> Vec<String> {
    let mut said = vec![];
    let Ok(admin) = activity::admin(worktree) else {
        return said;
    };
    let run = |args: &[&str]| {
        let mut cmd = git::git(worktree);
        // The hook that hung is not to run once more.
        cmd.args(["-c", "core.hooksPath=/dev/null"]).args(args);
        cmd.output().is_ok_and(|out| out.status.success())
    };
    match activity::conflict_operation(worktree).unwrap_or("unknown") {
        // Another command can have been stopped while a rebase waits.
        "rebase" if matches!(doing, Doing::Bring("rebase", _) | Doing::GoOn) => {
            let on = ask(worktree, &["symbolic-ref", "--quiet", "HEAD"]);
            let moves = ["rebase-merge/head-name", "rebase-apply/head-name"]
                .iter()
                .find_map(|name| fs::read_to_string(admin.join(name)).ok());
            // Off the branch it works on none. So on it, it has not begun or is through.
            if !on.is_empty() && moves.is_none_or(|name| name.trim() == on) {
                run(&["rebase", "--quit"]);
            } else if let Err(error) = paused::reschedule(worktree) {
                said.push(format!(
                    "The commit it was at could not be put back on the list of the rebase ({error}). Abort the rebase, as it would leave that commit out."
                ));
            }
        }
        // It is committed, and only the hook after that was left.
        "merge"
            if holds(
                worktree,
                &["merge-base", "--is-ancestor", "MERGE_HEAD", "HEAD"],
            ) =>
        {
            run(&["merge", "--quit"]);
        }
        "unknown" => {
            // Git does not note a merge before its first hook ran. What it staged would become a
            // commit without the other side. It is what Git made and nothing else, so it can go.
            let same = |tree| holds(worktree, &["diff-index", "--cached", "--quiet", tree, "--"]);
            if before.clean && !same("HEAD") && same("AUTO_MERGE") {
                run(&["reset", "--quiet", "--merge"]);
            }
            if admin.join("MERGE_AUTOSTASH").exists() {
                run(&["merge", "--quit"]);
            }
        }
        _ => {}
    }
    let set_aside = || {
        keep::newest(worktree)
            .filter(|now| now.1 == "autostash" && Some(now) != before.stash.as_ref())
    };
    if let Some((id, _)) = set_aside() {
        run(&["stash", "pop", "--quiet"]);
        said.push(match set_aside() {
            Some((left, _)) if left == id => format!("But {}", keep::safe_in_stash(&id)),
            _ => "Your uncommitted changes, which it had set aside, are back.".into(),
        });
    }
    said
}

fn named(worktree: &Path) -> String {
    let show = ["log", "-1", "--no-show-signature", "--no-color"];
    let how = ["--encoding=UTF-8", "--format=%h %s", "HEAD", "--"];
    ask(worktree, &[show, how].concat())
}

fn told(worktree: &Path, before: &Seen, doing: Doing) -> Stopped {
    let head = ask(worktree, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    let on = ask(worktree, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
    let moved = head != before.head;
    let open = paused::read(worktree).ok().flatten();
    let mut committed = false;
    let place = if on.is_empty() { "HEAD" } else { &on };
    let mut text = match (&open, doing) {
        (_, Doing::Commit(message)) if moved => {
            let made = ask(worktree, &["log", "-1", "--format=%B", "HEAD", "--"]);
            let first = message.trim().lines().next().unwrap_or_default().trim();
            committed = made.contains(first);
            if committed {
                format!("The commit was made before the stop: {}.", named(worktree))
            } else {
                format!(
                    "{place} is at another commit than before: {}. Look at it before you commit again.",
                    named(worktree)
                )
            }
        }
        (_, Doing::Commit(_)) => "Stopped. Nothing was committed.".to_owned(),
        (Some(_), _) => "Stopped.".to_owned(),
        (None, Doing::Switch) if on.is_empty() => {
            format!(
                "Stopped. No branch is checked out, but {}.",
                named(worktree)
            )
        }
        (None, Doing::Switch) if on == before.on => {
            format!("Stopped. {on} is still checked out.")
        }
        (None, Doing::Switch) => format!("{on} was checked out before the stop."),
        (None, Doing::Bring(what, _)) if moved => format!(
            "The {what} was finished before the stop. {place} is at {} now.",
            named(worktree)
        ),
        (None, Doing::Bring(_, done)) => format!("Stopped. Nothing was {done}."),
        (None, Doing::GoOn) => format!(
            "The {} is not open any more. {place} is at {} now.",
            before.under_way,
            named(worktree)
        ),
    };
    if let Some(open) = &open {
        let name = activity::conflict_operation(worktree).unwrap_or("operation");
        text += &format!(" The {name} is still open");
        if let Some((at, of)) = open.step {
            text += &format!(" at step {at} of {of}");
        }
        text += match open.state {
            paused::State::Conflict => ". Resolve its conflicts, or abort it.",
            paused::State::Failed => ". Retry the step, or abort it.",
            paused::State::Empty | paused::State::Unapplied => ". Skip the step, or abort it.",
            paused::State::Ready | paused::State::Command => ". Continue or abort it.",
        };
    } else if !matches!(doing, Doing::Commit(_))
        && let Ok(now) = changed(worktree)
    {
        const NAMED: usize = 5;
        let new: Vec<_> = now.difference(&before.changed).collect();
        if !new.is_empty() {
            let names = new.iter().take(NAMED);
            let names = names.map(|row| String::from_utf8_lossy(&row[3..]).into_owned());
            let mut names = names.collect::<Vec<_>>().join(", ");
            if new.len() > NAMED {
                names += &format!(" and {} more", new.len() - NAMED);
            }
            text += &format!(" These files were changed meanwhile: {names}.");
        }
    }
    Stopped { text, committed }
}
