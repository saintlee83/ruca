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

pub(crate) fn bounded_output(git: std::process::Command) -> io::Result<Changes> {
    let (bytes, truncated) = bounded_bytes(git, 256 * 1024)?;
    Ok(Changes {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
    })
}

/// An editor must decode raw blob bytes with the same rules as its draft.
pub(crate) fn bounded_bytes(
    mut git: std::process::Command,
    limit: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let mut child = git.stdout(Stdio::piped()).spawn()?;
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
        return Err(io::Error::other(format!("Git exited with {status}")));
    }
    bytes.truncate(limit);
    Ok((bytes, truncated))
}
