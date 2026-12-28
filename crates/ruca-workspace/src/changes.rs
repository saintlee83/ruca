use crate::{comparison, git};
use serde::Serialize;
use std::{
    io::{self, Read},
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChangeView {
    #[default]
    Summary,
    Unstaged,
    Staged,
    /// Everything since the branch left its base, committed or not, as Orca's All changes:
    /// the working tree against the merge base with the remote's default branch.
    Branch,
}

#[derive(Serialize)]
pub struct Changes {
    pub text: String,
    pub truncated: bool,
}

pub fn read_changes(worktree: &Path, view: ChangeView) -> io::Result<Changes> {
    read_changes_against(worktree, view, false)
}

/// `read_changes`, with Orca's Default compare base: `upstream` compares the branch view with
/// the branch's upstream, and with the default branch where it has none.
pub fn read_changes_against(
    worktree: &Path,
    view: ChangeView,
    upstream: bool,
) -> io::Result<Changes> {
    if view == ChangeView::Branch {
        use comparison::{Base, Scope};
        let base = if upstream {
            Base::Upstream
        } else {
            Base::Primary
        };
        return comparison::read(worktree, &base, Scope::WorkingTree).map(|(_, patch)| patch);
    }
    let path = crate::canonical_path(worktree)?;
    if git::root(&path)?.as_ref() != Some(&path) {
        return Err(io::Error::other("Changes requires a Git workspace"));
    }
    let mut git = if view == ChangeView::Staged {
        comparison::command(&path)
    } else {
        comparison::files_command(&path)?
    };
    match view {
        ChangeView::Branch => unreachable!(),
        ChangeView::Summary => {
            git.args(["status", "--short", "--branch", "--untracked-files=normal"])
        }
        ChangeView::Staged | ChangeView::Unstaged => {
            git.args(["diff", "--no-ext-diff", "--no-textconv", "--no-color"]);
            if view == ChangeView::Staged {
                git.arg("--cached");
            }
            git.arg("--")
        }
    };
    bounded_output(git)
}

/// The most of a patch with whole files that is read.
const COMPLETE_LIMIT: usize = 2 * 1024 * 1024;

/// A patch that holds the unchanged lines of its files too, so a viewer can fold and open
/// them. With files too large for that, or a patch cut off as it is, Git's usual context.
pub(crate) fn complete_patch(mut git: std::process::Command) -> io::Result<Changes> {
    let usual = output_up_to(&mut git, 256 * 1024)?;
    if usual.truncated || usual.text.is_empty() {
        return Ok(usual);
    }
    // The variable reaches Git's own patch writer without changing the caller's arguments.
    git.env("GIT_DIFF_OPTS", "--unified=1000000");
    let complete = output_up_to(&mut git, COMPLETE_LIMIT)?;
    Ok(if complete.truncated { usual } else { complete })
}

pub(crate) fn bounded_output(mut git: std::process::Command) -> io::Result<Changes> {
    output_up_to(&mut git, 256 * 1024)
}

pub(crate) fn output_up_to(git: &mut std::process::Command, limit: usize) -> io::Result<Changes> {
    output_until(git, limit, None)
}

/// The same, until `stop` is set, which ends Git.
pub(crate) fn output_until(
    git: &mut std::process::Command,
    limit: usize,
    stop: Option<&AtomicBool>,
) -> io::Result<Changes> {
    let (bytes, truncated) = bytes_until(git, limit, stop)?;
    Ok(Changes {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
    })
}

/// An editor must decode raw blob bytes with the same rules as its draft.
pub(crate) fn bounded_bytes(
    git: &mut std::process::Command,
    limit: usize,
) -> io::Result<(Vec<u8>, bool)> {
    bytes_until(git, limit, None)
}

fn bytes_until(
    git: &mut std::process::Command,
    limit: usize,
    stop: Option<&AtomicBool>,
) -> io::Result<(Vec<u8>, bool)> {
    let mut child = git.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    // Read beside the output: Git waits when either pipe is full.
    let mut stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        text
    });
    let mut bytes = Vec::new();
    let mut stdout = child.stdout.take().unwrap().take((limit + 1) as u64);
    let read = match stop {
        None => stdout.read_to_end(&mut bytes),
        // Git can think for long before it says anything, and only its end ends the reading then.
        Some(stop) => {
            let done = AtomicBool::new(false);
            std::thread::scope(|scope| {
                let watch = scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        if stop.load(Ordering::Relaxed) {
                            let _ = child.kill();
                            return;
                        }
                        std::thread::park_timeout(Duration::from_millis(20));
                    }
                });
                let read = stdout.read_to_end(&mut bytes);
                done.store(true, Ordering::Relaxed);
                watch.thread().unpark();
                read
            })
        }
    };
    let truncated = bytes.len() > limit;
    if read.is_err() || truncated {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Stopped, as nobody waits for this any more.",
        ));
    }
    read?;
    if !truncated && !status.success() {
        crate::git::checked(std::process::Output {
            status,
            stdout: Vec::new(),
            stderr: errors.join().unwrap_or_default(),
        })?;
    }
    bytes.truncate(limit);
    Ok((bytes, truncated))
}

#[cfg(all(test, unix))]
mod stop_tests {
    use super::*;

    #[test]
    fn a_program_that_says_nothing_ends_once_nobody_waits_for_it() {
        let stop = AtomicBool::new(false);
        let mut silent = std::process::Command::new("sleep");
        let began = std::time::Instant::now();
        let read = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                stop.store(true, Ordering::Relaxed);
            });
            output_until(silent.arg("600"), 100, Some(&stop))
        });
        let error = read.err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(began.elapsed() < Duration::from_secs(60));
        // What ends by itself is read as before.
        stop.store(false, Ordering::Relaxed);
        let mut says = std::process::Command::new("echo");
        let read = output_until(says.arg("some text"), 4, Some(&stop)).unwrap();
        assert!(read.truncated && read.text == "some");
    }
}
