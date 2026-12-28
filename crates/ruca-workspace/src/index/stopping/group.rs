//! A stop where a process group can be ended as a whole.
use super::{
    super::{activity, keep, online::Online, paused},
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

/// How long the programs of a group have after each signal. A hook can have put changes aside that
/// it brings back then.
const EACH: Duration = Duration::from_secs(5);
/// How long Git has to settle what was left. A filter that hung can hang once more.
const SETTLES: Duration = Duration::from_secs(120);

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

/// What still runs in the group, without a leader that waits to be reaped.
#[cfg(target_os = "linux")]
fn members(group: i32) -> Vec<i32> {
    let of_group = |pid: &i32| {
        let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
        // The name before it can hold anything.
        let end = stat.iter().rposition(|byte| *byte == b')')?;
        let mut fields = std::str::from_utf8(&stat[end + 1..])
            .ok()?
            .split_ascii_whitespace();
        let (state, of) = (fields.next()?, fields.nth(1)?);
        (!matches!(state, "Z" | "X") && of.parse() == Ok(group)).then_some(())
    };
    let mut all = processes();
    all.retain(|pid| of_group(pid).is_some());
    all
}

#[cfg(target_os = "macos")]
fn members(group: i32) -> Vec<i32> {
    let mut all = processes();
    // SAFETY: it only asks, and fails for one that waits to be reaped. Signal 0 would not tell
    // that from one of another user, such as a sudo.
    all.retain(|pid| unsafe { libc::getpgid(*pid) } == group);
    all
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn members(group: i32) -> Vec<i32> {
    // SAFETY: signal 0 only asks.
    let there = unsafe { libc::kill(-group, 0) == 0 };
    there.then_some(group).into_iter().collect()
}

/// How a group ended.
pub(in crate::index) struct End {
    /// All of it.
    pub gone: bool,
    /// A Git in it did not end at the first signal. Every other one takes its locks away itself.
    pub git_killed: bool,
}

/// Ends the group that `child` leads: asked first, then killed. Nothing else is touched, as the
/// child is reaped last and its number is taken until then.
pub(in crate::index) fn end(child: &mut Child) -> End {
    let group = child.id() as i32;
    let mut done = End {
        gone: false,
        git_killed: false,
    };
    // The first is what Ctrl-C sends, on which most programs bring back what they put aside, and
    // which what a shell put into the background does not hear.
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGKILL] {
        if signal != libc::SIGINT {
            done.git_killed |= members(group).into_iter().any(is_git);
        }
        // SAFETY: the child is not reaped yet, so the group is still its own.
        unsafe { libc::kill(-group, signal) };
        // SAFETY: as above. What is halted hears the signal once it goes on.
        unsafe { libc::kill(-group, libc::SIGCONT) };
        let deadline = Instant::now() + EACH;
        while !done.gone && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            done.gone = ended(child).unwrap_or(true) && members(group).is_empty();
        }
        if done.gone {
            break;
        }
    }
    let _ = child.try_wait();
    done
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
    let all = processes();
    // Without a list nothing is known.
    all.is_empty()
        || all.into_iter().any(|pid| {
            is_git(pid)
                && match folder(pid) {
                    Ok(dir) => inside(dir),
                    // It ended meanwhile, or waits to be reaped.
                    Err(error) => !matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)),
                }
        })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_git(pid: i32) -> bool {
    name(pid).is_some_and(|name| name.starts_with(b"git"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn another_git(_: &Path, _: &Path) -> bool {
    true
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn is_git(_: i32) -> bool {
    false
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

/// Also of a program of another user, where `proc_name` says nothing.
#[cfg(target_os = "macos")]
fn name(pid: i32) -> Option<Vec<u8>> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdshortinfo>::uninit();
    let len = size_of::<libc::proc_bsdshortinfo>() as i32;
    let kind = libc::PROC_PIDT_SHORTBSDINFO;
    // SAFETY: the buffer has room for that many bytes.
    if unsafe { libc::proc_pidinfo(pid, kind, 0, info.as_mut_ptr().cast(), len) } != len {
        return None;
    }
    // SAFETY: the kernel filled all of it.
    let name = unsafe { info.assume_init() }.pbsi_comm;
    Some(name.iter().map(|c| *c as u8).collect())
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

/// Removes the locks that the command left as its Git was `killed`, and returns those that can be
/// another Git's. One is this command's if it was not there `before`, does not change any more once
/// the command is gone, and no other Git is at work here. That one cannot be seen in a container.
fn unlock(
    worktree: &Path,
    on: &str,
    before: &BTreeMap<PathBuf, (Identity, bool)>,
    killed: bool,
) -> Vec<PathBuf> {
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
        } else if killed
            && since.elapsed() >= SETTLED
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
    online: &Online,
    doing: Doing,
    change: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let before = Seen::read(worktree, doing)?;
    let locked = locks(worktree, &before.on);
    let error = match change() {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => error,
        done => return done,
    };
    let kept_locks = unlock(worktree, &before.on, &locked, online.git_killed());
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
        git::output_within(&mut cmd, SETTLES).is_ok_and(|out| out.status.success())
    };
    match activity::conflict_operation(worktree).unwrap_or("unknown") {
        // Another command can have been stopped while a rebase waits. One that goes by patches is
        // not known as such before its first.
        now @ ("rebase" | "unknown")
            if matches!(doing, Doing::Bring("rebase", _))
                || matches!(doing, Doing::GoOn)
                    && (now == "rebase" || admin.join("rebase-apply").exists()) =>
        {
            said.extend(rebase(worktree, &admin, before, run));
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
            // Not a file in every repository.
            let aside = holds(
                worktree,
                &["rev-parse", "--verify", "--quiet", "MERGE_AUTOSTASH"],
            );
            // What was staged before is set aside, too.
            if (before.clean || aside) && !same("HEAD") && same("AUTO_MERGE") {
                run(&["reset", "--quiet", "--merge"]);
            }
            if aside {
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

/// The same for a rebase. What the user has to know if not all of it could be done.
fn rebase(
    worktree: &Path,
    admin: &Path,
    before: &Seen,
    run: impl Fn(&[&str]) -> bool,
) -> Option<String> {
    let text = |name: &str| {
        let text = fs::read_to_string(admin.join(name)).unwrap_or_default();
        text.trim().to_owned()
    };
    let on = ask(worktree, &["symbolic-ref", "--quiet", "HEAD"]);
    let patches = !admin.join("rebase-merge").exists();
    let moves = text(["rebase-merge/head-name", "rebase-apply/head-name"][usize::from(patches)]);
    // Off the branch it works on none. So on it, it has not begun or is through.
    if !on.is_empty() && (moves.is_empty() || moves == on) {
        let missed = moved_along(worktree, text, &run);
        run(&["rebase", "--quit"]);
        return missed;
    }
    if moves.is_empty() && !admin.join("rebase-apply/rebasing").exists() {
        run(&["rebase", "--quit"]);
        // It can have left the branch already, with nothing done yet. Git refuses this before.
        if !before.on.is_empty() {
            run(&["switch", "--quiet", "--no-guess", "--", &before.on]);
        }
        return None;
    }
    if moves.is_empty() {
        // Git notes these only once a patch does not fit, and could not even abort without them.
        let name = match &*before.on {
            "" => "detached HEAD".to_owned(),
            on => format!("refs/heads/{on}"),
        };
        for (file, text) in [
            ("head-name", &name),
            ("orig-head", &before.head),
            // Only a word in the log of the branch.
            ("onto", &before.head),
        ] {
            let file = admin.join("rebase-apply").join(file);
            if let Err(error) = fs::write(file, format!("{text}\n")) {
                return Some(format!(
                    "Git cannot abort this rebase ({error}). {name} was at {} before.",
                    before.head
                ));
            }
        }
        return None;
    }
    paused::reschedule(worktree).err().map(|error| {
        format!(
            "The commit it was at could not be put back on the list of the rebase ({error}). Abort the rebase, as it would leave that commit out."
        )
    })
}

/// Moves the other branches that a rebase takes along, which Git does last. What could not be.
fn moved_along(
    worktree: &Path,
    text: impl Fn(&str) -> String,
    run: impl Fn(&[&str]) -> bool,
) -> Option<String> {
    let at = |name: &str| ask(worktree, &["rev-parse", "--verify", "--quiet", name]);
    // Taken back by an abort.
    if at("HEAD") == text("rebase-merge/orig-head") {
        return None;
    }
    let list = text("rebase-merge/update-refs");
    let lines: Vec<_> = list.lines().collect();
    let left = lines.chunks_exact(3).filter(|row| {
        let (name, was, is) = (row[0], row[1], row[2]);
        // One it did not come to has only zeros.
        let reached = is.bytes().any(|byte| byte != b'0');
        let log = ["update-ref", "-m", "rebase (update-refs)", name, is, was];
        reached && at(name) != is && !run(&log)
    });
    let left: Vec<_> = left
        .map(|row| row[0].trim_start_matches("refs/heads/"))
        .collect();
    (!left.is_empty()).then(|| {
        format!(
            "These branches were not moved along with it: {}.",
            left.join(", ")
        )
    })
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
        // A rebase that is through has its branch checked out again.
        (None, Doing::Bring("rebase", done)) if on.is_empty() && !before.on.is_empty() => format!(
            "Stopped. Nothing was {done}. {0} has all its commits, but is not checked out any more: HEAD is at {1}. Switch to {0}.",
            before.on,
            named(worktree)
        ),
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
        let patches = activity::admin(worktree).is_ok_and(|dir| dir.join("rebase-apply").exists());
        text += match open.state {
            // Git was stopped before it did the step, or right after.
            paused::State::Empty | paused::State::Unapplied if patches => {
                ". Abort it, as a skip can leave the commit out that it was at."
            }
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
