//! What the two sides of a conflict are. Git's words for them turn around in a rebase, where the
//! current side is what the commits are moved to and the incoming one is the user's own commit.
use super::{Admin, Kind, activity, admin, commit, marker, steps, word};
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

    /// A branch at a commit, and else the commit's short ID. One that Git's `hint` names goes
    /// before the others.
    fn at(&self, id: &str, hint: &str) -> Option<(String, String)> {
        let named = self.named(id)?;
        let at = format!("--points-at={id}");
        let all = ["refs/heads", "refs/remotes"];
        let list = self.ask(&[&["for-each-ref", "--format=%(refname)", &at][..], &all].concat());
        let names = list.lines().filter_map(|name| {
            let (_, name) = name.strip_prefix("refs/")?.split_once('/')?;
            (!name.ends_with("/HEAD")).then_some(name)
        });
        let names: Vec<_> = names.collect();
        let told = names
            .iter()
            .find(|name| hint.contains(&format!("'{name}'")));
        let name = told.or(names.first()).copied().unwrap_or(short(&named));
        Some((name.to_owned(), named))
    }

    fn merged(&self) -> Option<Side> {
        let id = self.text("MERGE_HEAD");
        let (name, named) = self.at(id.lines().next()?, &self.text("MERGE_MSG"))?;
        Some(side(name, format!("the commit that is merged: {named}")))
    }
}

/// What the sides are of the conflicts that the operation in progress in this checkout stopped
/// at. None if there is none, or if Git does not tell.
pub fn sides(worktree: &Path) -> io::Result<Option<Sides>> {
    let (git, kind) = (admin(worktree)?, activity::conflict_operation(worktree)?);
    Ok(read(&git, kind))
}

fn read(git: &Admin, kind: &str) -> Option<Sides> {
    let on = "you are on";
    let (current, incoming) = match kind {
        "merge" => (git.here(on), git.merged()?),
        "rebase" => {
            let dir = if git.has("rebase-merge") {
                "rebase-merge"
            } else {
                "rebase-apply"
            };
            let onto = git.text(&format!("{dir}/onto"));
            let (name, named) = git.at(&onto, "")?;
            let begun = if git.head() == onto {
                ""
            } else {
                ", with those that are there already"
            };
            let branch = git.text(&format!("{dir}/head-name"));
            let branch = branch.strip_prefix("refs/heads/");
            let of = branch.map_or("your commits".into(), |name| {
                format!("the commits of {name}")
            });
            let current = side(name, format!("where {of} are moved to, {named}{begun}"));
            if git.has("MERGE_HEAD") {
                (current, git.merged()?)
            } else {
                // Without it, what the user does between two steps made the conflict.
                let stopped = ["rebase-merge/stopped-sha", "rebase-apply/original-commit"];
                let stopped = stopped.map(|name| git.text(name));
                let named = git.named(stopped.iter().find(|id| !id.is_empty())?)?;
                let name = branch.unwrap_or(short(&named)).to_owned();
                (
                    current,
                    side(name, format!("your commit that is moved: {named}")),
                )
            }
        }
        "cherry-pick" | "revert" => {
            let kind = if kind == "revert" {
                Kind::Revert
            } else {
                Kind::CherryPick
            };
            let mut id = git.text(marker(kind));
            if id.is_empty() {
                let list = git.text("sequencer/todo");
                id = commit(steps(&list).first()?)?.to_owned();
            }
            let named = git.named(&id)?;
            let id = short(&named);
            let incoming = match kind {
                Kind::Revert => side(
                    format!("before {id}"),
                    format!("the text without the commit that is reverted: {named}"),
                ),
                _ => side(id, format!("the commit that is picked: {named}")),
            };
            (git.here(on), incoming)
        }
        "git am" => {
            let info = git.text("rebase-apply/info");
            let subject = info.lines().find_map(|line| line.strip_prefix("Subject: "));
            let about = format!("the patch that is applied: {}", subject.unwrap_or_default());
            (git.here(on), side("the patch", about))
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
