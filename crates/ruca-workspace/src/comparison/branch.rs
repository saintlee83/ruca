//! The commits a branch has on top of its base, for Source Control's scope of one commit.
use super::{Base, current_head, history, line, resolve, root};
use crate::invalid;
use std::{io, path::Path};

#[derive(Debug, Default)]
pub struct Commits {
    pub rows: Vec<history::Row>,
    /// Older ones were left out.
    pub more: bool,
    /// The base has none of them. Otherwise they are the latest commits of the whole history:
    /// there is no base, or the branch is its own.
    pub on_top: bool,
}

/// The checked-out branch's commits that `base` lacks, newest first.
pub fn commits(worktree: &Path, base: &Base, limit: usize) -> io::Result<Commits> {
    let path = root(worktree)?;
    let Some(head) = current_head(&path)? else {
        return Ok(Commits::default());
    };
    let base = resolve(&path, base).ok();
    let cut = base
        .filter(|(name, _)| !is_own_base(&path, name))
        .map(|(_, tip)| format!("^{tip}"));
    let range: Vec<&str> = [head.as_str()].into_iter().chain(cut.as_deref()).collect();
    let (mut rows, cut_off) = history::log(&path, limit + 1, &range)?;
    let more = cut_off || rows.len() > limit;
    rows.truncate(limit);
    Ok(Commits {
        rows,
        more,
        on_top: cut.is_some(),
    })
}

/// Whether `base` is the checked-out branch, or the branch of its name on a remote.
fn is_own_base(path: &Path, base: &str) -> bool {
    let Ok(current) = line(path, &["symbolic-ref", "--quiet", "HEAD"]) else {
        return false;
    };
    let remote = || {
        let name = current.strip_prefix("refs/heads/")?;
        let rest = base.strip_prefix("refs/remotes/")?;
        rest.strip_suffix(name)?.strip_suffix('/')
    };
    // A remote's name may itself hold a slash, so `fork/x` is not taken for the branch x.
    base == current
        || remote().is_some_and(|remote| {
            line(path, &["remote"]).is_ok_and(|names| names.lines().any(|name| name == remote))
        })
}

/// Whether the checked-out branch has this commit, which a rebase or a switch can take away.
pub fn has(worktree: &Path, id: &str) -> io::Result<bool> {
    if !history::valid_id(id) {
        return Err(invalid("Supply the full hexadecimal commit ID"));
    }
    let path = root(worktree)?;
    let found = history::git(&path)
        .args(["merge-base", "--is-ancestor", id, "HEAD"])
        .status()?;
    Ok(found.success())
}
