//! Deletes the branch of a worktree that is gone, as `git branch -d` does and never by force: one
//! whose every commit is in the branch its project merges into. The others are in `unmerged`. What
//! was shown is the approval: all of it is read again right before.
use super::*;
use crate::{comparison, index::activity, local_base};
use std::{io::Write, process::Command};

mod unmerged;
pub use unmerged::{Pull, UnmergedBranch};

const CHANGED: &str = "it was changed since it was shown, or is in use. Look at it in Git first";

/// A branch whose every commit stays without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergedBranch {
    pub name: String,
    /// The commit it was shown at.
    pub head: String,
    /// The branch that has every commit of it.
    pub base: String,
    /// Commits that were in it before and that only its log still has. The log goes with it.
    pub logged: u64,
    /// What has to happen before it can go.
    pub first: Option<String>,
}

/// Whether `reference` is `branch`, or a copy of it on a remote, whose name may have slashes.
/// Case does not count, as some file systems have none.
fn copies(reference: &str, branch: &str) -> bool {
    let (reference, branch) = (reference.to_lowercase(), branch.to_lowercase());
    reference == format!("refs/heads/{branch}")
        || reference.starts_with("refs/remotes/") && reference.ends_with(&format!("/{branch}"))
}

/// Git that sees the commits as they are: one that is replaced or grafted can look merged.
pub(crate) fn plain(repo: &Path) -> Command {
    unreplaced(comparison::command(repo))
}

pub(super) fn unreplaced(mut command: Command) -> Command {
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_GRAFT_FILE", "/dev/null");
    command
}

/// What Git printed, or None when it ended with 1, its answer for "no" or "nothing".
pub(crate) fn ask(repo: &Path, args: &[&str]) -> io::Result<Option<String>> {
    let out = plain(repo).args(args).output()?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    Ok(Some(
        String::from_utf8_lossy(&git::checked(out)?).trim().into(),
    ))
}

/// How many commits only the log of the worktree at `path` has, which goes with it: as after work
/// on a detached HEAD that was left again. The logs of branches and of the stash stay. `path` can
/// also be Git's own folder for the worktree.
pub(super) fn only_in_own_log(repo: &Path, path: &Path, head: Option<&str>) -> io::Result<u64> {
    // Seen from `repo`, the logs are those of all refs and of its own HEAD.
    let mut others = vec!["--single-worktree", "--reflog"];
    others.extend(head);
    only_logged((path, "HEAD"), repo, &others)
}

/// How many commits the log of a name, as it is in a checkout, has that no ref and none of
/// `others` has, as after an amend or a reset.
fn only_logged(log: (&Path, &str), repo: &Path, others: &[&str]) -> io::Result<u64> {
    let log = ask(log.0, &["rev-list", "-g", log.1, "--"])?.unwrap_or_default();
    let mut child = plain(repo)
        .args(["rev-list", "--count", "--stdin", "--not", "--glob=refs/*"])
        .args(others)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // A Git that stopped reading says why on stderr.
    let _ = child
        .stdin
        .take()
        .expect("piped Git input")
        .write_all(log.as_bytes());
    let count = git::checked(child.wait_with_output()?)?;
    let count = git::git_line(&count)?.parse();
    count.map_err(io::Error::other)
}

/// How many commits up to `head` the base does not have.
fn beyond(repo: &Path, head: &str, target: &cleanup::Target) -> io::Result<u64> {
    let range = format!("{}..{head}", target.commit);
    let count = ask(repo, &["rev-list", "--count", &range])?.unwrap_or_default();
    count.parse().map_err(io::Error::other)
}

fn commit(repo: &Path, name: &str) -> io::Result<Option<String>> {
    ask(repo, &["rev-parse", "--verify", "--quiet", name])
}

/// Why a branch waits for `other`.
fn based(other: &str) -> String {
    format!("{other} is based on it. Delete that first, or give it another base")
}

/// The branches that never go: what each remote and the main checkout start from, and the base.
fn mains(repo: &Path, target: &cleanup::Target) -> io::Result<impl Fn(&str) -> bool + use<>> {
    let configured = ask(repo, &["config", "--get", "init.defaultBranch"])?;
    // The default branch of each remote, and a branch that is only another name of this one.
    let aliased = [
        "for-each-ref",
        "--format=%(symref)",
        "refs/heads/",
        "refs/remotes/",
    ];
    let mut references = ask(repo, &aliased)?.unwrap_or_default();
    // The main checkout has it checked out. A bare repository only starts worktrees from it.
    let main = ask(repo, &["symbolic-ref", "--quiet", "HEAD"])?;
    for reference in main.iter().chain([&target.reference]) {
        references += &format!("\n{reference}");
    }
    Ok(move |name: &str| {
        let mut names = ["main", "master"].into_iter().chain(configured.as_deref());
        let named = names.any(|main| main.eq_ignore_ascii_case(name));
        named || references.lines().any(|reference| copies(reference, name))
    })
}

impl Store {
    /// The project's base, when the branch `name` at `head` may be deleted at all, and a branch
    /// that follows it and so has to go first. None for the default branch, and for one in use,
    /// except by the worktree `own`.
    fn deletable(
        &self,
        p: &Project,
        name: &str,
        head: &str,
        own: Option<&Path>,
    ) -> io::Result<Option<(cleanup::Target, Option<String>)>> {
        let (repo, full) = (&p.path, format!("refs/heads/{name}"));
        let Some(target) = self.cleanup_target(p) else {
            return Ok(None);
        };
        let free = match local_base::usage(repo, &full)? {
            local_base::Use::Free => own.is_none(),
            local_base::Use::CheckedOut(Some(owner)) => {
                own.is_some_and(|own| crate::canonical_path(&owner).is_ok_and(|o| o == own))
            }
            _ => false,
        };
        if mains(repo, &target)?(name)
            || !free
            || local_base::symbolic(repo, &full) != Some(false)
            || commit(repo, &full)?.as_deref() != Some(head)
        {
            return Ok(None);
        }
        let format = "--format=%(refname:lstrip=2) %(upstream)";
        let branches = ask(repo, &["for-each-ref", format, "refs/heads/"])?.unwrap_or_default();
        let mut branches = branches
            .lines()
            .map(|line| line.split_once(' ').unwrap_or((line, "")));
        // A disk that ignores case finds it under other spellings, too, which Git's lists do not.
        if !branches.clone().any(|(listed, _)| listed == name) {
            return Ok(None);
        }
        // There, Git can keep both in one file once one of them is packed, and deletes both as one.
        let folded = name.to_lowercase();
        let twin = |other: &str| other != name && other.to_lowercase() == folded;
        if branches.clone().any(|(listed, _)| twin(listed)) {
            return Ok(None);
        }
        let first = branches.find(|(other, upstream)| *upstream == full && *other != name);
        Ok(Some((target, first.map(|(other, _)| based(other)))))
    }

    /// The branch `name` at `head`, when no commit is lost with it: the project's base has them
    /// all. None for any other, for one that cannot go at all, and for one whose remote state is
    /// not known. A worktree that has it checked out is `own`.
    pub fn merged_branch(
        &self,
        p: &Project,
        name: &str,
        head: &str,
        own: Option<&Path>,
    ) -> io::Result<Option<MergedBranch>> {
        let (repo, full) = (&p.path, format!("refs/heads/{name}"));
        let Some((target, follows)) = self.deletable(p, name, head, own)? else {
            return Ok(None);
        };
        if beyond(repo, head, &target)? != 0 {
            return Ok(None);
        }
        let upstream = ["for-each-ref", "--format=%(upstream)", &full];
        let upstream = ask(repo, &upstream)?.unwrap_or_default();
        let tip = match &*upstream {
            // Git follows a remote branch here that it keeps no copy of.
            "" if ask(repo, &["config", "--get", &format!("branch.{name}.merge")])?.is_some() => {
                return Ok(None);
            }
            "" => None,
            upstream => match commit(repo, &format!("{upstream}^{{commit}}"))? {
                // Deleted on the remote, as after a merged pull request.
                None if !local_base::absent(repo, upstream) => return Ok(None),
                tip => tip,
            },
        };
        // What `git branch -d` itself asks.
        let judge = tip.as_deref().unwrap_or("HEAD");
        let first = if follows.is_some() {
            follows
        } else if local_base::ancestor(repo, head, judge).unwrap_or(false) {
            None
        } else {
            let (lacks, way) = match upstream.strip_prefix("refs/remotes/") {
                Some(copy) if tip.is_some() => (copy.to_owned(), "Push the branch first"),
                _ if tip.is_some() => (upstream.replace("refs/heads/", ""), "Update that first"),
                _ => {
                    let on = ask(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
                    let on = on.as_deref().unwrap_or("the commit checked out");
                    let place = format!("{on} in {}", repo.display());
                    (place, "Update that first")
                }
            };
            Some(format!("{lacks} does not have all its commits. {way}"))
        };
        Ok(Some(MergedBranch {
            name: name.to_owned(),
            head: head.to_owned(),
            base: target.short().to_owned(),
            logged: only_logged((repo, &full), repo, &[])?,
            first,
        }))
    }

    /// Deletes a branch no worktree has any more, if all that was `shown` of it still holds. Git
    /// then checks it itself.
    pub fn delete_merged_branch(&self, p: &Project, shown: &MergedBranch) -> io::Result<()> {
        let _mutation = activity::begin_in(self.profile_dir(), &p.path)?;
        match self.merged_branch(p, &shown.name, &shown.head, None)? {
            Some(MergedBranch {
                first: Some(first), ..
            }) => return Err(invalid(first)),
            Some(now) if now == *shown => (),
            // Someone else was first.
            _ if local_base::absent(&p.path, &format!("refs/heads/{}", shown.name)) => {
                return Ok(());
            }
            _ => return Err(invalid(CHANGED)),
        }
        #[cfg(test)]
        tests::BEFORE_DELETE.with_borrow(|race| race.iter().for_each(|race| race()));
        let whole = format!("core.abbrev={}", shown.head.len());
        let out = comparison::command(&p.path)
            .args(local_base::NO_HOOKS)
            .args(["-c", &whole, "-c", "advice.forceDeleteBranch=false"])
            .args(["branch", "-d", "--", &shown.name])
            .output()?;
        let said = git::checked(out).map_err(|e| {
            io::Error::other(format!(
                "{e}. Resolve that, then run git branch -d {} in {}",
                shown.name,
                p.path.display()
            ))
        })?;
        // Git takes no commit to compare with, but names the one the branch was at.
        let said = String::from_utf8_lossy(&said);
        let was = said
            .rsplit_once("(was ")
            .and_then(|(_, r)| r.split(')').next());
        if let Some(was) = was.filter(|was| *was != shown.head) {
            let full = format!("refs/heads/{}", shown.name);
            let none = "0".repeat(was.len());
            git::checked(
                comparison::command(&p.path)
                    .args(local_base::NO_HOOKS)
                    .args(["update-ref", &full, was, &none])
                    .output()?,
            )?;
            return Err(invalid(
                "it moved to another commit at the last moment. Look at it in Git first",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
