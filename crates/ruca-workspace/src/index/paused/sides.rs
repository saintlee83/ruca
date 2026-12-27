//! What the two sides of a conflict are. Git's words for them turn around in a rebase, where the
//! current side is what the commits are moved to and the incoming one is the user's own commit.
use super::{Admin, Kind, activity, admin, commit, marker, steps, word};
use crate::comparison::{Base, resolve};
use std::{io, path::Path};

/// One side of the conflicts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    /// As it fits on a button: a branch, or a commit by its short ID.
    pub name: String,
    /// What that is.
    pub about: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sides {
    pub current: Side,
    pub incoming: Side,
}

fn side(name: impl Into<String>, about: impl Into<String>) -> Side {
    let (name, about) = (name.into(), about.into());
    Side { name, about }
}

/// The short ID that a commit's name begins with.
fn short(named: &str) -> &str {
    word(named)
}

/// `main` of `refs/heads/main`, and `origin/main` of `refs/remotes/origin/main`.
fn name(full: &str) -> &str {
    full.splitn(3, '/').nth(2).unwrap_or(full)
}

/// Whether a ref is `of` itself, or what a remote has of that branch.
fn copy(full: &str, of: &str) -> bool {
    full == of || full.starts_with("refs/remotes/") && full.ends_with(&format!("/{}", name(of)))
}

impl Admin<'_> {
    /// The branch that is checked out, or else the commit.
    fn here(&self, about: &str) -> Side {
        let branch = self.ask(&["symbolic-ref", "--quiet", "--short", "HEAD"]);
        if branch.is_empty() {
            let named = self.named(&self.head()).unwrap_or_default();
            return side(short(&named), format!("the commit {about}: {named}"));
        }
        side(branch, format!("the branch {about}"))
    }

    /// A branch at a commit, and else the commit's short ID. Of several branches it is the one in
    /// Git's `hint`, or the default one: another that was only just made there is not meant.
    fn at(&self, id: &str, hint: &str) -> Option<(String, String)> {
        let named = self.named(id)?;
        let at = format!("--points-at={id}");
        let all = ["refs/heads", "refs/remotes"];
        let list = self.ask(&[&["for-each-ref", "--format=%(refname)", &at][..], &all].concat());
        let list: Vec<_> = (list.lines())
            .filter(|name| !name.ends_with("/HEAD"))
            .collect();
        let told =
            || (list.iter().copied()).find(|full| hint.contains(&format!("'{}'", name(full))));
        let only =
            || (list.first().copied()).filter(|first| list.iter().all(|full| copy(full, first)));
        let default = || {
            let (default, _) = resolve(self.worktree, &Base::Primary).ok()?;
            let is = |full: &&str| copy(full, &default) || copy(&default, full);
            list.iter().copied().find(is)
        };
        let found = told().or_else(only).or_else(default);
        let found = found.map_or(short(&named), name);
        Some((found.to_owned(), named))
    }

    fn merged(&self) -> Option<Side> {
        // Of several, Git leaves only the conflicts with the last one to the user.
        let ids = self.text("MERGE_HEAD");
        let (name, named) = self.at(ids.lines().last()?, &self.text("MERGE_MSG"))?;
        Some(side(name, format!("the commit that is merged: {named}")))
    }

    fn picked(&self, kind: Kind, id: &str) -> Option<Side> {
        let named = self.named(id)?;
        let id = short(&named);
        Some(match kind {
            Kind::Revert => side(
                format!("before {id}"),
                format!("the text without the commit that is reverted: {named}"),
            ),
            _ => side(id, format!("the commit that is picked: {named}")),
        })
    }

    /// What is merged, picked or reverted now, also where the user began that in the middle of a
    /// rebase.
    fn begun(&self) -> Option<Side> {
        let picked = |kind| self.picked(kind, &self.text(marker(kind)));
        (self.merged())
            .or_else(|| picked(Kind::Revert))
            .or_else(|| picked(Kind::CherryPick))
    }
}

/// What the sides are of the conflicts that the operation in progress in this checkout stopped
/// at. None if there is none, or if Git does not tell.
pub fn sides(worktree: &Path) -> io::Result<Option<Sides>> {
    let (git, kind) = (admin(worktree)?, activity::conflict_operation(worktree)?);
    Ok(read(&git, kind))
}

fn read(git: &Admin, kind: &str) -> Option<Sides> {
    let (on, begun) = ("you are on", git.begun());
    let (current, incoming) = match kind {
        "merge" => {
            let mut current = git.here(on);
            if git.text("MERGE_HEAD").lines().nth(1).is_some() {
                current.about += ", with what is merged into it already";
            }
            (current, begun?)
        }
        "rebase" => {
            let dir = if git.has("rebase-merge") {
                "rebase-merge"
            } else {
                "rebase-apply"
            };
            let onto = git.text(&format!("{dir}/onto"));
            // `rebase (start): checkout main`
            let start = ["log", "--walk-reflogs", "-1", "--no-show-signature"];
            let how = ["--grep-reflog=^rebase.*: checkout ", "--format=%gs", "HEAD"];
            let start = git.ask(&[&start[..], &how, &["--"]].concat());
            let start = start.rsplit(' ').next().unwrap_or_default();
            let (name, named) = git.at(&onto, &format!("'{start}'"))?;
            let there = if git.head() == onto {
                ""
            } else {
                ", with those that are there already"
            };
            let branch = git.text(&format!("{dir}/head-name"));
            let branch = branch.strip_prefix("refs/heads/");
            let of = branch.map_or("your commits".into(), |name| {
                format!("the commits of {name}")
            });
            let current = side(name, format!("where {of} are moved to, {named}{there}"));
            let incoming = match begun {
                Some(begun) => begun,
                // The step itself went well, and Git stopped for the user to change it.
                None if git.has("rebase-merge/amend") => return None,
                None => {
                    // Without it, what the user does between two steps made the conflict.
                    let stopped = ["rebase-merge/stopped-sha", "rebase-apply/original-commit"];
                    let stopped = stopped.map(|name| git.text(name));
                    let named = git.named(stopped.iter().find(|id| !id.is_empty())?)?;
                    let name = branch.unwrap_or(short(&named)).to_owned();
                    side(name, format!("your commit that is moved: {named}"))
                }
            };
            (current, incoming)
        }
        "cherry-pick" | "revert" => {
            let next = || {
                // With `--no-commit` there is only the list. Its first step is over once the user
                // made a commit.
                let list = git.text("sequencer/todo");
                let first = commit(steps(&list).first()?)?;
                let kind = if kind == "revert" {
                    Kind::Revert
                } else {
                    Kind::CherryPick
                };
                let still = git.head() == git.text("sequencer/abort-safety");
                still.then(|| git.picked(kind, first)).flatten()
            };
            (git.here(on), begun.or_else(next)?)
        }
        "git am" => {
            let info = git.text("rebase-apply/info");
            let subject = info.lines().find_map(|line| line.strip_prefix("Subject: "));
            let about = format!("the patch that is applied: {}", subject.unwrap_or_default());
            let patch = || side("the patch", about);
            (git.here(on), begun.unwrap_or_else(patch))
        }
        _ => return None,
    };
    Some(Sides { current, incoming })
}

/// The sides of the conflicts of a stash that came back.
pub fn stashed(worktree: &Path) -> io::Result<Sides> {
    Ok(Sides {
        current: admin(worktree)?.here("you are on, without the stash"),
        incoming: side("your stash", "the changes that were set aside"),
    })
}
