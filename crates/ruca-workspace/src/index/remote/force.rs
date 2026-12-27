//! A force push the user agreed to. It is planned against the remote as it is now, shown with
//! the commits it replaces, and goes out only while both sides are still what was shown.
use super::{
    Online, asked, check_oid, checkout, config, lines, push_stopped, push_target, run_with,
    set_upstream, validate_remote,
};
use crate::{
    git,
    index::activity,
    invalid,
    lineage::branch::{ask, plain},
};
use std::{io, path::Path};

/// How many of the replaced commits a plan names.
pub const NAMED: usize = 8;

pub struct Plan {
    /// The checked-out branch, and the remote and the branch there it is pushed to.
    pub branch: String,
    pub remote: String,
    pub target: String,
    /// The target is the remote's default branch.
    pub default: bool,
    /// How many commits on the remote are not in the branch, and the latest of them.
    pub replaced: usize,
    pub latest: Vec<String>,
    /// They end where a shallow clone does, so there can be more of them.
    pub at_least: bool,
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
fn known_default(path: &Path, remote: &str, target: &str) -> bool {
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
    /// Commits that the user's own rebase, amend or reset took off the branch, and nothing of
    /// anyone else since. Only these may be pushed over.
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

/// Whether `seen` was in `branch`, now at `head`, until the user took it off. Git's own log of the
/// branch says so, so it holds after a restart and for what was done in a terminal. A commit that
/// someone else pushed was never in the branch.
///
/// A rebase and an amend put the commits back in another form. After anything else, such as a
/// reset, all of them must be the user's own.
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
    // Most often it is a commit of someone else, which one question settles.
    let mut reached = vec!["rev-list", "--max-count=1", seen, "--not"];
    reached.extend(moves.iter().map(|(id, _)| *id));
    reached.push("--");
    if !history(path, &reached)?.is_empty() {
        return Ok(false);
    }
    let mut kept = true;
    for pair in moves.windows(2) {
        let ((new, how), (old, _)) = (pair[0], pair[1]);
        let amended = how.starts_with("commit (amend)");
        if new == old || how.starts_with("commit") && !amended || within(old, new)?.is_some() {
            continue;
        }
        let rebased = how.contains(" (finish): refs/heads/")
            || how.starts_with("rebase finished: ")
            || how == "rewritten during rebase";
        kept &= amended || rebased;
        if within(seen, old)?.is_some() {
            return Ok(kept || own(path, head, seen)?);
        }
    }
    Ok(false)
}

/// Whether the user wrote all commits of `seen` that `head` has not.
fn own(path: &Path, head: &str, seen: &str) -> io::Result<bool> {
    let Some(email) = config(path, "user.email")?.filter(|email| !email.is_empty()) else {
        return Ok(false);
    };
    let not = format!("^{head}");
    let authors = history(
        path,
        &[
            "log",
            "--no-show-signature",
            "--format=%ae",
            seen,
            &not,
            "--",
        ],
    )?;
    Ok(authors
        .lines()
        .all(|author| author.eq_ignore_ascii_case(&email)))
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
    let destination = format!("refs/heads/{target}");
    let args = ["ls-remote", "--symref", "--", whom, "HEAD", &destination];
    let listed = asked(path, &args, |cmd| online.finish(cmd))?;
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
    let count = |only: Option<&str>| -> io::Result<usize> {
        let mut args = vec!["rev-list", "--count"];
        args.extend(only);
        args.extend([&*seen, &*ours, "--"]);
        let count = history(path, &args)?.parse();
        count.map_err(|_| invalid("Git could not count the commits."))
    };
    let replaced = count(None)?;
    if replaced > 0 && !rewritten(path, &branch, &head, &seen)? {
        return Err(invalid(format!(
            "{there} has commits that you did not take off {branch} yourself, so they are not replaced. Choose Pull to bring them in."
        )));
    }
    // Git takes the last commits a shallow clone has for first ones.
    let at_least = lines(path, &["rev-parse", "--is-shallow-repository"])? == "true"
        && count(Some("--max-parents=0"))? > 0;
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
        branch,
        remote,
        target,
        default,
        replaced,
        latest: latest.lines().map(str::to_owned).collect(),
        at_least,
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
            _ => error,
        })?;
        set_upstream(path, &self.branch, &self.remote, &destination);
        Ok(())
    }
}

#[cfg(test)]
pub(in crate::index) mod tests;
