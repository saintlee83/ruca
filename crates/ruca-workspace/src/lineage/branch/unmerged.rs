//! The branch of a worktree with commits that the project's base does not have. GitHub can have
//! merged them all the same, by a squash or a rebase. Any other goes only when the user says so,
//! after seeing what is lost.
use super::*;
use crate::{
    github::merged,
    local_base::{NO_HOOKS, Write as Written},
};

/// How many of the commits that would be lost are named.
const NAMED: &str = "--max-count=3";

/// What GitHub says of the pull request of a branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pull {
    /// It can be asked, or has not answered yet.
    Asked,
    /// It could not be asked, as without a sign-in or for a project that is elsewhere.
    Unknown,
    /// None was merged that ends with the branch's last commit.
    None,
    /// This one was, into the branch `into`.
    Merged { number: u64, into: String },
}

/// A branch that its base lacks commits of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnmergedBranch {
    pub name: String,
    /// The commit it was shown at. What GitHub says is about this one.
    pub head: String,
    pub base: String,
    /// How many commits of it the base lacks.
    pub beyond: u64,
    pub pull: Pull,
    /// How many no other branch, tag, remote branch or stash has, and the newest of them.
    pub lost: u64,
    pub newest: Vec<String>,
    /// Commits that were in it before and that only its log still has. The log goes with it.
    pub logged: u64,
    /// What has to happen before it can go.
    pub first: Option<String>,
}

impl UnmergedBranch {
    /// Asks GitHub. It can take a while to answer.
    pub fn ask(&self, p: &Project) -> Pull {
        match merged::find(&p.path, &self.names(p), &self.head) {
            Ok(Some((number, into))) => Pull::Merged { number, into },
            Ok(None) => Pull::None,
            Err(_) => Pull::Unknown,
        }
    }

    /// What its pull request can call it: the remote branch it follows can have another name.
    fn names(&self, p: &Project) -> Vec<String> {
        let merge = format!("branch.{}.merge", self.name);
        let merge = ask(&p.path, &["config", "--get", &merge]).unwrap_or_default();
        let other = merge.as_deref().and_then(|m| m.strip_prefix("refs/heads/"));
        let mut names = vec![self.name.clone()];
        names.extend(other.filter(|other| *other != self.name).map(str::to_owned));
        names
    }

    pub fn was_merged(&self) -> bool {
        matches!(self.pull, Pull::Merged { .. })
    }
}

/// A local branch that was made from the one at `head` and went on.
fn built_on(repo: &Path, head: &str, target: &cleanup::Target) -> io::Result<Option<String>> {
    let main = mains(repo, target)?;
    let format = "--format=%(objectname) %(refname:lstrip=2)";
    let args = ["for-each-ref", "--contains", head, format, "refs/heads/"];
    let having = ask(repo, &args)?.unwrap_or_default();
    for (tip, name) in having.lines().filter_map(|line| line.split_once(' ')) {
        // One that only merged it in has it on another line.
        let line = ["rev-list", "--first-parent", tip, "--not", &target.commit];
        let on = |line: String| line.lines().any(|commit| commit == head);
        // A default branch took it in, which is no reason to delete that first.
        if tip != head && !main(name) && ask(repo, &line)?.is_some_and(on) {
            return Ok(Some(name.to_owned()));
        }
    }
    Ok(None)
}

impl Store {
    /// The branch `name` at `head`, when the project's base lacks commits of it. None for one that
    /// cannot go at all. A worktree that has it checked out is `own`. GitHub is not asked yet.
    pub fn unmerged_branch(
        &self,
        p: &Project,
        name: &str,
        head: &str,
        own: Option<&Path>,
    ) -> io::Result<Option<UnmergedBranch>> {
        let found = self.read_unmerged(p, name, head, own)?;
        Ok(found.filter(|branch| branch.beyond > 0))
    }

    fn read_unmerged(
        &self,
        p: &Project,
        name: &str,
        head: &str,
        own: Option<&Path>,
    ) -> io::Result<Option<UnmergedBranch>> {
        let repo = &p.path;
        let Some((target, follows)) = self.deletable(p, name, head, own)? else {
            return Ok(None);
        };
        let beyond = beyond(repo, head, &target)?;
        let first = match follows {
            // What the base has is in every branch made from that since.
            None if beyond > 0 => built_on(repo, head, &target)?.map(|other| based(&other)),
            follows => follows,
        };
        let elsewhere = force::elsewhere(Some(name));
        let elsewhere = elsewhere.iter().map(String::as_str);
        let alone = |args: &[&str]| {
            let args = args.iter().copied().chain([head]).chain(elsewhere.clone());
            Ok::<_, io::Error>(ask(repo, &args.collect::<Vec<_>>())?.unwrap_or_default())
        };
        let lost = alone(&["rev-list", "--count"])?.parse();
        let show = ["log", "--no-show-signature", "--no-color", "--no-notes"];
        let how = ["--encoding=UTF-8", "--format=%h %s", NAMED];
        let newest = alone(&[&show[..], &how].concat())?;
        Ok(Some(UnmergedBranch {
            name: name.to_owned(),
            head: head.to_owned(),
            base: target.short().to_owned(),
            beyond,
            pull: if merged::there(repo) {
                Pull::Asked
            } else {
                Pull::Unknown
            },
            lost: lost.map_err(io::Error::other)?,
            newest: newest.lines().map(str::to_owned).collect(),
            logged: only_logged((repo, &format!("refs/heads/{name}")), repo, &[])?,
            first,
        }))
    }

    /// Deletes a branch no worktree has any more, if it is still at the commit it was `shown` at
    /// and no more is lost with it.
    pub fn delete_unmerged_branch(&self, p: &Project, shown: &UnmergedBranch) -> io::Result<()> {
        let (repo, name, head) = (&p.path, &shown.name, &shown.head);
        let full = format!("refs/heads/{name}");
        let _mutation = activity::begin_in(self.profile_dir(), repo)?;
        match self.read_unmerged(p, name, head, None)? {
            Some(UnmergedBranch {
                first: Some(first), ..
            }) => return Err(invalid(first)),
            Some(now)
                if (shown.was_merged() || now.lost <= shown.lost) && now.logged <= shown.logged => {
            }
            // Someone else was first.
            _ if local_base::absent(repo, &full) => return Ok(()),
            _ => return Err(invalid(CHANGED)),
        }
        let delete = ["update-ref", "--no-deref", "-d", &full, head];
        match local_base::write_unless_in_use(repo, &full, &delete, None) {
            Written::Done => (),
            Written::InUse => return Err(invalid("it is in use now")),
            _ if local_base::absent(repo, &full) => return Ok(()),
            _ if commit(repo, &full)?.as_ref() != Some(head) => {
                return Err(invalid(
                    "it moved to another commit at the last moment. Look at it in Git first",
                ));
            }
            Written::Failed(why) => {
                let (why, place) = (why.trim(), repo.display());
                return Err(io::Error::other(format!(
                    "{why}. Resolve that, then run git branch -D {name} in {place}"
                )));
            }
            Written::Lost => return Err(invalid("Git did not say whether it deleted it")),
        }
        // Git has no lock against a checkout, which would be left without a commit.
        if !matches!(local_base::in_use(repo, &full), Ok(false)) {
            let none = "0".repeat(head.len());
            let mut back = comparison::command(repo);
            back.args(NO_HOOKS)
                .args(["update-ref", "--no-deref", &full, head, &none]);
            git::checked(back.output()?).map_err(|e| {
                let what = "it was checked out at the last moment, and Git could not put it back";
                io::Error::other(format!("{what} at {head}: {e}"))
            })?;
            return Err(invalid("it was checked out at the last moment"));
        }
        // As `git branch -d` does. Most branches have settings, and Git refuses for one without.
        let settings = format!("branch.{name}");
        let _ = comparison::command(repo)
            .args(["config", "--local", "--remove-section", &settings])
            .output();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
