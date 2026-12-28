//! The jump palette searches only rows already loaded for this workspace.
//! A separate, explicit search action may submit a query to GitHub.
use super::{Issues, Remote, Source, Tasks, View, details, egui};
use crate::{Desktop, Page, pulls::Pulls, search::fold};
use std::path::{Path, PathBuf};

pub(crate) enum Destination {
    Issue(Remote, ruca_workspace::github::issues::Target),
    Pull(String, u64),
    GitLab(bool, u64, String),
    Linear(String),
    Jira(String),
    Search(View, String),
}

pub(crate) struct Target {
    workspace: PathBuf,
    destination: Destination,
}

pub(crate) struct Hit {
    pub title: String,
    pub detail: String,
    pub target: Target,
}

impl Tasks {
    pub(crate) fn palette_hits(&self, workspace: &Path, query: &str) -> Vec<Hit> {
        let needle = fold(query.trim());
        if needle.is_empty() {
            return vec![];
        }
        let mut hits = Vec::new();
        let mut add = |title: String, detail: String, destination: Destination| {
            let text = fold(&title);
            let info = fold(&detail);
            if !needle
                .split_whitespace()
                .all(|word| text.contains(word) || info.contains(word))
            {
                return;
            }
            let score = if text.split_whitespace().next() == Some(needle.as_str()) {
                0
            } else if text.starts_with(&needle) {
                1
            } else if text.contains(&needle) {
                2
            } else {
                3
            };
            hits.push((
                score,
                Hit {
                    title,
                    detail,
                    target: Target {
                        workspace: workspace.to_owned(),
                        destination,
                    },
                },
            ));
        };
        if self.path == workspace {
            for issues in self
                .issues
                .iter()
                .chain(&self.other_issues)
                .filter(|list| list.pending.is_none())
            {
                for row in &issues.rows {
                    let Some(target) = &row.target else { continue };
                    add(
                        format!("#{} {}", row.number, row.title),
                        format!("GitHub issue · {} · {}", target.repository(), row.state),
                        Destination::Issue(issues.remote, target.clone()),
                    );
                }
            }
            if let Some(pulls) = &self.pulls {
                for (repo, number, title) in pulls.palette_rows() {
                    add(
                        format!("#{number} {title}"),
                        format!("GitHub PR · {repo}"),
                        Destination::Pull(repo.to_owned(), number),
                    );
                }
            }
            self.gitlab.palette_rows(&mut add);
            for (source, pages) in [
                (Source::Linear, &self.linear.pages),
                (Source::Jira, &self.jira.pages),
            ] {
                for card in pages.palette_rows() {
                    let id = card.id.clone();
                    let destination = if source == Source::Linear {
                        Destination::Linear(id)
                    } else {
                        Destination::Jira(id)
                    };
                    add(
                        format!("{} {}", card.key, card.title),
                        format!("{} · {}", source.name(), card.status),
                        destination,
                    );
                }
            }
        }
        hits.sort_by_key(|(rank, _)| *rank);
        let mut hits = hits
            .into_iter()
            .take(8)
            .map(|(_, hit)| hit)
            .collect::<Vec<_>>();
        // Do not send plain file names, command names or workspace labels
        // across the network as a side effect of palette typing.
        if let Some((mode, text)) = query.trim().split_once(' ')
            && !text.trim().is_empty()
        {
            let mode = mode.to_ascii_lowercase();
            for (view, name, key) in [
                (View::Issues, "issues", "issue"),
                (View::PRs, "pull requests", "pr"),
            ] {
                if mode == key || mode == "task" {
                    hits.push(Hit {
                        title: format!("Search GitHub {name} for “{}”", text.trim()),
                        detail: "Submit this query in Tasks".into(),
                        target: Target {
                            workspace: workspace.to_owned(),
                            destination: Destination::Search(view, text.trim().to_owned()),
                        },
                    });
                }
            }
        }
        hits
    }

    fn jump(&mut self, ctx: &egui::Context, target: Target) -> bool {
        let path = target.workspace;
        if self.path != path {
            if !matches!(target.destination, Destination::Search(..)) {
                return false;
            }
            self.select_workspace(&path);
            self.links = Default::default();
        }
        match target.destination {
            Destination::Issue(remote, target) => {
                let Some(list) = self
                    .issues
                    .iter_mut()
                    .chain(&mut self.other_issues)
                    .find(|list| list.remote == remote)
                else {
                    return false;
                };
                if list.pending.is_some() || !list.creation.idle() {
                    return false;
                }
                let Some(at) = list
                    .rows
                    .iter()
                    .position(|row| row.target.as_ref() == Some(&target))
                else {
                    return false;
                };
                if list.open.as_ref().is_none_or(|details| details.at != at) {
                    if list
                        .open
                        .as_ref()
                        .is_some_and(|d| !d.can_refresh_automatically())
                    {
                        return false;
                    }
                    list.open = Some(details::Details::open(
                        at,
                        &list.rows[at],
                        &path,
                        ctx,
                        remote,
                    ));
                }
                if self.issues.as_ref().is_none_or(|i| i.remote != remote) {
                    std::mem::swap(&mut self.issues, &mut self.other_issues);
                }
                self.source = Source::GitHub;
                self.view = View::Issues;
            }
            Destination::Pull(repo, n) => {
                if !self
                    .pulls
                    .as_mut()
                    .is_some_and(|pulls| pulls.jump_to(ctx, &repo, n))
                {
                    return false;
                }
                self.source = Source::GitHub;
                self.view = View::PRs;
            }
            Destination::GitLab(mr, number, url) => {
                if !self.gitlab.jump_to(mr, number, &url) {
                    return false;
                }
                self.source = Source::GitLab;
            }
            Destination::Linear(id) => {
                if !self.linear.jump_to(&id) {
                    return false;
                }
                self.source = Source::Linear;
            }
            Destination::Jira(id) => {
                if !self.jira.pages.jump_to(&id) {
                    return false;
                }
                self.source = Source::Jira;
            }
            Destination::Search(view, text) => {
                // This search replaces one of the last run that was not shown yet.
                match view {
                    View::Issues => self.queries.issues.clear(),
                    View::PRs => self.queries.prs.clear(),
                    View::Projects => {}
                }
                match view {
                    View::Issues => {
                        let list = self.issues.get_or_insert_with(Issues::default);
                        if !list.creation.idle()
                            || list
                                .open
                                .as_ref()
                                .is_some_and(|d| !d.can_refresh_automatically())
                        {
                            return false;
                        }
                        list.open = None;
                        if list.search.apply(text) {
                            list.reload(&path, ctx);
                        }
                    }
                    View::PRs => {
                        let pulls = self
                            .pulls
                            .get_or_insert_with(|| Pulls::unloaded_tasks(&path));
                        if !pulls.submit_palette(ctx, text) {
                            return false;
                        }
                    }
                    View::Projects => return false,
                }
                self.source = Source::GitHub;
                self.view = view;
            }
        }
        true
    }
}

impl Desktop {
    pub(crate) fn open_palette_task(&mut self, ctx: &egui::Context, target: Target) {
        if self.project_tasks.editing()
            || self.workspace.as_ref() != Some(&target.workspace)
            || !self.tasks.jump(ctx, target)
        {
            crate::toast::info(
                ctx,
                "Task unavailable. Finish the open edit or refresh Tasks.",
            );
            return;
        }
        self.project_tasks.leave();
        self.page = Page::Tasks;
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issues::{create, parse};
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    fn list(remote: Remote, repo: &str, id: u64, title: &str) -> Issues {
        Issues {
            remote,
            creation: create::Dialog::for_remote(remote),
            rows: parse(&[
                json!({"id":id,"number":9,"title":title,"repository_url":format!("https://api.github.com/repos/{repo}")}),
            ]),
            ..Default::default()
        }
    }
    fn tasks(path: &Path) -> Tasks {
        let mut tasks = Tasks::new(View::PRs, Source::GitHub);
        tasks.path = path.to_owned();
        tasks.issues = Some(list(Remote::Origin, "local/app", 11, "Search input"));
        tasks.other_issues = Some(list(Remote::Upstream, "team/app", 12, "검색 결과"));
        tasks
    }

    #[test]
    fn cached_tasks_are_scoped_and_revalidated_before_opening() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("no-checkout");
        let mut tasks = tasks(&path);
        let ctx = egui::Context::default();
        assert!(tasks.palette_hits(root.path(), "검색").is_empty());
        assert_eq!(tasks.palette_hits(&path, "#9").len(), 2);
        let mut hits = tasks.palette_hits(&path, "team/app 결과");
        assert_eq!(hits.len(), 1);
        let hit = hits.remove(0);
        assert!(hit.detail.contains("team/app"));
        // Typed as the letters are stored elsewhere.
        use unicode_normalization::UnicodeNormalization;
        let typed: String = "결과 검색".nfd().collect();
        assert_eq!(tasks.palette_hits(&path, &typed).len(), 1);
        tasks.other_issues = Some(list(Remote::Upstream, "team/app", 13, "Replacement"));
        assert!(!tasks.jump(&ctx, hit.target));
        assert!(tasks.issues.as_ref().unwrap().open.is_none());
        let item = tasks.palette_hits(&path, "Replacement").remove(0);
        assert!(tasks.jump(&ctx, item.target));
        assert_eq!(tasks.view, View::Issues);
        assert_eq!(tasks.issues.as_ref().unwrap().remote, Remote::Upstream);
        assert!(tasks.issues.as_ref().unwrap().open.is_some());
        assert_eq!(tasks.other_issues.as_ref().unwrap().remote, Remote::Origin);
    }

    #[test]
    fn plain_typing_never_requests_github_and_remote_search_is_explicit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("no-checkout");
        let tasks = tasks(&path);
        assert!(tasks.palette_hits(&path, "private/path").is_empty());
        let hits = tasks.palette_hits(&path, "task PRÉfix");
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|hit| hit.title.contains("PRÉfix")));
        assert!(tasks.pulls.is_none() && tasks.issues.unwrap().pending.is_none());
    }

    #[test]
    fn a_workspace_search_from_the_palette_does_not_drop_a_saved_issue_draft() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("first-missing");
        let other = temp.path().join("second-missing");
        let mut tasks = tasks(&path);
        tasks.view = View::Issues;
        let mut markdown = egui_commonmark::CommonMarkCache::default();
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 780.))
            .build_ui_state(
                |ui, state: &mut Tasks| {
                    state.show(ui, &path, &mut markdown);
                },
                tasks,
            );
        h.run_steps(3);
        h.get_by_label("New issue").click();
        h.run_steps(4);
        h.input_mut()
            .events
            .push(egui::Event::Text("Draft for workspace A".into()));
        h.run_steps(3);
        h.get_by_label("Cancel").click();
        h.run_steps(4);
        h.get_by_label("Resume issue draft");
        let target = h
            .state()
            .palette_hits(&other, "issue docs")
            .pop()
            .unwrap()
            .target;
        let ctx = h.ctx.clone();
        assert!(h.state_mut().jump(&ctx, target));
        assert_eq!(h.state().path, other);
        assert!(h.state().drafts.contains_key(&path));
        assert_eq!(h.state().issues.as_ref().unwrap().search.draft, "docs");
        h.run_steps(4);
        h.get_by_label("Resume issue draft");
        assert!(h.state().drafts.is_empty());
        assert!(h.state().issues.as_ref().unwrap().search.draft.is_empty());
    }

    #[test]
    fn a_rendered_palette_jumps_to_the_correct_remote_even_if_both_numbers_match()
    -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo)?;
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(&repo)
                .status()?
                .success()
        );
        let store = crate::Store::new(tmp.path().join("profile"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.tasks = tasks(app.workspace.as_ref().unwrap());
        app.palette = Some("검색".into());
        app.listings_stale = false;
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280., 840.))
            .build_state(|ctx, app: &mut Desktop| app.jump_palette(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(4);
        // The row, behind what a screen reader is told of it.
        let rows = h.get_all_by_label_contains("검색 결과");
        rows.last().unwrap().click();
        h.run_steps(4);
        assert!(h.state().palette.is_none());
        assert!(h.state().page == Page::Tasks);
        assert_eq!(
            h.state().tasks.issues.as_ref().unwrap().remote,
            Remote::Upstream
        );
        assert!(h.state().tasks.issues.as_ref().unwrap().open.is_some());
        Ok(())
    }
}
