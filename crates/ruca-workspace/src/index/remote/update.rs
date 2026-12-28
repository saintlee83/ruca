//! Brings a branch that was just fetched into the one that is checked out: as the user's Git
//! settings say, or as the user chose. Where neither says how, nothing is done.
use super::{
    Online, PULL_DIVERGED, PULL_REWRITTEN, branch, check_oid, config, force, lines, push_target,
    run_local,
};
use crate::{
    git,
    index::{
        activity, keep,
        stopping::{Doing, watched},
    },
    invalid,
    local_base::ancestor,
};
use std::{
    fs,
    io::{self, Write as _},
    path::Path,
    process::Stdio,
};

/// How two branches that have both moved on are brought together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bring {
    /// As Git's settings say, or not at all.
    Configured,
    Merge,
    Rebase,
}

/// What `git pull` goes by. A yes or no is `true` or `false`, however it is written.
struct Settings {
    rebase: Option<String>,
    pull_ff: Option<String>,
    merge_ff: Option<String>,
}

fn setting(path: &Path, key: &str) -> io::Result<Option<String>> {
    let mut read = git::git(path);
    let out = read
        .args(["config", "--type=bool", "--get", key])
        .output()?;
    match out.status.code() {
        Some(0) => Ok(Some(git::git_line(&out.stdout)?.trim().to_owned())),
        Some(1) => Ok(None),
        // It is a word.
        _ => config(path, key),
    }
}

impl Settings {
    fn read(path: &Path, branch: &str) -> io::Result<Self> {
        let rebase = match setting(path, &format!("branch.{branch}.rebase"))? {
            None => setting(path, "pull.rebase")?,
            set => set,
        };
        Ok(Self {
            rebase,
            pull_ff: setting(path, "pull.ff")?,
            merge_ff: setting(path, "merge.ff")?,
        })
    }

    /// The Git command, in the order in which `git pull` looks at them. None where they do not
    /// say how, forbid it, or ask for an interactive rebase, which has no place to be edited.
    fn command(&self) -> io::Result<Option<Vec<&'static str>>> {
        let pull_ff = self.pull_ff.as_deref();
        let rebase = self.rebase.as_deref();
        if pull_ff == Some("only") || rebase.is_none() && pull_ff.is_none() {
            return Ok(None);
        }
        let unknown = |value: &str, what: &str| {
            Err(invalid(format!(
                "Git does not know the value {value} that is set for {what} on a pull."
            )))
        };
        if let Some(other) = pull_ff.filter(|ff| !["true", "false"].contains(ff)) {
            return unknown(other, "fast-forwards");
        }
        Ok(match rebase {
            Some("true") => Some(vec!["rebase"]),
            Some("merges" | "m") => Some(vec!["rebase", "--rebase-merges"]),
            Some("interactive" | "i") => None,
            None | Some("false") => match pull_ff.or(self.merge_ff.as_deref()) {
                Some("only") => None,
                Some("false") => Some(vec!["merge", "--no-ff"]),
                _ if pull_ff.is_some() => Some(vec!["merge", "--ff"]),
                // The branch can have options of its own for `git merge`, which reads them.
                _ => Some(vec!["merge"]),
            },
            Some(other) => return unknown(other, "rebasing"),
        })
    }

    /// Whether even a branch that is only behind gets a merge commit.
    fn always_merges(&self) -> bool {
        matches!(self.rebase.as_deref(), None | Some("false"))
            && self
                .pull_ff
                .as_ref()
                .or(self.merge_ff.as_ref())
                .is_some_and(|ff| ff == "false")
    }
}

/// The record of the fetch: the ID of the commit, and the branch with where it came from.
fn fetched(path: &Path, dest: &str) -> io::Result<(String, String)> {
    let file = lines(path, &["rev-parse", "--git-path", "FETCH_HEAD"])?;
    let text = fs::read(path.join(file))?;
    let text = String::from_utf8_lossy(&text);
    let of = format!("branch '{dest}' of ");
    let ours = |line: &&str| {
        line.splitn(3, '\t')
            .nth(2)
            .is_some_and(|name| name.starts_with(&of))
    };
    let line = text.lines().find(ours);
    // Another fetch can have written the file anew.
    let line = line.ok_or_else(|| invalid("Another fetch came in between. Try again."))?;
    let id = line.split('\t').next().unwrap_or_default();
    check_oid(id)?;
    Ok((id.to_owned(), line.to_owned()))
}

/// The message `git pull` gives its merge, with the name of the branch and not an ID.
fn message(path: &Path, record: &str) -> io::Result<String> {
    let mut words = git::git(path);
    words
        .args(["fmt-merge-msg", "--no-log"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = words.spawn()?;
    let mut input = child.stdin.take().expect("a pipe");
    let written = writeln!(input, "{record}");
    drop(input);
    let text = git::checked(child.wait_with_output()?)?;
    written?;
    Ok(String::from_utf8_lossy(&text).trim().to_owned())
}

pub(super) fn bring_in(
    path: &Path,
    current: &str,
    (remote, dest): (&str, &str),
    how: Bring,
    online: Option<&Online>,
) -> io::Result<()> {
    let (theirs, record) = fetched(path, dest)?;
    // The fetch can take long, and an agent or a terminal goes on meanwhile.
    if branch(path).ok().as_deref() != Some(current) {
        return Err(invalid(format!(
            "{current} is not checked out any more, so nothing was pulled."
        )));
    }
    // As `git pull` does. Git would forget a merge that is not finished as it rebases.
    activity::nothing_stopped(path)?;
    let forward = [
        "pull",
        "--no-recurse-submodules",
        "--ff-only",
        "--",
        ".",
        &theirs,
    ];
    let bring = |doing, args: &[&str]| {
        watched(path, online, doing, || {
            keep::uncommitted(path, || run_local(path, args, online))
        })
    };
    let ours = lines(path, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]);
    let Ok(ours) = ours else {
        return bring(Doing::Bring("pull", "pulled"), &forward);
    };
    if ancestor(path, &theirs, &ours)? {
        return Ok(());
    }
    let settings = Settings::read(path, current)?;
    let mut command = if ancestor(path, &ours, &theirs)? {
        if how != Bring::Configured || !settings.always_merges() {
            keep::ignored_files(path, &ours, &theirs)?;
            return bring(Doing::Bring("pull", "pulled"), &forward);
        }
        vec!["merge", "--no-ff"]
    } else {
        if lines(path, &["merge-base", &ours, &theirs]).is_err() {
            let shallow = lines(path, &["rev-parse", "--is-shallow-repository"])? == "true";
            let hint = if shallow {
                " This is a shallow clone, which can be why: git fetch --unshallow gets the rest."
            } else {
                ""
            };
            return Err(invalid(format!(
                "{current} and {remote}/{dest} have no commit in common, so nothing was pulled.{hint}"
            )));
        }
        match how {
            Bring::Merge => vec!["merge", "--ff"],
            // Without this, a merge among the commits would be taken apart.
            Bring::Rebase if has_merges(path, &theirs)? => vec!["rebase", "--rebase-merges"],
            Bring::Rebase => vec!["rebase"],
            Bring::Configured => {
                let target = push_target(path)?;
                if (&*target.1, &*target.2) == (remote, dest)
                    && force::rewritten(path, current, &ours, &theirs).unwrap_or(false)
                {
                    return Err(io::Error::other(PULL_REWRITTEN));
                }
                let command = settings.command()?;
                command.ok_or_else(|| io::Error::other(PULL_DIVERGED))?
            }
        }
    };
    match setting(path, "pull.autoStash")?.as_deref() {
        Some("true") => command.push("--autostash"),
        Some("false") => command.push("--no-autostash"),
        _ => {}
    }
    let message;
    if command[0] == "merge" {
        keep::from_merge(path, &theirs)?;
        message = self::message(path, &record)?;
        command.extend(["-m", &message]);
    } else {
        // `git pull` also leaves out what the remote once had and has no more. That could be a
        // commit of the user's that someone else took off there, so all of them are kept here.
        keep::from_rebase(path, &theirs)?;
    }
    command.push(&theirs);
    let doing = match command[0] {
        "merge" => Doing::Bring("merge", "merged"),
        _ => Doing::Bring("rebase", "rebased"),
    };
    bring(doing, &command)
}

fn has_merges(path: &Path, theirs: &str) -> io::Result<bool> {
    let own = format!("{theirs}..HEAD");
    let merges = lines(path, &["rev-list", "--merges", "--max-count=1", &own, "--"])?;
    Ok(!merges.is_empty())
}

#[cfg(test)]
mod tests;
