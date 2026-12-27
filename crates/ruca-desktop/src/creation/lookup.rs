//! Explicit task lookup for a new workspace and for the links of one that exists. No service is
//! read before the user chooses it. A preview is scoped to one request and project. Changing the
//! query drops the old receiver.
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

fn service_of(link: &Reference) -> Option<issues::Source> {
    Some(match link.provider.as_str() {
        "github" => issues::Source::GitHub,
        "linear" => issues::Source::Linear,
        "jira" => issues::Source::Jira,
        "gitlab" => issues::Source::GitLab,
        _ => return None,
    })
}

/// `#12` without its sign.
fn digits(input: &str) -> &str {
    let input = input.trim();
    input.strip_prefix('#').unwrap_or(input)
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
            let digits = digits(input);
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

    /// With `either` the number can be an issue's or a pull request's: GitHub counts both together.
    fn read(self, root: &Path, upstream: bool, either: bool) -> io::Result<Preview> {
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
                kind: (!either).then(|| self.kind.name()),
            },
        )?;
        let remote = |source| {
            work_items::read(root, source, Items::Source)
                .ok()
                .and_then(|v| v["repository"].as_str().map(str::to_owned))
        };
        let origin = remote(Source::Origin);
        let upstream = remote(Source::Upstream);
        self.of_kind(&payload, either)
            .preview(&payload, origin.as_deref(), upstream.as_deref())
    }

    fn of_kind(mut self, payload: &serde_json::Value, either: bool) -> Self {
        if either {
            self.kind = match payload["kind"].as_str() {
                Some("pr") => Kind::Pull,
                _ => Kind::Issue,
            };
        }
        self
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
            title: title.to_owned(),
            start,
            cross_repo: remote != Some("origin"),
        })
    }
}

struct Preview {
    label: String,
    title: String,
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
    /// The text last looked at for the service it is from.
    seen: String,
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
        self.enter(ui, project);
        let was_active = self.active;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Create workspace").size(16.).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.toggle(ui, project, "Choose task…");
            });
        });
        let found = self.find(ui, project, was_active, false)?;
        Some((self.source, found.start))
    }

    /// The lookup below a line with `title` and its button, which has the focus again once the
    /// lookup closes. An item to link, and its title.
    pub(crate) fn link(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        title: impl FnOnce(&mut egui::Ui),
    ) -> (egui::Response, Option<(Reference, String)>) {
        let before = self.active;
        self.enter(ui, project);
        let was_active = self.active;
        let button = ui
            .horizontal(|ui| {
                title(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.toggle(ui, project, "Add link…")
                })
                .inner
            })
            .inner;
        let mut link = self.find(ui, project, was_active, true).and_then(|found| {
            let link = found.start.task.map(|task| Reference::parse(&task.url));
            if !matches!(link, Some(Ok(_))) {
                self.active = true;
                self.error = Some("This item has no web address, so it cannot be linked.".into());
            }
            Some((link?.ok()?, found.title))
        });
        if link.is_none() && self.active {
            link = self.unchecked(ui);
        }
        if before && !self.active {
            button.request_focus();
        }
        (button, link)
    }

    #[cfg(test)]
    pub(crate) fn reading(reader: issues::pick::Reader) -> Self {
        Self {
            finder: Finder::new(reader),
            ..Default::default()
        }
    }

    /// Whether something was typed or chosen that is not in use yet.
    pub(crate) fn unused(&self) -> bool {
        self.active
            && (!self.query.trim().is_empty() || self.pending.is_some() || self.preview.is_some())
    }

    fn enter(&mut self, ui: &mut egui::Ui, project: &Project) {
        // A draft reopened for another project must not get this one's results.
        if self.project != project.path {
            *self = self.fresh(project);
        }
        if self.active
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            *self = self.fresh(project);
        }
    }

    fn fresh(&self, project: &Project) -> Self {
        Self {
            project: project.path.clone(),
            finder: Finder::new(self.finder.reader),
            ..Default::default()
        }
    }

    fn toggle(&mut self, ui: &mut egui::Ui, project: &Project, open: &str) -> egui::Response {
        let label = if self.active { "Close lookup" } else { open };
        let button = ui.button(label);
        if button.clicked() {
            *self = Self {
                active: !self.active,
                ..self.fresh(project)
            };
        }
        button
    }

    fn find(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        was_active: bool,
        linking: bool,
    ) -> Option<Preview> {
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
        let mut switched = controls::segmented(ui, self.source, &sources);
        if linking && switched.is_none() {
            switched = self.pasted();
        }
        if let Some(source) = switched {
            *self = Self {
                active: true,
                source,
                seen: self.query.clone(),
                query: std::mem::take(&mut self.query),
                ..self.fresh(project)
            };
        }
        let focus = !was_active || switched.is_some();
        if self.source == issues::Source::GitHub {
            self.github(ui, project, focus, linking);
        } else {
            self.service(ui, project, focus);
        }
        self.review(ui, project, linking)
    }

    /// The service of a URL that was just pasted, when another one is chosen.
    fn pasted(&mut self) -> Option<issues::Source> {
        if self.seen == self.query {
            return None;
        }
        self.seen.clone_from(&self.query);
        service_of(&Reference::parse(&self.query).ok()?).filter(|source| *source != self.source)
    }

    /// A full URL names its item, so it can be linked without its service: offline, without an
    /// account that may read it, or when Ruca has no lookup for the service.
    fn unchecked(&mut self, ui: &mut egui::Ui) -> Option<(Reference, String)> {
        let failed =
            self.error.is_some() || self.source != issues::Source::GitHub && self.finder.failed();
        let Ok(link) = Reference::parse(&self.query) else {
            if failed && digits(&self.query).parse::<u64>().is_ok() {
                ui.weak("You can also paste the full URL of the item.");
            }
            return None;
        };
        if self.preview.is_some()
            || self.pending.is_some()
            || !failed && service_of(&link).is_some()
        {
            return None;
        }
        ui.weak("Ruca could not check this URL. You can link it as it is.");
        controls::ghost_button(ui, true, "Link without checking")
            .clicked()
            .then(|| {
                self.active = false;
                let title = crate::sidebar::display::link_label(&link);
                (link, title)
            })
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
            title: label.clone(),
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

    fn github(&mut self, ui: &mut egui::Ui, project: &Project, focus: bool, linking: bool) {
        let old = (self.kind, self.upstream);
        ui.horizontal_wrapped(|ui| {
            if !linking {
                ui.selectable_value(&mut self.kind, Kind::Issue, "Issue");
                ui.selectable_value(&mut self.kind, Kind::Pull, "Pull request");
                ui.separator();
            }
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
            // A link copied from the Files or Commits tab of a pull request names that tab too.
            let link = Reference::parse(&self.query).ok().filter(|_| linking);
            let text = link.as_ref().map_or(&self.query, |link| &link.url);
            match Query::parse(text, self.kind) {
                Ok(query) => {
                    let path = project.path.clone();
                    let upstream = self.upstream;
                    self.pending = Some(Job::start(ui.ctx(), move || {
                        query.read(&path, upstream, linking)
                    }));
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }

    /// The item read, shown before it is used.
    fn review(&mut self, ui: &mut egui::Ui, project: &Project, linking: bool) -> Option<Preview> {
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match reply {
                Ok(preview) => self.preview = Some(preview),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let end = match (&self.error, &self.preview) {
            (Some(error), _) => format!("Could not load the item: {error}"),
            (None, Some(preview)) => format!("Loaded {}", preview.label),
            (None, None) => String::new(),
        };
        let wait = self.pending.is_some().then_some("Loading the item");
        controls::say_loading(ui, ui.id().with("lookup"), wait, &end);
        if self.pending.is_some() {
            crate::motion::spinner(ui);
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(preview) = &self.preview {
            ui.add(egui::Label::new(&preview.label).truncate())
                .on_hover_text(&preview.label);
            if linking {
                if preview.cross_repo && project.kind == ruca_workspace::ProjectKind::Git {
                    ui.weak("This item is not from the project's origin repository.");
                }
                if controls::primary_button(ui, true, "Add link").clicked() {
                    self.active = false;
                    return self.preview.take();
                }
                return None;
            }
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
                return self.preview.take();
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
    fn a_link_finds_the_kind_of_its_number_and_leaves_the_form_of_a_new_workspace_alone() {
        let reply = |kind: &str, item| json!({"repository":"team/repo","kind":kind,"item":item});
        let pull = reply(
            "pr",
            json!({"id":21,"number":12,"title":"Layout","head":{"repo":{"full_name":"team/repo"},"sha":"a".repeat(40)},
                "base":{"repo":{"full_name":"team/repo"},"sha":"b".repeat(40)}}),
        );
        let issue = reply(
            "issue",
            json!({"id":5,"number":12,"title":"Layout","repository_url":"https://api.github.com/repos/team/repo"}),
        );
        for (payload, path) in [(&pull, "pull"), (&issue, "issues")] {
            for text in ["#12", "https://github.com/team/repo/issues/12"] {
                let query = Query::parse(text, Kind::Issue).unwrap();
                let found = query
                    .of_kind(payload, true)
                    .preview(payload, Some("team/repo"), None)
                    .unwrap();
                assert_eq!(found.title, "Layout");
                assert_eq!(
                    found.start.task.unwrap().url,
                    format!("https://github.com/team/repo/{path}/12")
                );
            }
        }
        let query = Query::parse("#12", Kind::Issue).unwrap();
        assert!(
            query
                .of_kind(&pull, false)
                .preview(&pull, None, None)
                .is_err()
        );
    }

    #[test]
    fn a_github_item_is_linked_once_it_is_read_or_by_its_url_when_it_cannot_be() {
        use egui_kittest::Harness;
        let project = Project {
            name: "app".into(),
            path: "missing-checkout".into(),
            kind: ruca_workspace::ProjectKind::Git,
        };
        type State = (Lookup, Vec<(Reference, String)>);
        let mut h = Harness::builder()
            .with_size(egui::vec2(420., 400.))
            .build_ui_state(
                move |ui, (lookup, added): &mut State| {
                    added.extend(lookup.link(ui, &project, |_| ()).1)
                },
                (Lookup::default(), vec![]),
            );
        let press = |h: &mut Harness<'_, State>, label: &str| {
            h.get_by_label(label).focus();
            h.run_steps(2);
            h.key_press(egui::Key::Enter);
            h.run_steps(3);
        };
        let link = "https://github.com/team/upstream/issues/9";
        press(&mut h, "Add link…");
        // One row of numbers for both kinds, so there is no kind to choose.
        assert!(h.query_by_label("Pull request").is_none());
        let query = Query::parse(link, Kind::Issue).unwrap();
        let payload = json!({"repository":"team/upstream","kind":"issue","item":{"id":5,"number":9,
            "title":"From upstream","repository_url":"https://api.github.com/repos/team/upstream"}});
        h.state_mut().0.preview = query.preview(&payload, Some("me/fork"), None).ok();
        h.run_steps(3);
        h.get_by_label("team/upstream #9 · From upstream");
        h.get_by_label("This item is not from the project's origin repository.");
        assert!(h.query_by_label("Link without checking").is_none());
        press(&mut h, "Add link");
        let (added, title) = h.state_mut().1.pop().unwrap();
        assert_eq!((&*added.url, &*title), (link, "From upstream"));
        assert!(h.get_by_label("Add link…").is_focused());

        press(&mut h, "Add link…");
        // The answer to a number without a GitHub remote, or without a network.
        h.state_mut().0.query = "#9".into();
        h.state_mut().0.error = Some("Could not reach GitHub.".into());
        h.run_steps(3);
        h.get_by_label("You can also paste the full URL of the item.");
        assert!(h.query_by_label("Link without checking").is_none());
        h.state_mut().0.query = format!("{link}#comment");
        h.run_steps(3);
        press(&mut h, "Link without checking");
        let (added, title) = h.state_mut().1.pop().unwrap();
        assert_eq!((&*added.url, &*title), (link, "GitHub #9"));

        // Ruca has no lookup for this service. The URL chooses the others by itself.
        press(&mut h, "Add link…");
        h.state_mut().0.query = "https://bitbucket.org/team/app/pull-requests/4".into();
        h.run_steps(3);
        h.get_by_label("Link without checking");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(!h.state().0.active && h.get_by_label("Add link…").is_focused());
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
