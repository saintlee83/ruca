use crate::{comparison, git};
use serde::Serialize;
use std::{
    io::{self, Read},
    path::Path,
    process::Stdio,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    let mut git = git::git(&path);
    // Names outside ASCII are printed as they are, not as escapes between quotes.
    git.env("GIT_OPTIONAL_LOCKS", "0").args([
        "--no-pager",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.quotePath=false",
    ]);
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

fn output_up_to(git: &mut std::process::Command, limit: usize) -> io::Result<Changes> {
    let (bytes, truncated) = bounded_bytes(git, limit)?;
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
    let mut child = git.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    // Read beside the output: Git waits when either pipe is full.
    let mut stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        text
    });
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes);
    let truncated = bytes.len() > limit;
    if read.is_err() || truncated {
        let _ = child.kill();
    }
    let status = child.wait()?;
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
