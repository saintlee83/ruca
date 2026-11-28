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
}

#[derive(Serialize)]
pub struct Changes {
    pub text: String,
    pub truncated: bool,
}

pub fn read_changes(worktree: &Path, view: ChangeView) -> io::Result<Changes> {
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
