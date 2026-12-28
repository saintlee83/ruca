//! How `git worktree add` writes the files of a large repository: with several workers, only the
//! chosen folders of a sparse worktree, and followed by whoever waits for them.
use super::*;
#[cfg(unix)]
use crate::index::remote::{halt, stop};
use crate::{
    CloneProgress,
    index::remote::{listen, rest},
    provision::progress,
};
use std::sync::atomic::{AtomicBool, Ordering};

/// How the files of a new worktree are written.
#[derive(Clone, Copy, Default)]
pub(crate) struct Files<'a> {
    /// Only these folders, for a sparse worktree.
    pub dirs: Option<&'a [String]>,
    pub watch: Option<&'a Watch<'a>>,
    /// The user waits at a terminal, where hooks can ask and Ctrl+C reaches them.
    pub terminal: bool,
}

/// Follows the files of a new worktree, and can stop them.
pub struct Watch<'a> {
    /// Once set, Git is stopped and nothing of the worktree stays, unless all is `written` or
    /// another folder has come to its place.
    pub stop: &'a AtomicBool,
    pub progress: &'a dyn Fn(CloneProgress),
    /// Called when it is too late to stop, before the repository's own hooks run.
    pub written: &'a dyn Fn(),
}

/// The option that lets Git write a checkout of `path` with as many workers as Orca does. More
/// were not faster where it was measured, and several checkouts can run at once. For a few files,
/// and for those that go through a filter program, Git keeps to one by itself. None where the
/// user has chosen a number.
pub(crate) fn workers(path: &Path) -> &'static [&'static str] {
    let chosen = git(path)
        .args(["config", "--get", "checkout.workers"])
        .output();
    match chosen {
        Ok(output) if output.status.code() == Some(1) => &["-c", "checkout.workers=4"],
        _ => &[],
    }
}

/// How the folders of [`chosen`] begin.
const CHOSEN: &str = "ruca-sparse-";
/// The file in each that is locked for as long as the folder is in use.
const IN_USE: &str = "ruca-in-use";
/// All else that Ruca and Git write there, also when they are killed.
const WRITTEN: [&str; 6] = [
    "HEAD",
    "commondir",
    "config.worktree",
    "config.worktree.lock",
    "info/sparse-checkout",
    "info/sparse-checkout.lock",
];

/// Removes what a Ruca that was killed left in `common` of the folders that [`chosen`] makes. Its
/// Git can outlive it and has no lock, so they must also be a day old. Each file goes by its name,
/// and what a hook or anyone else put there stays.
fn sweep(common: &Path) {
    let old = |file: fs::Metadata| {
        let age = file.modified().ok().and_then(|at| at.elapsed().ok());
        file.is_file() && age.is_some_and(|age| age > Duration::from_hours(24))
    };
    for entry in fs::read_dir(common).into_iter().flatten().flatten() {
        let (at, info) = (entry.path(), entry.path().join("info"));
        let in_use = at.join(IN_USE);
        if entry.file_name().to_string_lossy().starts_with(CHOSEN)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && !info.is_symlink()
            && in_use.symlink_metadata().is_ok_and(old)
            // Closed again right away, as Windows deletes no open file.
            && fs::File::open(&in_use).is_ok_and(|file| file.try_lock().is_ok())
        {
            for name in WRITTEN.into_iter().chain([IN_USE]) {
                let _ = fs::remove_file(at.join(name));
            }
            let _ = fs::remove_dir(info);
            let _ = fs::remove_dir(at);
        }
    }
}

/// A Git folder that shares the repository of `project` and has `dirs` chosen as its sparse
/// checkout. `git worktree add` gives a new worktree the choice of the one it runs in, so with this
/// it writes no other files, and still does all the rest itself, such as running hooks. Git before
/// 2.36 does not, and writes all of them. The file goes first, as Windows deletes no open one.
pub(super) fn chosen(
    project: &Path,
    head: &str,
    dirs: &[String],
) -> io::Result<(fs::File, tempfile::TempDir)> {
    let folders = checked(
        git(project)
            .args(["rev-parse", "--path-format=absolute"])
            .args(["--git-dir", "--git-common-dir"])
            .output()?,
    )?;
    let (own, common) = git_line(&folders)?
        .split_once('\n')
        .ok_or_else(|| invalid("Expected two Git folders"))?;
    sweep(Path::new(common));
    // In there, as the user's configuration can go by the place of a repository, and set for
    // example where its hooks are.
    let temp = tempfile::Builder::new().prefix(CHOSEN).tempdir_in(common)?;
    let at = temp.path();
    let in_use = fs::File::create_new(at.join(IN_USE))?;
    // Where a network share has no locks, a leftover stays.
    let _ = in_use.try_lock();
    fs::write(at.join("HEAD"), format!("{head}\n"))?;
    fs::write(at.join("commondir"), format!("{common}\n"))?;
    // The new worktree takes these over too, but for where the main checkout is.
    let settings = at.join("config.worktree");
    let change = |args: &[&str]| {
        let mut config = git(project);
        config.args(["config", "--file"]).arg(&settings).args(args);
        config.output()
    };
    match fs::copy(Path::new(own).join("config.worktree"), &settings) {
        Ok(_) => drop(change(&["--unset-all", "core.worktree"])?),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    checked(
        git(at)
            .env("GIT_DIR", at)
            .env("GIT_WORK_TREE", at)
            // Git's own monitor never answers for such a folder.
            .args(["-c", "core.fsmonitor=false"])
            .args(["sparse-checkout", "set", "--cone", "--"])
            .args(dirs)
            .output()?,
    )?;
    // Else Git takes the branch that a bare repository is on for one that is checked out.
    if is_bare(project) {
        checked(change(&["core.bare", "true"])?)?;
    }
    Ok((in_use, temp))
}

/// The first two numbers of the version of Git. One that says something else counts as new.
pub(crate) fn version(path: &Path) -> io::Result<(u32, u32)> {
    let says = checked(git(path).arg("--version").output()?)?;
    Ok(numbers(&String::from_utf8_lossy(&says)))
}

fn numbers(says: &str) -> (u32, u32) {
    let says = says.trim_start_matches("git version ");
    let parts = says.split(|c: char| !c.is_ascii_digit());
    let mut parts = parts.map_while(|part| part.parse().ok());
    let mut next = || parts.next().unwrap_or(u32::MAX);
    (next(), next())
}

/// Makes the new worktree at `path` a sparse one of `dirs`. Its files are there already, so this
/// writes Git's own settings for them, or with an old Git deletes the other files.
pub(crate) fn sparse(path: &Path, dirs: &[String]) -> io::Result<()> {
    sparse_with(path, dirs, version(path)? < (2, 35))
}

/// An `old` Git takes the `--cone` of `set` for a folder, and leaves out the files at the top.
fn sparse_with(path: &Path, dirs: &[String], old: bool) -> io::Result<()> {
    let run = |args: &[&str], dirs: &[String]| {
        let mut set = git(path);
        checked(set.arg("sparse-checkout").args(args).args(dirs).output()?)
    };
    if old {
        run(&["init", "--cone"], &[])?;
        run(&["set", "--"], dirs)?;
    } else {
        run(&["set", "--cone", "--"], dirs)?;
    }
    Ok(())
}

/// Whether something else has come to `dest`, where a folder was `made`. That one is kept open, so
/// that no other can get its number.
#[cfg(unix)]
fn replaced(dest: &Path, made: &fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    let number = |folder: fs::Metadata| (folder.dev(), folder.ino());
    match (fs::symlink_metadata(dest), made.metadata()) {
        (Ok(now), Ok(made)) => number(now) != number(made),
        (Err(e), _) if e.kind() == ErrorKind::NotFound => false,
        _ => true,
    }
}

impl Watch<'_> {
    pub(crate) fn stopped(&self) -> io::Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "Workspace creation cancelled",
            ));
        }
        Ok(())
    }

    /// Runs `add` to its end, or until it is stopped with all that it started. Then nothing stays
    /// in the folder at `dest`, which was `made` for it, nor does its registration.
    #[cfg_attr(not(unix), allow(unused_variables))]
    pub(super) fn run(
        &self,
        mut add: Command,
        project: &Project,
        dest: &Path,
        made: &io::Result<fs::File>,
    ) -> io::Result<Output> {
        // Git says there that it has written the files, before it runs a hook.
        let mut out = tempfile::tempfile()?;
        // A pipe, so that Git takes the checkout back if Ruca is gone.
        let (said, pipe) = io::pipe()?;
        add.stdout(out.try_clone()?)
            .stderr(pipe)
            // Else it waits two seconds before it says how far it is.
            .env("GIT_PROGRESS_DELAY", "0");
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut add, 0);
        let mut child = add.spawn()?;
        // It holds an end of the pipe.
        drop(add);
        let said = listen(said);
        // Only a process group can be stopped as a whole.
        #[cfg(not(unix))]
        (self.written)();
        #[cfg(unix)]
        let mut written = false;
        let mut shown = None;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            #[cfg(unix)]
            if !written {
                let all = || out.metadata().is_ok_and(|out| out.len() > 0);
                written = all();
                if !written && let Err(stopped) = self.stopped() {
                    // It stands still for a last look, so that no hook begins after that. What
                    // Git would remove itself has to be its own folder, too.
                    halt(&child, true);
                    match made {
                        Ok(made) if !all() && !replaced(dest, made) => {
                            stop(&mut child, GRACE);
                            discard(project, dest, made);
                            return Err(stopped);
                        }
                        _ => halt(&child, false),
                    }
                    written = true;
                }
                if written {
                    (self.written)();
                }
            }
            // Who ends the process does not wait for a hook. The files are all there and stay.
            #[cfg(unix)]
            if written
                && crate::INTERRUPTED.load(Ordering::Relaxed)
                && out.metadata().is_ok_and(|out| out.len() > 0)
            {
                stop(&mut child, GRACE);
            }
            let now = progress::last(&said.lock().unwrap_or_else(PoisonError::into_inner).end);
            if now.is_some() && now != shown {
                shown = now;
                now.into_iter().for_each(self.progress);
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut stdout = vec![];
        out.rewind()?;
        out.read_to_end(&mut stdout)?;
        Ok(Output {
            status,
            stdout,
            stderr: rest(&said).0,
        })
    }
}

/// Takes away what a stopped `git worktree add` left at `dest`, unless Git did so and another
/// folder is there by now.
#[cfg(unix)]
fn discard(project: &Project, dest: &Path, made: &fs::File) {
    // What Git had started can write for a moment longer.
    for _ in 0..100 {
        if replaced(dest, made) {
            break;
        }
        match fs::remove_dir_all(dest) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => break,
        }
    }
    // Git has forgotten the worktree by itself unless it had to be killed.
    let _ = git(&project.path)
        .args(["worktree", "remove", "--force", "--force", "--"])
        .arg(dest)
        .output();
}

#[cfg(all(test, unix))]
mod tests;
