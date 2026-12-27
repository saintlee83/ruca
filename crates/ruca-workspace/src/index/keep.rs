//! What Git takes from the working tree without a word as it merges or rebases: an ignored file
//! where a commit has one of that name, and uncommitted changes that it set aside and that do not
//! fit back in.
use crate::{comparison, git, invalid};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

/// How many files a refusal names.
const NAMED: usize = 8;

/// The file or folder that has the place of `path`, or of a folder it is to be in.
fn in_place(worktree: &Path, path: &Path) -> Option<PathBuf> {
    let mut at = PathBuf::new();
    for part in path.components() {
        at.push(part);
        if !fs::symlink_metadata(worktree.join(&at)).ok()?.is_dir() {
            break;
        }
    }
    Some(at)
}

/// Refuses if a file that `to` has and `from` has not would replace an ignored one. Git refuses
/// by itself for one that is untracked and not ignored.
pub(super) fn ignored_files(worktree: &Path, from: &str, to: &str) -> io::Result<()> {
    let records = |out: Vec<u8>| -> Vec<PathBuf> {
        let names = out.split(|byte| *byte == 0).filter(|name| !name.is_empty());
        names.map(git::git_path).collect()
    };
    let mut added = comparison::command(worktree);
    added.args(["diff-tree", "-r", "-z", "--name-only", "--no-renames"]);
    added.args(["--diff-filter=A", from, to, "--"]);
    let added = records(git::checked(added.output()?)?);
    let there: BTreeSet<_> = added.iter().filter_map(|p| in_place(worktree, p)).collect();
    let mut lost = BTreeSet::new();
    for some in there.into_iter().collect::<Vec<_>>().chunks(200) {
        let mut ignored = comparison::command(worktree);
        ignored
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["ls-files", "-z", "--others", "--ignored"])
            .args(["--exclude-standard", "--"])
            .args(some);
        lost.extend(records(git::checked(ignored.output()?)?));
    }
    if lost.is_empty() {
        return Ok(());
    }
    let named = lost.iter().take(NAMED).map(|p| p.display().to_string());
    let mut named = named.collect::<Vec<_>>().join(", ");
    if lost.len() > NAMED {
        named += &format!(" and {} more", lost.len() - NAMED);
    }
    Err(invalid(format!(
        "Nothing was done, because Git would overwrite ignored files of yours: {named}. Move or rename them first."
    )))
}

/// [`ignored_files`] for a merge of `other`, which leaves alone what only this side took out.
pub(super) fn from_merge(worktree: &Path, other: &str) -> io::Result<()> {
    let mut base = git::git(worktree);
    let base = base.args(["merge-base", "HEAD", other]).output()?;
    // Without one Git takes or refuses the whole of it by itself.
    if !base.status.success() {
        return Ok(());
    }
    ignored_files(worktree, git::git_line(&base.stdout)?, other)
}

/// The newest entry of the stash: its ID and what it is for.
fn newest(worktree: &Path) -> Option<(String, String)> {
    let mut list = comparison::command(worktree);
    list.args(["stash", "list", "--no-show-signature"]);
    list.args(["--max-count=1", "--format=%H %gs"]);
    let out = list.output().ok().filter(|out| out.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (id, of) = text.trim_end().split_once(' ')?;
    Some((id.to_owned(), of.to_owned()))
}

/// Runs `change`. Where the uncommitted changes Git set aside for it do not fit back in, Git ends
/// as if all was well. This fails then, and says where they are.
pub(super) fn uncommitted<T>(
    worktree: &Path,
    change: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let before = newest(worktree);
    let done = change();
    let kept = newest(worktree).filter(|now| now.1 == "autostash" && Some(now) != before.as_ref());
    let Some((id, _)) = kept else {
        return done;
    };
    let id = &id[..id.len().min(10)];
    let kept = format!(
        "the uncommitted changes that it had set aside do not fit back in. They are safe in the stash as {id}. Settle the files that are in conflict now, or get the changes back later with git stash apply {id}."
    );
    Err(io::Error::other(match done {
        Ok(_) => format!("Git finished, but {kept}"),
        Err(error) => format!("Git did not finish, and {kept}\n\n{error}"),
    }))
}

#[cfg(test)]
mod tests;
