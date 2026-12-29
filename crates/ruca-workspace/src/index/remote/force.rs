//! A force push the user agreed to. It is planned against the remote as it is now, shown with
//! the commits it replaces, and goes out only while both sides are still what was shown.
use super::{
    Online, asked, check_oid, checkout, lines, push_stopped, push_target, run_with, set_upstream,
    validate_remote,
};
use crate::{
    git,
    github::pull_fork,
    index::activity,
    invalid,
    lineage::branch::{ask, plain},
};
use std::{collections::HashSet, io, path::Path};

/// How many of the replaced commits a plan names.
pub const NAMED: usize = 8;

pub struct Plan {
    /// The checked-out branch, and the remote and the branch there it is pushed to.
    pub branch: String,
    pub remote: String,
    pub target: String,
    /// The repository on GitHub.com that takes the push, as `owner/name`.
    pub repository: Option<String>,
    /// The pull request that Ruca made the remote for, as `owner/name#7`.
    pub pull: Option<String>,
    /// The target is the remote's default branch.
    pub default: bool,
    /// How many commits on the remote are not in the branch, and the latest of them.
    pub replaced: usize,
    pub latest: Vec<String>,
    /// The one address the remote is pushed to.
    address: String,
    /// The commit the remote's branch is at, and the one checked out.
    seen: String,
    head: String,
}

fn commit(path: &Path, name: &str) -> io::Result<String> {
    let id = lines(
        path,
        &["rev-parse", "--verify", &format!("{name}^{{commit}}")],
    )?;
    check_oid(&id)?;
    Ok(id)
}

/// What Git reads from the history as the remote has it: a commit that is replaced or grafted
/// here can hide the ones a push takes away.
fn history(path: &Path, args: &[&str]) -> io::Result<String> {
    let out = plain(path).args(args).output()?;
    let text = git::checked(out)?;
    Ok(String::from_utf8_lossy(&text).trim_end().to_owned())
}

fn push_address(path: &Path, remote: &str) -> io::Result<String> {
    validate_remote(path, remote, true)?;
    lines(path, &["remote", "get-url", "--push", "--", remote])
}

/// The remote's default branch as last fetched, or the usual names.
pub(super) fn known_default(path: &Path, remote: &str, target: &str) -> bool {
    let head = format!("refs/remotes/{remote}/HEAD");
    match lines(path, &["symbolic-ref", "--quiet", &head]) {
        Ok(name) => name == format!("refs/remotes/{remote}/{target}"),
        Err(_) => matches!(target, "main" | "master"),
    }
}

/// What the remote has under the name that the branch is pushed to, as last fetched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Counterpart {
    #[default]
    None,
    /// Commits the branch builds on, or that someone else added.
    Shared,
    /// Commits that the user's own rebase, amend or reset took off the branch, and nothing that
    /// anyone else would lose. Only these may be pushed over.
    Rewritten,
    /// As that, but it is the remote's default branch.
    RewrittenDefault,
}

/// Looks at the checked-out branch without asking its remote.
pub fn counterpart(path: &Path) -> io::Result<Counterpart> {
    let (branch, remote, target) = push_target(path)?;
    let Ok(seen) = commit(path, &format!("refs/remotes/{remote}/{target}")) else {
        return Ok(Counterpart::None);
    };
    Ok(
        match rewritten(path, &branch, &commit(path, "HEAD")?, &seen)? {
            false => Counterpart::Shared,
            true if known_default(path, &remote, &target) => Counterpart::RewrittenDefault,
            true => Counterpart::Rewritten,
        },
    )
}

/// How far back the log of the branch is looked at.
const MOVES: &str = "--max-count=200";

/// Whether `seen` was in `branch`, now at `head`, until the user took it off, and nothing of anyone
/// else would go with it. Git's own log of the branch says so, so it holds after a restart and for
/// what was done in a terminal. A commit that someone else pushed since was never in the branch.
pub(super) fn rewritten(path: &Path, branch: &str, head: &str, seen: &str) -> io::Result<bool> {
    let within = |old: &str, new: &str| ask(path, &["merge-base", "--is-ancestor", old, new]);
    if within(seen, head)?.is_some() {
        return Ok(false);
    }
    let name = format!("refs/heads/{branch}");
    let log = [
        "log",
        "--walk-reflogs",
        "--no-show-signature",
        MOVES,
        "--format=%H %gs",
        &name,
        "--",
    ];
    // A repository can be set up to keep none.
    let log = history(path, &log).unwrap_or_default();
    let moves: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    if moves.is_empty() {
        return Ok(false);
    }
    // One question for all places the branch was at: which of them build on `seen`.
    let bottom = format!("^{seen}");
    let mut above = vec!["rev-list", "--ancestry-path", &bottom];
    above.extend(moves.iter().map(|(id, _)| *id));
    above.push("--");
    let above = history(path, &above)?;
    let above: HashSet<_> = above.lines().collect();
    let had = |(id, _): &(&str, &str)| *id == seen || above.contains(id);
    let Some(last) = moves.iter().position(had) else {
        return Ok(false);
    };
    for pair in moves[..=last].windows(2) {
        let ((new, how), (old, _)) = (pair[0], pair[1]);
        let rebased = how.starts_with("commit")
            || how.contains(" (finish): refs/heads/")
            || how.starts_with("rebase finished: ")
            || how == "rewritten during rebase";
        if !rebased && new != old && within(old, new)?.is_none() {
            return spares_others(path, head, seen, false);
        }
    }
    spares_others(path, head, seen, true)
}

/// Whether the commits of `seen` that `head` has not go on below where a shallow clone ends. Git
/// takes the last ones it has there for first ones, and rewrites them so.
fn cut_off(path: &Path, head: &str, seen: &str) -> io::Result<bool> {
    if lines(path, &["rev-parse", "--is-shallow-repository"])? != "true" {
        return Ok(false);
    }
    let not = format!("^{head}");
    let first = ["rev-list", "--max-parents=0", "--max-count=1", seen, &not];
    Ok(!history(path, &[&first[..], &["--"]].concat())?.is_empty())
}

/// Whether each commit of `seen` that `head` has not is the user's, or is in `head` in another form:
/// by the same author at the same time, as a rebase and an amend leave it. A rebase can also leave
/// out the commit of someone else. That it leaves out merges is its way, so they do not count if
/// the branch was only `rebased`.
fn spares_others(path: &Path, head: &str, seen: &str, rebased: bool) -> io::Result<bool> {
    let log = |of: &str, not: &str, format: &str| {
        let not = format!("^{not}");
        let show = ["log", "--no-show-signature", "--encoding=UTF-8", format];
        let merges = rebased.then_some("--no-merges");
        history(
            path,
            &[&show[..], merges.as_slice(), &[of, &not, "--"]].concat(),
        )
    };
    if cut_off(path, head, seen)? {
        return Ok(false);
    }
    // As Git would write it, and not where it only guesses.
    let me = ["-c", "user.useConfigOnly=true", "var", "GIT_AUTHOR_IDENT"];
    let me = history(path, &me).unwrap_or_default();
    let me = me.rsplit_once(' ').and_then(|(me, _)| me.rsplit_once(' '));
    let me = me.map(|(me, _)| me).filter(|me| !me.ends_with("<>"));
    let mine = |who: &str| me.is_some_and(|me| who.eq_ignore_ascii_case(me));
    let gone = log(seen, head, "--format=%an <%ae>%x00%at%x00%cn <%ce>")?;
    let others = gone.lines().filter_map(|commit| {
        // Someone else can have rebased a commit of the user.
        let (written, committer) = commit.rsplit_once('\0')?;
        let (author, _) = written.split_once('\0')?;
        (!mine(author) || !mine(committer)).then_some(written)
    });
    let others: Vec<_> = others.collect();
    if others.is_empty() {
        return Ok(true);
    }
    let there = log(head, seen, "--format=%an <%ae>%x00%at")?;
    let mut there: Vec<_> = there.lines().collect();
    Ok(others.iter().all(|commit| {
        let at = there.iter().position(|there| there == commit);
        at.map(|at| there.swap_remove(at)).is_some()
    }))
}

/// Asks the remote where its branch is. A plan is refused where that is not what was last
/// fetched, so that what it replaces can be looked at first. `online` can stop the question.
pub fn plan(path: &Path, online: &Online) -> io::Result<Plan> {
    checkout(path)?;
    activity::no_am(path, "pushing")?;
    let (branch, remote, target) = push_target(path)?;
    let address = push_address(path, &remote)?;
    // What counts is the place that is pushed to, where the remote is fetched from another one.
    let apart = lines(path, &["remote", "get-url", "--", &remote])? != address;
    let whom = if apart { &address } else { &remote };
    let there = format!("{remote}/{target}");
    let seen = commit(path, &format!("refs/remotes/{there}")).map_err(|_| {
        invalid(format!(
            "{there} has not been fetched. Choose Fetch, or Push for a new branch."
        ))
    })?;
    pull_fork::check(path, &remote, &target, Some(online))?;
    let destination = format!("refs/heads/{target}");
    let args = ["ls-remote", "--symref", "--", whom, "HEAD", &destination];
    online.await_shell()?;
    let listed = asked(path, &args, |cmd, said| online.finish(cmd, said))?;
    let find = |name: &str| {
        let mut rows = listed.lines().filter_map(|row| row.split_once('\t'));
        rows.find(|(id, of)| *of == name && !id.starts_with("ref: "))
    };
    match find(&destination) {
        Some((now, _)) if now == seen => {}
        Some(_) => {
            let first = if apart {
                "It is pushed to another address than it is fetched from: look at what is there first."
            } else {
                "Choose Fetch, look at what is there now, and try again."
            };
            return Err(invalid(format!(
                "{there} is not where it was last fetched. {first}"
            )));
        }
        None => {
            return Err(invalid(format!(
                "{remote} has no branch {target} any more, so there is nothing to replace. Choose Push."
            )));
        }
    }
    let default = listed
        .lines()
        .find_map(|row| row.strip_prefix("ref: ")?.strip_suffix("\tHEAD"));
    let default = default.map_or_else(
        || known_default(path, &remote, &target),
        |name| name == destination,
    );
    let head = commit(path, "HEAD")?;
    let ours = format!("^{head}");
    let replaced = history(path, &["rev-list", "--count", &seen, &ours, "--"])?;
    let replaced: usize = replaced
        .parse()
        .map_err(|_| invalid("Git could not count the commits."))?;
    if cut_off(path, &head, &seen)? {
        return Err(invalid(format!(
            "This is a shallow clone, and {there} can have older commits that it does not know and that would be replaced too. Get them first with git fetch --unshallow."
        )));
    }
    if replaced > 0 && !rewritten(path, &branch, &head, &seen)? {
        return Err(invalid(format!(
            "{there} has commits of someone else, or some that were never in {branch}, so they are not replaced. Choose Pull to bring them in."
        )));
    }
    let latest = history(
        path,
        &[
            "log",
            "--no-show-signature",
            "--no-color",
            "--encoding=UTF-8",
            "--format=%h %an: %s",
            &format!("--max-count={NAMED}"),
            &seen,
            &ours,
            "--",
        ],
    )?;
    Ok(Plan {
        pull: pull_fork::pull_of(path, &remote)?,
        branch,
        remote,
        target,
        default,
        replaced,
        latest: latest.lines().map(str::to_owned).collect(),
        repository: crate::github::repository_name(&address),
        address,
        seen,
        head,
    })
}

impl Plan {
    /// Refuses once the checkout, or the place it is pushed to, is not the one the plan was
    /// shown for.
    pub fn check(&self, path: &Path) -> io::Result<()> {
        let now = push_target(path)?;
        let shown = (&self.branch, &self.remote, &self.target);
        if (&now.0, &now.1, &now.2) != shown || commit(path, "HEAD")? != self.head {
            return Err(invalid(format!(
                "{} changed since it was shown, so nothing was done. Choose the force push again.",
                self.branch
            )));
        }
        self.check_address(path)
    }

    fn check_address(&self, path: &Path) -> io::Result<()> {
        if push_address(path, &self.remote)? == self.address {
            return Ok(());
        }
        Err(invalid(format!(
            "{} is pushed to another address than when it was shown, so nothing was pushed. Choose the force push again.",
            self.remote
        )))
    }

    /// Pushes the branch, with what was committed on it since. The remote refuses where its
    /// branch is not at the commit that was shown. As for [`super::transfer_online`], an error of
    /// the kind `Interrupted` says how things are after `online` stopped it.
    pub fn send(&self, path: &Path, online: &Online) -> io::Result<()> {
        checkout(path)?;
        let _mutation = activity::begin(path)?;
        activity::no_am(path, "pushing")?;
        self.check_address(path)?;
        pull_fork::check(path, &self.remote, &self.target, Some(online))?;
        let ours = commit(path, &format!("refs/heads/{}", self.branch))?;
        // Then it replaces no commit that was not counted.
        if history(path, &["merge-base", "--is-ancestor", &self.head, &ours]).is_err() {
            return Err(invalid(format!(
                "{} no longer builds on what was shown, so it was not pushed.",
                self.branch
            )));
        }
        #[cfg(test)]
        tests::BEFORE_PUSH.with_borrow(|race| race.iter().for_each(|race| race()));
        let destination = format!("refs/heads/{}", self.target);
        run_with(
            path,
            &[
                "push",
                "--no-follow-tags",
                "--recurse-submodules=no",
                &format!("--force-with-lease={destination}:{}", self.seen),
                "--",
                &self.remote,
                // By its ID: the branch can move again right after it was looked at.
                &format!("{ours}:{destination}"),
            ],
            Some(online),
        )
        .map_err(|error| match error.kind() {
            kind @ io::ErrorKind::Interrupted => {
                io::Error::new(kind, push_stopped(&self.target, &self.remote))
            }
            _ => pull_fork::not_pushed(path, &self.remote, error),
        })?;
        set_upstream(path, &self.branch, &self.remote, &destination);
        Ok(())
    }
}

#[cfg(test)]
pub(in crate::index) mod tests;
