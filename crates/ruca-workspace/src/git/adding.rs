//! How `git worktree add` writes the files of a large repository: with several workers, only the
//! chosen folders of a sparse worktree, and followed by whoever waits for them.
use super::*;
use crate::{
    CloneProgress,
    index::remote::{listen, rest, stop},
    provision::progress,
};
use std::sync::atomic::{AtomicBool, Ordering};

/// How the files of a new worktree are written.
#[derive(Clone, Copy, Default)]
pub(crate) struct Files<'a> {
    /// Only these folders, for a sparse worktree.
    pub dirs: Option<&'a [String]>,
    pub watch: Option<&'a Watch<'a>>,
}

/// Follows the files of a new worktree, and can stop them.
pub struct Watch<'a> {
    /// Once set, Git is stopped and nothing of the worktree stays, unless all is `written`.
    pub stop: &'a AtomicBool,
    pub progress: &'a dyn Fn(CloneProgress),
    /// Called when it is too late to stop: what runs from here on are the repository's own hooks.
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

/// A Git folder that shares the repository of `project` and has `dirs` chosen as its sparse
/// checkout. `git worktree add` gives a new worktree the choice of the one it runs in, so with this
/// it writes no other files, and still does all the rest itself, such as running hooks. Git before
/// 2.36 does not, and writes all of them.
pub(super) fn chosen(project: &Path, head: &str, dirs: &[String]) -> io::Result<tempfile::TempDir> {
    let folders = checked(
        git(project)
            .args(["rev-parse", "--path-format=absolute"])
            .args(["--git-dir", "--git-common-dir"])
            .output()?,
    )?;
    let (own, common) = git_line(&folders)?
        .split_once('\n')
        .ok_or_else(|| invalid("Expected two Git folders"))?;
    let temp = tempfile::tempdir()?;
    let at = temp.path();
    fs::write(at.join("HEAD"), format!("{head}\n"))?;
    fs::write(at.join("commondir"), format!("{common}\n"))?;
    // The new worktree takes these over too, but for where the main checkout is.
    let settings = at.join("config.worktree");
    match fs::copy(Path::new(own).join("config.worktree"), &settings) {
        Ok(_) => {
            for key in ["core.worktree", "core.bare"] {
                git(at)
                    .args(["config", "--file"])
                    .arg(&settings)
                    .args(["--unset-all", key])
                    .output()?;
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    checked(
        git(at)
            .env("GIT_DIR", at)
            .env("GIT_WORK_TREE", at)
            .args(["sparse-checkout", "set", "--cone", "--"])
            .args(dirs)
            .output()?,
    )?;
    Ok(temp)
}

impl Watch<'_> {
    pub(super) fn stopped(&self) -> io::Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "Workspace creation cancelled",
            ));
        }
        Ok(())
    }

    /// Runs `add` to its end, or until it is stopped with all that it started.
    pub(super) fn run(&self, mut add: Command) -> io::Result<Output> {
        self.stopped()?;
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
        let mut written = cfg!(not(unix));
        if written {
            (self.written)();
        }
        let mut shown = None;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if !written {
                if out.metadata().is_ok_and(|out| out.len() > 0) {
                    written = true;
                    (self.written)();
                } else if let Err(stopped) = self.stopped() {
                    stop(&mut child);
                    return Err(stopped);
                }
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

/// Takes away what a stopped `git worktree add` left at `dest`, a folder that was made for it.
pub(super) fn discard(project: &Project, dest: &Path) {
    // What Git had started can write for a moment longer.
    for _ in 0..100 {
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
