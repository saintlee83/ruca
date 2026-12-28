//! What Git takes from the working tree without a word as it merges or rebases: an ignored file
//! where a commit has one of that name, and uncommitted changes that it set aside and that do not
//! fit back in.
use crate::{comparison, git, invalid};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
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

/// The paths that Git answers with, each ended by a NUL.
fn paths(mut git: Command) -> io::Result<Vec<PathBuf>> {
    let out = git::checked(git.output()?)?;
    let names = out.split(|byte| *byte == 0).filter(|name| !name.is_empty());
    Ok(names.map(git::git_path).collect())
}

/// Refuses if a file that `to` has and `from` has not would replace an ignored one. Git refuses
/// by itself for one that is untracked and not ignored.
pub(super) fn ignored_files(worktree: &Path, from: &str, to: &str) -> io::Result<()> {
    refuse(worktree, added(worktree, from, to)?)
}

fn added(worktree: &Path, from: &str, to: &str) -> io::Result<Vec<PathBuf>> {
    let mut added = comparison::command(worktree);
    added.args(["diff-tree", "-r", "-z", "--name-only", "--no-renames"]);
    added.args(["--diff-filter=A", from, to, "--"]);
    paths(added)
}

/// [`ignored_files`] for a rebase onto `base`. It also checks out what one of the commits adds
/// and a later one takes out again, which would delete a file that is ignored by now.
pub(super) fn from_rebase(worktree: &Path, base: &str) -> io::Result<()> {
    let mut between = comparison::command(worktree);
    between.args(["log", "-z", "--name-only", "--no-renames", "--no-ext-diff"]);
    between.args(["--no-show-signature", "--diff-filter=A", "--format="]);
    between.args([&format!("{base}..HEAD"), "--"]);
    let added = added(worktree, "HEAD", base)?;
    refuse(worktree, [added, paths(between)?].concat())
}

fn refuse(worktree: &Path, added: Vec<PathBuf>) -> io::Result<()> {
    let there: BTreeSet<_> = added.iter().filter_map(|p| in_place(worktree, p)).collect();
    if there.is_empty() {
        return Ok(());
    }
    // Where the disk takes `Env` for `env`, so does this.
    let mut folds = git::git(worktree);
    let folds = folds.args(["config", "--type=bool", "--get", "core.ignoreCase"]);
    let folds = folds.output()?.stdout.starts_with(b"true");
    let exactly = if folds {
        ":(literal,icase)"
    } else {
        ":(literal)"
    };
    let mut lost = BTreeSet::new();
    for some in there.into_iter().collect::<Vec<_>>().chunks(200) {
        let mut ignored = comparison::command(worktree);
        ignored
            .args(["ls-files", "-z", "--others", "--ignored"])
            .args(["--exclude-standard", "--"])
            .args(some.iter().map(|path| {
                let mut spec = OsString::from(exactly);
                spec.push(path);
                spec
            }));
        lost.extend(paths(ignored)?);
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
pub(super) fn newest(worktree: &Path) -> Option<(String, String)> {
    let mut list = comparison::command(worktree);
    list.args(["stash", "list", "--no-show-signature"]);
    list.args(["--max-count=1", "--format=%H %gs"]);
    let out = list.output().ok().filter(|out| out.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (id, of) = text.trim_end().split_once(' ')?;
    Some((id.to_owned(), of.to_owned()))
}

/// Runs `change`. Where the uncommitted changes Git set aside for it do not fit back in, Git ends
/// as if all was well. This says then where they are.
pub(super) fn aside<T>(worktree: &Path, change: impl FnOnce() -> T) -> (T, Option<String>) {
    let before = newest(worktree);
    let done = change();
    let kept = newest(worktree).filter(|now| now.1 == "autostash" && Some(now) != before.as_ref());
    (done, kept.map(|(id, _)| safe_in_stash(&id)))
}

pub(super) fn safe_in_stash(id: &str) -> String {
    let id = &id[..id.len().min(10)];
    format!(
        "the uncommitted changes that it had set aside do not fit back in. They are safe in the stash as {id}. Settle the files that are in conflict now, or get the changes back later with git stash apply {id}."
    )
}

/// [`aside`], and a failure where they do not fit back in.
pub(super) fn uncommitted<T>(
    worktree: &Path,
    change: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let (done, kept) = aside(worktree, change);
    let Some(kept) = kept else {
        return done;
    };
    Err(io::Error::other(match done {
        Ok(_) => format!("Git finished, but {kept}"),
        // Whoever stopped it looks for them, too.
        Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
        Err(error) => format!("Git did not finish, and {kept}\n\n{error}"),
    }))
}

#[cfg(test)]
mod tests;
