//! The branches a checkout can be switched to, as Source Control and the chat's picker list them.
use super::SwitchTo;
use crate::controls;
use eframe::egui::{self, Ui};
use ruca_workspace::index::{GitInspect, inspect_git};
use std::{io, path::Path};

#[derive(Debug, PartialEq)]
pub(crate) struct Branch {
    pub name: String,
    /// The commit the branch points at.
    pub(super) head: String,
    pub current: bool,
    /// Checked out in another worktree, where Git refuses a second checkout.
    pub elsewhere: bool,
    /// A remote's branch, named with its remote, such as `origin/main`.
    pub remote: bool,
    /// Where in `name` the part after the remote starts.
    local: usize,
}

impl Branch {
    /// Its local name: a remote's branch becomes a local one.
    pub(crate) fn local_name(&self) -> &str {
        &self.name[self.local..]
    }

    pub(crate) fn target(&self, branches: &[Self]) -> SwitchTo {
        let name = self.local_name();
        if self.remote && !branches.iter().any(|b| !b.remote && b.name == name) {
            SwitchTo::Track(name.to_owned(), self.head.clone())
        } else {
            SwitchTo::Local(name.to_owned())
        }
    }
}

pub(crate) fn branches(path: &Path) -> io::Result<Vec<Branch>> {
    let remotes = inspect_git(path, GitInspect::Remotes)?.text;
    inspect_git(path, GitInspect::AllBranches).map(|data| parse_branches(&data.text, &remotes))
}

/// Reads [`GitInspect::AllBranches`]. A detached HEAD is not a branch.
fn parse_branches(text: &str, remotes: &str) -> Vec<Branch> {
    text.lines()
        .filter_map(|line| {
            let (marks, rest) = line.split_at_checked(2)?;
            let mut fields = rest.split(' ');
            let (head, name) = (fields.next()?, fields.next()?);
            // A remote's HEAD only points at one of its branches.
            if fields.any(|of| !of.is_empty()) {
                return None;
            }
            let remote = name.strip_prefix("refs/remotes/");
            let name = remote.or(name.strip_prefix("refs/heads/"))?;
            // The name of a remote can have a slash, or start like that of another one.
            let own = |r: &&str| name.strip_prefix(r).is_some_and(|n| n.starts_with('/'));
            let local = remote.map_or(0, |_| {
                let known = remotes.lines().filter(own).map(str::len).max();
                known.or(name.find('/')).map_or(0, |at| at + 1)
            });
            Some(Branch {
                name: name.to_owned(),
                head: head.to_owned(),
                current: marks.starts_with('*'),
                elsewhere: marks == " +",
                remote: remote.is_some(),
                local,
            })
        })
        .collect()
}

/// The branches with `wanted` in their name, one row each.
pub(super) fn rows(
    ui: &mut Ui,
    branches: &[Branch],
    wanted: &str,
    mut row: impl FnMut(&mut Ui, &Branch),
) {
    let mut rows: Vec<_> = branches
        .iter()
        .filter(|b| wanted.is_empty() || b.name.to_lowercase().contains(wanted))
        .map(Some)
        .collect();
    // The menu is as wide as its longest name, also while that is out of sight.
    if let Some(longest) = rows.iter().flatten().max_by_key(|b| b.name.len()) {
        let name = egui::WidgetText::from(&longest.name).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        );
        ui.set_min_width(name.size().x + 2.0 * ui.spacing().button_padding.x);
    }
    // None is the heading of the remote ones.
    if let Some(first) = rows.iter().position(|b| b.is_some_and(|b| b.remote)) {
        rows.insert(first, None);
    }
    // A menu sizes itself from the frame before, so the list says how tall it may get before it
    // scrolls.
    let area = egui::ScrollArea::vertical()
        .max_height(280.0)
        .min_scrolled_height(280.0);
    controls::button_rows(ui, area, &rows, |ui, branch| match branch {
        Some(branch) => row(ui, branch),
        None => {
            ui.horizontal(|ui| ui.label(egui::RichText::new("Remote").size(11.0).weak()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_branch_is_listed_however_many_there_are() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(root.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        let head = git(&["rev-parse", "HEAD"]);
        // More than 256 KiB of them.
        let packed: String = (0..3000)
            .map(|n| format!("{head} refs/heads/{n:04}-{}\n", "long-name".repeat(8)))
            .collect();
        std::fs::write(root.path().join(".git/packed-refs"), packed)?;
        let listed = branches(root.path())?;
        assert_eq!(listed.len(), 3001);
        assert!(listed.iter().all(|b| b.head == head));
        assert_eq!(listed.iter().filter(|b| b.current).count(), 1);
        Ok(())
    }

    #[test]
    fn a_remote_keeps_the_slash_in_its_name() {
        let text = ["bare", "gone/three", "team/fork/next", "team/one/two"]
            .map(|name| format!(" -1a2b refs/remotes/{name} "))
            .join("\n");
        let branches = parse_branches(&text, "team\nteam/fork\n");
        let local: Vec<_> = branches.iter().map(Branch::local_name).collect();
        assert_eq!(local, ["bare", "three", "next", "one/two"]);
        let SwitchTo::Track(name, _) = branches[2].target(&branches) else {
            panic!("a remote's branch is not switched to itself");
        };
        assert_eq!(name, "next");
    }

    #[test]
    fn the_branch_list_marks_the_current_branch_and_skips_a_detached_head() {
        let id = "1a2b3c4d5e6f";
        let branches = parse_branches(
            &[
                format!("* -{id} (HEAD detached at 1a2b3c4) "),
                format!(" -{id} refs/heads/feature/x "),
                format!("*+{id} refs/heads/main "),
                format!(" +{id} refs/heads/other "),
                format!(" -{id} refs/remotes/origin/HEAD refs/remotes/origin/main"),
                format!(" -{id} refs/remotes/origin/main "),
            ]
            .join("\n"),
            "origin\n",
        );
        assert!(branches.iter().all(|b| b.head == id));
        let seen: Vec<_> = branches
            .iter()
            .map(|b| (b.name.as_str(), b.current, b.elsewhere, b.remote))
            .collect();
        // A remote's branch is named with its remote, and its HEAD is no branch.
        assert_eq!(
            seen,
            [
                ("feature/x", false, false, false),
                ("main", true, false, false),
                ("other", false, true, false),
                ("origin/main", false, false, true),
            ]
        );
    }

    #[test]
    fn only_the_branches_in_sight_are_drawn_and_the_menu_is_as_wide_as_all() {
        let list = |names: &[String]| {
            let branches: Vec<_> = names
                .iter()
                .map(|name| Branch {
                    name: name.clone(),
                    head: String::new(),
                    current: false,
                    elsewhere: false,
                    remote: name.starts_with("origin/"),
                    local: 0,
                })
                .collect();
            let (mut drawn, mut width) = (Vec::new(), 0.0);
            let ctx = egui::Context::default();
            let _ = ctx.run(Default::default(), |ctx| {
                egui::Area::new("menu".into()).show(ctx, |ui| {
                    rows(ui, &branches, "", |ui, branch| {
                        drawn.push(branch.name.clone());
                        let _ = ui.button(&branch.name);
                    });
                    width = ui.min_rect().width();
                });
            });
            (drawn, width)
        };
        let mut names: Vec<_> = (0..5000).map(|n| format!("branch-{n}")).collect();
        let short = list(&names);
        assert!((5..50).contains(&short.0.len()), "{}", short.0.len());
        names.push(format!("origin/{}", "long".repeat(20)));
        let long = list(&names);
        assert!(!long.0.contains(&names[5000]) && long.1 > short.1 + 100.0);
        assert_eq!(list(&names[..3]).0, names[..3]);
    }
}
