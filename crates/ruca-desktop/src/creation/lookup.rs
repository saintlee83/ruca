//! Explicit task lookup in the new workspace dialog. No service is read before
//! the user chooses it. A preview is scoped to one request and project. Changing the query drops the old receiver.
use crate::{
    Project, controls, egui,
    issues::{
        self, Start,
        pick::{Finder, Next},
        workspaces::Review,
    },
    job::Job,
};
use ruca_workspace::{
    github::{
        pull_details::Revision,
        work_items::{self, Items, Source},
    },
    references::Reference,
};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
enum Kind {
    #[default]
    Issue,
    Pull,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::Pull => "pr",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Query {
    repo: Option<String>,
    number: u64,
    kind: Kind,
}

fn invalid() -> io::Error {
    io::Error::other("Enter a positive number or a GitHub.com issue or pull request URL.")
}

/// The repository, when a URL names one, and the number of a pull request.
pub(crate) fn pull_number(input: &str) -> io::Result<(Option<String>, u64)> {
    let query = Query::parse(input, Kind::Pull)?;
    if query.kind != Kind::Pull {
        return Err(io::Error::other(
            "This is an issue. Enter the number or the URL of a pull request.",
        ));
    }
    Ok((query.repo, query.number))
}

impl Query {
    fn parse(input: &str, kind: Kind) -> io::Result<Self> {
        let input = input.trim();
        let (repo, number, kind) = if let Some(text) = input.strip_prefix("https://github.com/") {
            let parsed = Reference::parse(input).map_err(|_| invalid())?;
            if parsed.provider != "github"
                || text
                    .split(['?', '#'])
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches('/')
                    .split('/')
                    .count()
                    != 4
            {
                return Err(invalid());
            }
            let url = url::Url::parse(&parsed.url).map_err(|_| invalid())?;
            let mut path = url.path_segments().ok_or_else(invalid)?;
            let repo = format!(
                "{}/{}",
                path.next().ok_or_else(invalid)?,
                path.next().ok_or_else(invalid)?
            );
            (
                Some(repo),
                parsed.number,
                if parsed.kind == "pr" {
                    Kind::Pull
                } else {
                    Kind::Issue
                },
            )
        } else {
            let digits = input.strip_prefix('#').unwrap_or(input);
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            (None, digits.parse::<u64>().map_err(|_| invalid())?, kind)
        };
        if number == 0 || number > i32::MAX as u64 {
            return Err(invalid());
        }
        Ok(Self { repo, number, kind })
    }

    fn read(self, root: &Path, upstream: bool) -> io::Result<Preview> {
        let source = if let Some(repo) = self.repo.as_deref() {
            Source::Repository(repo)
        } else if upstream {
            Source::Upstream
        } else {
            Source::Origin
        };
        let payload = work_items::read(
            root,
            source,
            Items::Show {
                number: self.number,
                kind: Some(self.kind.name()),
            },
        )?;
        let remote = |source| {
            work_items::read(root, source, Items::Source)
                .ok()
                .and_then(|v| v["repository"].as_str().map(str::to_owned))
        };
        let origin = remote(Source::Origin);
        let upstream = remote(Source::Upstream);
        self.preview(&payload, origin.as_deref(), upstream.as_deref())
    }

    fn preview(
        &self,
        payload: &serde_json::Value,
        origin: Option<&str>,
        upstream: Option<&str>,
    ) -> io::Result<Preview> {
        let repo = payload["repository"].as_str().ok_or_else(invalid)?;
        let item = &payload["item"];
        if self
            .repo
            .as_ref()
            .is_some_and(|r| !r.eq_ignore_ascii_case(repo))
            || payload["kind"] != self.kind.name()
            || item["number"].as_u64() != Some(self.number)
        {
            return Err(io::Error::other(
                "GitHub returned a different work item. Reload the preview.",
            ));
        }
        let title = item["title"].as_str().ok_or_else(invalid)?;
        let remote = if origin.is_some_and(|r| r.eq_ignore_ascii_case(repo)) {
            Some("origin")
        } else if upstream.is_some_and(|r| r.eq_ignore_ascii_case(repo)) {
            Some("upstream")
        } else {
            None
        };
        let start = match self.kind {
            Kind::Issue => issues::github_start(item, repo)?,
            Kind::Pull => {
                let revision = Revision::from_item(repo, self.number, item)?;
                Review {
                    repo: revision.repo,
                    number: revision.number,
                    head: Some(revision.head),
                    fork: item["head"]["repo"]["full_name"]
                        .as_str()
                        .is_none_or(|name| !name.eq_ignore_ascii_case(repo)),
                    remote,
                }
                .start(title)
            }
        };
        Ok(Preview {
            label: format!("{repo} #{} · {title}", self.number),
            start,
            cross_repo: remote != Some("origin"),
        })
    }
}

struct Preview {
    label: String,
    start: Start,
    cross_repo: bool,
}

#[derive(Default)]
pub(crate) struct Lookup {
    pub active: bool,
    source: issues::Source,
    project: PathBuf,
    finder: Finder,
    kind: Kind,
    upstream: bool,
    query: String,
    pending: Option<Job<Preview>>,
    preview: Option<Preview>,
    approved: bool,
    error: Option<String>,
}

impl Lookup {
    /// The item to use and the service it came from.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
    ) -> Option<(issues::Source, Start)> {
        // A draft reopened for another project must not get this one's results.
        if self.project != project.path {
            *self = Self {
                project: project.path.clone(),
                finder: Finder::new(self.finder.reader),
                ..Default::default()
            };
        }
        if self.active
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            *self = Self::default();
        }
        let was_active = self.active;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Create workspace").size(16.).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if self.active {
                    "Close lookup"
                } else {
                    "Choose task…"
                };
                if ui.button(label).clicked() {
                    *self = Self {
                        active: !self.active,
                        project: project.path.clone(),
                        finder: Finder::new(self.finder.reader),
                        ..Default::default()
                    };
                }
            });
        });
        if !self.active {
            return None;
        }
        // Orca's order. The text typed stays, as it does between Orca's tabs.
        let sources = [
            issues::Source::GitHub,
            issues::Source::Linear,
            issues::Source::Jira,
            issues::Source::GitLab,
        ]
        .map(|source| (source, source.name()));
        let switched = controls::segmented(ui, self.source, &sources);
        if let Some(source) = switched {
            *self = Self {
                active: true,
                source,
                project: project.path.clone(),
                finder: Finder::new(self.finder.reader),
                query: std::mem::take(&mut self.query),
                ..Default::default()
            };
        }
        let focus = !was_active || switched.is_some();
        if self.source == issues::Source::GitHub {
            self.github(ui, project, focus);
        } else {
            self.service(ui, project, focus);
        }
        self.review(ui, project).map(|start| (self.source, start))
    }

    fn service(&mut self, ui: &mut egui::Ui, project: &Project, focus: bool) {
        let source = self.source;
        let (changed, chosen) = self
            .finder
            .show(ui, source, &project.path, &mut self.query, focus);
        if changed || chosen.is_some() {
            self.preview = None;
            self.error = None;
            self.pending = None;
        }
        let preview = move |start: Start, label: String| Preview {
            label,
            start,
            cross_repo: false,
        };
        match chosen {
            Some((label, Next::Ready(start))) => self.preview = Some(preview(start, label)),
            Some((label, Next::Read(id))) => {
                let read = self.finder.reader.start;
                let path = project.path.clone();
                self.pending = Some(Job::start(ui.ctx(), move || {
                    read(source, &path, &id).map(|start| preview(start, label))
                }));
            }
            None => {}
        }
    }

    fn github(&mut self, ui: &mut egui::Ui, project: &Project, focus: bool) {
        let old = (self.kind, self.upstream);
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.kind, Kind::Issue, "Issue");
            ui.selectable_value(&mut self.kind, Kind::Pull, "Pull request");
            ui.separator();
            ui.selectable_value(&mut self.upstream, false, "Origin");
            ui.selectable_value(&mut self.upstream, true, "Upstream");
        });
        let mut load = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id_salt(("github-lookup", &project.path))
                    .hint_text("Number or full GitHub URL")
                    .desired_width((ui.available_width() - 78.).max(100.)),
            );
            field.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "GitHub number or URL")
            });
            let enter = field.lost_focus()
                && ui.input(|i| i.modifiers.is_none() && i.key_pressed(egui::Key::Enter));
            if focus || old != (self.kind, self.upstream) || enter {
                field.request_focus();
            }
            if field.changed() || old != (self.kind, self.upstream) {
                self.preview = None;
                self.error = None;
                self.pending = None;
                self.approved = false;
            }
            let ready = self.pending.is_none() && !self.query.trim().is_empty();
            load = ui.add_enabled(ready, egui::Button::new("Load")).clicked() || (ready && enter);
        });
        if load {
            self.preview = None;
            self.error = None;
            self.approved = false;
            match Query::parse(&self.query, self.kind) {
                Ok(query) => {
                    let path = project.path.clone();
                    let upstream = self.upstream;
                    self.pending = Some(Job::start(ui.ctx(), move || query.read(&path, upstream)));
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }

    /// The item read, shown before it replaces anything in the form.
    fn review(&mut self, ui: &mut egui::Ui, project: &Project) -> Option<Start> {
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match reply {
                Ok(preview) => self.preview = Some(preview),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if self.pending.is_some() {
            ui.spinner();
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(preview) = &self.preview {
            ui.add(egui::Label::new(&preview.label).truncate())
                .on_hover_text(&preview.label);
            if preview.cross_repo {
                ui.checkbox(
                    &mut self.approved,
                    format!("Use this task from another repository in {}", project.name),
                );
            }
            if preview
                .start
                .task
                .as_ref()
                .and_then(|t| t.review.as_ref())
                .is_some_and(|r| r.remote.is_none())
            {
                ui.weak("This repository is neither origin nor upstream. Only the link and prompt can be used with a local base.");
            }
            ui.weak("Use task replaces the proposed branch and first prompt. Review them before creating the workspace.");
            if controls::primary_button(ui, !preview.cross_repo || self.approved, "Use task")
                .clicked()
            {
                self.active = false;
                return self.preview.take().map(|p| p.start);
            }
        }
        None
    }
}

#[cfg(test)]
mod service_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;

    #[test]
    fn opening_lookup_redirects_typing_and_enter_and_escape_preserves_the_form() -> io::Result<()> {
        use super::super::tests::{fixture, preview};
        let tmp = tempfile::tempdir()?;
        let mut app = fixture(tmp.path())?;
        app.open_worktree_form();
        let Some(crate::Form::Worktree { name, .. }) = &mut app.form else {
            panic!("missing worktree form")
        };
        *name = "Keep this name".into();
        let mut h = preview(app);
        h.get_by_label("Choose task…").click();
        h.run_steps(4);
        // An invalid local input exercises Enter without contacting GitHub.
        h.input_mut()
            .events
            .push(egui::Event::Text("not-a-number".into()));
        h.run_steps(3);
        assert_eq!(h.state().creation_lookup.query, "not-a-number");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.state().creation_lookup.error.is_some());
        assert!(h.state().creation.is_none());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(!h.state().creation_lookup.active);
        assert!(
            matches!(&h.state().form, Some(crate::Form::Worktree { name, .. }) if name == "Keep this name")
        );
        Ok(())
    }

    #[test]
    fn a_url_fixes_the_kind_repository_and_number_and_rejects_unrelated_paths() {
        assert_eq!(Query::parse(" #18 ", Kind::Issue).unwrap().number, 18);
        let query = Query::parse(
            "https://github.com/Acme/app/pull/42#discussion",
            Kind::Issue,
        )
        .unwrap();
        assert_eq!(
            query,
            Query {
                repo: Some("Acme/app".into()),
                number: 42,
                kind: Kind::Pull
            }
        );
        for raw in [
            "#0",
            "-1",
            "https://other/Acme/app/issues/7",
            "https://u:p@github.com/a/b/pull/1",
            "https://github.com/a/b/issues/1/bad",
            "2147483648",
        ] {
            assert!(Query::parse(raw, Kind::Pull).is_err(), "{raw}");
        }
    }

    #[test]
    fn a_foreign_pr_is_link_only_and_a_fork_on_upstream_retains_the_reviewed_sha() {
        let query = Query::parse("https://github.com/team/repo/pull/12", Kind::Issue).unwrap();
        let reply = json!({"repository":"team/repo","kind":"pr","item":{
            "id":21,"number":12,"title":"Branch from fork","head":{"repo":{"full_name":"fork/repo"},"sha":"a".repeat(40)},
            "base":{"repo":{"full_name":"team/repo"},"sha":"b".repeat(40)}
        }});
        for (upstream, expected) in [(Some("team/repo"), Some("upstream")), (None, None)] {
            let preview = query.preview(&reply, Some("fork/repo"), upstream).unwrap();
            assert!(preview.cross_repo);
            let review = preview.start.task.unwrap().review.unwrap();
            assert_eq!(review.remote, expected);
            assert!(review.fork);
            assert_eq!(review.head, Some("a".repeat(40)));
        }
        let mut wrong = reply;
        wrong["repository"] = json!("other/repo");
        assert!(query.preview(&wrong, Some("team/repo"), None).is_err());
    }
}
