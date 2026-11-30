use crate::git;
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
    let base = match view {
        ChangeView::Branch => Some(match upstream.then(|| upstream_of(&path)).flatten() {
            Some(upstream) => upstream,
            None => default_base(&path)?,
        }),
        _ => None,
    };
    match view {
        ChangeView::Branch => {
            git.args([
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--merge-base",
            ]);
            git.arg(base.expect("read above")).arg("--")
        }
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

/// The upstream of the branch checked out, such as `origin/feature`, when it has one.
fn upstream_of(worktree: &Path) -> Option<String> {
    let out = git::git(worktree)
        .args([
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !name.is_empty() && !name.starts_with('-')).then_some(name)
}

/// The branch new work is compared with: the remote's default branch, else a local `main` or
/// `master`.
fn default_base(worktree: &Path) -> io::Result<String> {
    let ask = |args: &[&str]| -> Option<String> {
        let out = git::git(worktree)
            .args(args)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let name = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !name.is_empty() && !name.starts_with('-')).then_some(name)
    };
    ask(&["rev-parse", "--abbrev-ref", "origin/HEAD"])
        .filter(|name| name != "origin/HEAD")
        .or_else(|| {
            ["main", "master"].into_iter().find_map(|branch| {
                ask(&[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    branch,
                ])
                .map(|_| branch.to_owned())
            })
        })
        .ok_or_else(|| {
            io::Error::other("No base branch to compare with: no origin/HEAD, main or master")
        })
}

pub(crate) fn bounded_output(mut git: std::process::Command) -> io::Result<Changes> {
    const LIMIT: usize = 256 * 1024;
    let mut child = git.stdout(Stdio::piped()).spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes);
    let truncated = bytes.len() > LIMIT;
    if read.is_err() || truncated {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if !truncated && !status.success() {
        return Err(io::Error::other(format!("Git exited with {status}")));
    }
    bytes.truncate(LIMIT);
    Ok(Changes {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
    })
}
