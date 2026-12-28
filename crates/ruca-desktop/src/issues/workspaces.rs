//! A selected link is the workspace identity for Tasks. A number alone
//! would match unrelated repositories, and a chat can mention many issues.
use super::{Start, branch_name};
use crate::{Desktop, controls, sidebar, theme};
use eframe::egui::{self, Rect, Response, Ui, pos2, vec2};
use ruca_workspace::{lineage::WorkspaceIdentity, references::Reference};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Task {
    pub url: String,
    pub review: Option<Review>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Review {
    pub repo: String,
    pub number: u64,
    pub head: Option<String>,
    pub fork: bool,
    pub remote: Option<&'static str>,
}

impl Task {
    pub(super) fn linked(url: Option<&str>) -> Option<Self> {
        let link = Reference::parse(url?).ok()?;
        Some(Self {
            url: link.url,
            review: None,
        })
    }

    pub(crate) fn is_gitlab(&self) -> bool {
        Reference::parse(&self.url).is_ok_and(|link| link.provider == "gitlab")
    }

    pub(crate) fn label(&self) -> String {
        Reference::parse(&self.url)
            .map(|r| sidebar::display::link_label(&r))
            .unwrap_or_else(|_| "Linked task".into())
    }
}

impl Review {
    pub(crate) fn url(&self) -> String {
        format!("https://github.com/{}/pull/{}", self.repo, self.number)
    }

    pub(crate) fn start(self, title: &str) -> Start {
        let url = self.url();
        let mut prompt = format!(
            "Review GitHub pull request #{}: {title}\n\n{url}",
            self.number
        );
        prompt.truncate(prompt.floor_char_boundary(super::PROMPT_LIMIT));
        Start {
            branch: branch_name(self.number, title).replacen("issue-", "pr-", 1),
            prompt,
            task: Some(Task {
                url,
                review: Some(self),
            }),
        }
    }
}

#[derive(Clone)]
pub(crate) struct OpenTarget {
    pub(crate) path: PathBuf,
    identity: Arc<WorkspaceIdentity>,
    source: Binding,
}

/// An explicit link can point outside the repository. A PR inferred from
/// the sidebar is tied to both the current branch and the GitHub origin.
#[derive(Clone)]
enum Binding {
    Selected(String),
    Pull { repo: String, branch: String },
}

struct Target {
    destination: OpenTarget,
    title: String,
    current: bool,
    open: bool,
    recent: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Links {
    entries: BTreeMap<String, Vec<Target>>,
    pub open: Option<OpenTarget>,
    pub start: Option<Start>,
    pub help: Option<crate::pulls::actions::Request>,
}

impl Desktop {
    pub(crate) fn task_links_for(&self, project: &crate::Project) -> Links {
        let mut links = Links::default();
        let (workspaces, metadata) = self.listed(project);
        let reviews = self.listings.get(&project.path).map(|l| &l.pulls);
        for w in workspaces {
            let Some(details) = self.workspace_details(project, &w.path) else {
                continue;
            };
            let Some(identity) = &details.identity else {
                continue;
            };
            let mut add = |key: String, source: Binding| {
                let rows = links.entries.entry(key).or_default();
                if !rows.iter().any(|row| row.destination.path == w.path) {
                    rows.push(Target {
                        destination: OpenTarget {
                            path: w.path.clone(),
                            identity: identity.clone(),
                            source,
                        },
                        title: sidebar::card_title(w, metadata.get(&w.path)).to_owned(),
                        current: self.workspace.as_ref() == Some(&w.path),
                        open: self.benches.contains_key(&w.path),
                        recent: self.last_activity(&w.path),
                    });
                }
            };
            for link in details.links.iter().filter(|link| link.selected) {
                add(link.key.clone(), Binding::Selected(link.key.clone()));
            }
            let chosen = metadata.get(&w.path).and_then(|m| m.pull.as_ref());
            if let Some(reviews) = reviews
                && let Some(repo) = &reviews.repo
                && let Some(branch) = &w.branch
                && let Some((number, _)) =
                    sidebar::workspace_pull(Some(reviews), Some(branch), chosen)
                && let Ok(link) =
                    Reference::parse(&format!("https://github.com/{repo}/pull/{number}"))
            {
                add(
                    link.key,
                    Binding::Pull {
                        repo: repo.clone(),
                        branch: branch.clone(),
                    },
                );
            }
        }
        for group in links.entries.values_mut() {
            group.sort_by_key(|target| std::cmp::Reverse((target.current, target.recent)));
        }
        links
    }

    pub(crate) fn open_task_target(
        &mut self,
        ctx: &egui::Context,
        project: crate::Project,
        target: OpenTarget,
    ) {
        if self.workspace.as_ref() == Some(&target.path) && self.project.as_ref() == Some(&project)
        {
            self.visit_task_target(ctx, project, target);
        } else {
            self.next = Some(crate::navigation::Navigation::Linked(Box::new((
                project, target,
            ))));
        }
    }

    pub(crate) fn visit_task_target(
        &mut self,
        ctx: &egui::Context,
        project: crate::Project,
        target: OpenTarget,
    ) {
        // Recheck after any save dialog, even when the path still exists.
        let rows = self.store.workspaces(&project, false);
        if let Err(e) = &rows
            && e.kind() == std::io::ErrorKind::TimedOut
        {
            self.error = Some(e.to_string());
            return;
        }
        let live = rows
            .ok()
            .and_then(|rows| rows.into_iter().find(|w| w.path == target.path));
        let checked = live.as_ref().is_some_and(|w| {
            self.store
                .workspace_details(&project, std::slice::from_ref(w))
                .ok()
                .and_then(|mut rows| rows.remove(&w.path))
                .is_some_and(|details| {
                    Some(&target.identity) == details.identity.as_ref()
                        && match &target.source {
                            Binding::Pull { repo, branch } => {
                                w.branch.as_ref() == Some(branch)
                                    && ruca_workspace::github::origin_matches(&w.path, repo)
                            }
                            Binding::Selected(key) => details
                                .links
                                .iter()
                                .any(|link| link.selected && link.key == *key),
                        }
                })
        });
        if !checked {
            self.listings_stale = true;
            crate::toast::info(
                ctx,
                "The task link or checkout changed. Refresh Tasks and choose the workspace again.",
            );
            return;
        }
        if self.workspace.as_ref() != Some(&target.path) || self.project.as_ref() != Some(&project)
        {
            self.select_project(Some(project), Some(target.path.clone()));
        }
        if self.workspace.as_ref() == Some(&target.path) {
            self.page = crate::Page::Workbench;
            self.scroll_to_current = true;
            self.wake_workspace(ctx);
        }
    }
}

impl Links {
    fn targets(&self, url: Option<&str>) -> &[Target] {
        if self.entries.is_empty() {
            return &[];
        }
        url.and_then(|url| Reference::parse(url).ok())
            .and_then(|link| self.entries.get(&link.key))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn label(&self, url: Option<&str>) -> &'static str {
        match self.targets(url).first() {
            Some(target) if target.open && !target.current => "Resume",
            Some(_) => "Open",
            None => "Start",
        }
    }

    /// An existing link can be opened, or explicitly bypassed to start a
    /// second workspace. Only a click on a matching row can navigate.
    fn action(&mut self, response: &Response, url: Option<&str>, clicked: bool) -> bool {
        let targets = self.targets(url);
        let mut create = clicked && targets.is_empty();
        let mut open = if clicked {
            targets.first().map(|t| t.destination.clone())
        } else {
            None
        };
        response.context_menu(|ui| {
            for target in targets {
                let title = format!("Open {}", target.title);
                if ui
                    .button(title)
                    .on_hover_text(target.destination.path.display().to_string())
                    .clicked()
                {
                    open = Some(target.destination.clone());
                    ui.close();
                }
            }
            if ui
                .button(if targets.is_empty() {
                    "Start workspace"
                } else {
                    "Start another workspace"
                })
                .clicked()
            {
                create = true;
                ui.close();
            }
            if let Some(url) = url {
                ui.separator();
                if ui.button("Copy link").clicked() {
                    crate::toast::copy(ui.ctx(), url, "task link");
                    ui.close();
                }
            }
        });
        if open.is_some() {
            self.open = open;
        }
        create
    }

    pub(crate) fn row(
        &mut self,
        ui: &mut Ui,
        row: &Response,
        rect: Rect,
        number: u64,
        url: Option<&str>,
    ) -> bool {
        let p = theme::palette(ui.ctx());
        let label = self.label(url);
        let hint = self.targets(url).first().map_or_else(
            || "Start workspace".to_owned(),
            |t| format!("{label} {}\n{}", t.title, t.destination.path.display()),
        );
        let button = ui
            .interact(rect, row.id.with("start"), egui::Sense::click())
            .on_hover_text(hint);
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{label} #{number}"))
        });
        ui.painter().rect(
            rect,
            6,
            p.wash(if button.hovered() { 0.09 } else { 0. }),
            (1., p.border),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center() - vec2(6., 0.),
            egui::Align2::CENTER_CENTER,
            label,
            theme::sans(12.),
            p.foreground,
        );
        crate::icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.right() - 12., rect.center().y), vec2(12., 12.)),
            crate::icons::Icon::ArrowRight,
            p.foreground,
        );
        self.action(row, url, button.clicked())
    }

    /// Goes on in the next row of a bar where its button and `icons` do not fit in this one.
    pub(crate) fn row_for(&self, ui: &mut Ui, url: Option<&str>, icons: usize) {
        let label = format!("{} workspace", self.label(url));
        let icons = icons as f32 * (24.0 + ui.spacing().item_spacing.x);
        controls::row_for(ui, controls::button_width(ui, &label) + icons);
    }

    pub(crate) fn button(&mut self, ui: &mut Ui, url: Option<&str>, enabled: bool) -> bool {
        let button =
            controls::primary_button(ui, enabled, &format!("{} workspace", self.label(url)));
        enabled && self.action(&button, url, button.clicked())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issues::{Issues, Source, Tasks, View, parse};
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn a_task_open_waiting_on_navigation_rechecks_both_the_link_and_the_checkout()
    -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root)?;
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(&root)
                .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "seed"]);
        let store = crate::Store::new(tmp.path().join("profile"));
        let project = store.add(&root)?;
        let row = store.create_worktree(&project, "task", Some(&tmp.path().join("topic")))?;
        let mut app = Desktop::new(store.clone())?;
        let ctx = egui::Context::default();
        let url = "https://github.com/team/project/issues/12";
        let select = || -> std::io::Result<OpenTarget> {
            store.update_reference(
                &project,
                &row,
                url,
                ruca_workspace::references::Edit::Select,
            )?;
            let details = store.workspace_details(&project, std::slice::from_ref(&row))?;
            Ok(OpenTarget {
                path: row.path.clone(),
                identity: details[&row.path].identity.clone().unwrap(),
                source: Binding::Selected(Reference::parse(url)?.key),
            })
        };
        let target = select()?;
        app.open_task_target(&ctx, project.clone(), target);
        store.edit_reference(&project, &row, url, false)?;
        app.finish_navigation(&ctx);
        assert_eq!(app.workspace.as_ref(), Some(&project.path));

        let target = select()?;
        app.open_task_target(&ctx, project.clone(), target);
        git(&["worktree", "remove", "../topic"]);
        git(&["worktree", "add", "-q", "../topic", "task"]);
        let new_target = select()?;
        app.finish_navigation(&ctx);
        assert_eq!(app.workspace.as_ref(), Some(&project.path));
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/other/project.git",
        ]);
        let mut inferred = new_target.clone();
        inferred.source = Binding::Pull {
            repo: "team/project".into(),
            branch: "task".into(),
        };
        app.open_task_target(&ctx, project.clone(), inferred);
        app.finish_navigation(&ctx);
        assert_eq!(app.workspace.as_ref(), Some(&project.path));
        // The user-selected link is explicit and remains valid across repositories.
        app.open_task_target(&ctx, project, new_target);
        app.finish_navigation(&ctx);
        assert_eq!(app.workspace.as_ref(), Some(&row.path));
        Ok(())
    }

    #[test]
    fn github_rows_distinguish_the_host_repository_kind_and_current_workspace() {
        let path = PathBuf::from("local");
        let mut tasks = Tasks::new(View::Issues, Source::GitHub);
        tasks.path = path.clone();
        let rows = parse(&[serde_json::json!({
            "id":5,"number":42,"title":"A task","repository_url":"https://api.github.com/repos/ACME/app"
        })]);
        let link = Reference::parse("https://github.com/acme/app/issues/42").unwrap();
        let mut targets = Links::default();
        targets.entries.insert(
            link.key.clone(),
            vec![Target {
                title: "Related".into(),
                destination: OpenTarget {
                    path: PathBuf::from("workspace"),
                    identity: Arc::new(WorkspaceIdentity::Folder("test".into(), None)),
                    source: Binding::Selected(link.key.clone()),
                },
                current: false,
                open: true,
                recent: None,
            }],
        );
        for url in [
            "https://github.com/acme/different/issues/42",
            "https://github.com/acme/app/pull/42",
            "https://gitlab.com/acme/app/-/issues/42",
        ] {
            assert_eq!(targets.label(Some(url)), "Start");
        }
        tasks.links = targets;
        tasks.issues = Some(Issues {
            rows,
            ..Default::default()
        });
        let mut markdown = egui_commonmark::CommonMarkCache::default();
        let mut h = Harness::builder()
            .with_size(vec2(820., 440.))
            .build_ui_state(
                move |ui, state: &mut (Tasks, Option<Start>)| {
                    let (start, _) = state.0.show(ui, &path, &mut markdown);
                    if start.is_some() {
                        state.1 = start;
                    }
                },
                (tasks, None),
            );
        h.run_steps(3);
        h.get_by_label("Resume #42").click();
        h.run_steps(3);
        assert_eq!(
            h.state_mut().0.links.open.take().map(|t| t.path),
            Some("workspace".into())
        );
        assert!(h.state().1.is_none());
        h.state_mut().0.links.entries.get_mut(&link.key).unwrap()[0].current = true;
        h.run_steps(3);
        h.get_by_label("Open #42");
        h.state_mut().0.links.entries.clear();
        h.run_steps(3);
        h.get_by_label("Start #42").click();
        h.run_steps(3);
        let task = h.state().1.as_ref().unwrap().task.as_ref().unwrap();
        assert_eq!(Reference::parse(&task.url).unwrap().key, link.key);
        assert!(task.review.is_none());
    }

    #[test]
    fn pr_and_issue_links_are_distinct_and_no_prompt_is_executed_on_start() {
        let review = Review {
            repo: "acme/repo".into(),
            number: 42,
            head: Some("a".repeat(40)),
            fork: true,
            remote: Some("origin"),
        };
        let start = review.clone().start("Improve 검색");
        assert_eq!(start.branch, "pr-42-improve");
        let task = start.task.unwrap();
        assert_eq!(task.url, review.url());
        assert_eq!(task.review, Some(review));
        assert!(Task::linked(Some("file:///tmp/private")).is_none());
        assert!(Task::linked(Some("https://u:p@github.com/acme/repo/issues/42")).is_none());
    }
}
