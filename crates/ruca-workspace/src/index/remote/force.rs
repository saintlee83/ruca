//! A force push the user agreed to. It is planned against the remote as it is now, shown with
//! the commits it replaces, and goes out only while both sides are still what was shown.
use super::{check_oid, checkout, lines, push_target, run, validate_remote};
use crate::{git, invalid};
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
    /// A shallow clone ends before the two histories meet, so there can be more of them.
    pub at_least: bool,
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

/// The remote's default branch as last fetched, or the usual names.
fn known_default(path: &Path, remote: &str, target: &str) -> bool {
    let head = format!("refs/remotes/{remote}/HEAD");
    match lines(path, &["symbolic-ref", "--quiet", &head]) {
        Ok(name) => name == format!("refs/remotes/{remote}/{target}"),
        Err(_) => matches!(target, "main" | "master"),
    }
}

/// Whether the checked-out branch has a fetched counterpart on its remote that is not the
/// remote's default branch. The remote is not asked.
pub fn offered(path: &Path) -> io::Result<bool> {
    let (_, remote, target) = push_target(path)?;
    Ok(!known_default(path, &remote, &target)
        && commit(path, &format!("refs/remotes/{remote}/{target}")).is_ok())
}

/// Asks the remote where its branch is. A plan is refused where that is not what was last
/// fetched, so that what it replaces can be looked at first.
pub fn plan(path: &Path) -> io::Result<Plan> {
    checkout(path)?;
    let (branch, remote, target) = push_target(path)?;
    validate_remote(path, &remote, false)?;
    validate_remote(path, &remote, true)?;
    let there = format!("{remote}/{target}");
    let seen = commit(path, &format!("refs/remotes/{there}")).map_err(|_| {
        invalid(format!(
            "{there} has not been fetched. Choose Fetch, or Push for a new branch."
        ))
    })?;
    let destination = format!("refs/heads/{target}");
    let listed = lines(
        path,
        &["ls-remote", "--symref", "--", &remote, "HEAD", &destination],
    )
    .map_err(|_| {
        io::Error::other(format!(
            "Could not ask {remote} for its branches. Check the network and your access."
        ))
    })?;
    let find = |name: &str| {
        let mut rows = listed.lines().filter_map(|row| row.split_once('\t'));
        rows.find(|(id, of)| *of == name && !id.starts_with("ref: "))
    };
    match find(&destination) {
        Some((now, _)) if now == seen => {}
        Some(_) => {
            return Err(invalid(format!(
                "{there} is not where it was last fetched. Choose Fetch, look at what is there now, and try again."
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
    let replaced = lines(path, &["rev-list", "--count", &seen, &ours, "--"])?
        .parse()
        .map_err(|_| invalid("Git could not count the commits."))?;
    let at_least = lines(path, &["rev-parse", "--is-shallow-repository"])? == "true"
        && lines(path, &["merge-base", &seen, &head]).is_err();
    let latest = lines(
        path,
        &[
            "log",
            "--no-show-signature",
            "--no-color",
            "--format=%h %an: %s",
            &format!("--max-count={NAMED}"),
            &seen,
            &ours,
            "--",
        ],
    );
    Ok(Plan {
        branch,
        remote,
        target,
        default,
        replaced,
        // The number stands for them where a subject is not UTF-8.
        latest: latest
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect(),
        at_least,
        seen,
        head,
    })
}

impl Plan {
    /// Refuses once the checkout is not the one the plan was shown for.
    pub fn check(&self, path: &Path) -> io::Result<()> {
        let now = push_target(path)?;
        let shown = (&self.branch, &self.remote, &self.target);
        if (&now.0, &now.1, &now.2) != shown || commit(path, "HEAD")? != self.head {
            return Err(invalid(format!(
                "{} changed since it was shown, so nothing was done. Choose the force push again.",
                self.branch
            )));
        }
        Ok(())
    }

    /// Pushes the branch, with what was committed on it since. The remote refuses where its
    /// branch is not at the commit that was shown.
    pub fn send(&self, path: &Path) -> io::Result<()> {
        checkout(path)?;
        let _mutation = super::super::activity::begin(path)?;
        validate_remote(path, &self.remote, true)?;
        let local = format!("refs/heads/{}", self.branch);
        let ours = commit(path, &local)?;
        // Then it replaces no commit that was not counted.
        let follows = git::git(path)
            .args(["merge-base", "--is-ancestor", &self.head, &ours])
            .output()?;
        if !follows.status.success() {
            return Err(invalid(format!(
                "{} no longer builds on what was shown, so it was not pushed.",
                self.branch
            )));
        }
        let destination = format!("refs/heads/{}", self.target);
        run(
            path,
            &[
                "push",
                "--set-upstream",
                "--no-follow-tags",
                "--recurse-submodules=no",
                &format!("--force-with-lease={destination}:{}", self.seen),
                "--",
                &self.remote,
                &format!("{local}:{destination}"),
            ],
        )
        .map_err(|error| {
            io::Error::other(format!(
                "{error} {0}/{1} is only replaced while it is where it was shown. If it moved, choose Fetch and look at it first.",
                self.remote, self.target
            ))
        })
    }
}

#[cfg(test)]
mod tests;
