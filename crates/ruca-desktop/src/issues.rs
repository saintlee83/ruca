//! Tasks keeps each provider's lists separate and discards them on workspace changes.

mod board;
mod filters;
mod gitlab;
mod jira;
pub(crate) mod jump;
mod linear;
mod original;
pub(crate) mod pick;
pub(crate) mod projects;
pub(crate) mod scope;
pub(crate) mod search;
pub(crate) mod table;
pub(crate) mod timeline;
pub(crate) mod workspaces;

use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::pulls::Pulls;
use crate::theme;
use eframe::egui::{self, Margin, pos2};
use ruca_workspace::{
    accounts::Access,
    github::{
        issues::Remote,
        work_items::tasks::{Kind, Page},
    },
};
use search::Search;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The longest prompt an issue turns into: it travels as one argument of the agent's command.
const PROMPT_LIMIT: usize = 16 * 1024;

#[derive(Debug, PartialEq)]
struct Issue {
    number: u64,
    title: String,
    body: String,
    author: String,
    labels: Vec<String>,
    state: &'static str,
    target: Option<ruca_workspace::github::issues::Target>,
    updated: String,
    assignees: Vec<String>,
    comments: u64,
    loaded: Instant,
    /// The account that read it, which is the one that may change it from here.
    access: Option<Box<Access>>,
}

fn issue_state(item: &Value) -> &'static str {
    // The issues API also has the pull requests.
    let pull = item["pull_request"].as_object();
    if item["state"] != "closed" {
        let draft = pull.is_some() && item["draft"] == true;
        return if draft { "Draft" } else { "Open" };
    }
    if pull.is_some_and(|pull| pull.get("merged_at").is_some_and(Value::is_string)) {
        return "Merged";
    }
    match item["state_reason"].as_str() {
        Some("completed") => "Completed",
        Some("not_planned") => "Not planned",
        Some("duplicate") => "Duplicate",
        _ => "Closed",
    }
}

fn parse(items: &[Value]) -> Vec<Issue> {
    items.iter().filter_map(Issue::from_item).collect()
}

impl Issue {
    fn from_item(item: &Value) -> Option<Self> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let names = |items: &Value, key: &str| {
            items
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|value| value[key].as_str().map(str::to_owned))
                .collect()
        };
        Some(Self {
            number: item["number"].as_u64()?,
            title: text(&item["title"]),
            body: text(&item["body"]),
            state: issue_state(item),
            author: text(&item["user"]["login"]),
            labels: names(&item["labels"], "name"),
            target: ruca_workspace::github::issues::Target::from_item(item),
            updated: text(&item["updated_at"]),
            assignees: names(&item["assignees"], "login"),
            comments: item["comments"].as_u64().unwrap_or_default(),
            loaded: Instant::now(),
            access: None,
        })
    }

    fn read_by(self, access: &Option<Box<Access>>) -> Self {
        Self {
            access: access.clone(),
            ..self
        }
    }

    /// Puts what is shown here into the item it was made from, for a list that keeps that.
    fn write_to(&self, item: &mut Value) {
        let named = |old: &Value, key: &str, names: &[String]| {
            let old = old.as_array().map(Vec::as_slice).unwrap_or_default();
            let named = |name: &String| {
                let known = old.iter().find(|value| value[key] == **name).cloned();
                known.unwrap_or_else(|| serde_json::json!({ key: name }))
            };
            names.iter().map(named).collect::<Value>()
        };
        let (state, reason) = match self.state {
            "Open" => ("open", None),
            "Completed" => ("closed", Some("completed")),
            "Not planned" => ("closed", Some("not_planned")),
            "Duplicate" => ("closed", Some("duplicate")),
            _ => ("closed", None),
        };
        item["labels"] = named(&item["labels"], "name", &self.labels);
        item["assignees"] = named(&item["assignees"], "login", &self.assignees);
        item["state"] = state.into();
        item["state_reason"] = reason.into();
        item["title"] = self.title.as_str().into();
        item["body"] = self.body.as_str().into();
        item["comments"] = self.comments.into();
        item["updated_at"] = self.updated.as_str().into();
    }

    fn item(&self, remote: Remote) -> Option<people::Item> {
        let access = self.access.clone();
        Some(people::Item::Issue(self.target.clone()?, remote, access))
    }

    /// Shows a text, label, assignee or state changed here before the issue is read again.
    fn apply_people(&mut self, remote: Remote, ctx: &egui::Context) {
        let Some(item) = self.item(remote) else {
            return;
        };
        let shared = people::editor(ctx, &item);
        let mut editor = shared.lock().unwrap();
        if let Some(item) = editor
            .confirmed(ctx, &self.updated, self.loaded)
            .and_then(Issue::from_item)
        {
            self.title = item.title;
            // The page saves the description by itself. Its own answer counts if both are from the
            // same second.
            if item.updated > self.updated {
                self.body = item.body;
            }
            // The state of a pull request is not changed here, and only the issues API has all
            // of it.
            if !self.target.as_ref().is_some_and(|target| target.is_pull()) {
                self.state = item.state;
            }
            self.labels = item.labels;
            self.assignees = item.assignees;
            self.updated = item.updated;
        }
    }
}

/// What a worktree for an issue starts with.
#[derive(Clone, Debug, PartialEq)]
pub struct Start {
    pub(crate) task: Option<workspaces::Task>,
    pub branch: String,
    pub prompt: String,
}

/// `issue-12-the-first-words-of-the-title`, in letters Git takes anywhere.
fn branch_name(number: u64, title: &str) -> String {
    let mut name = format!("issue-{number}");
    let words = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty());
    for word in words {
        if name.len() + word.len() >= 48 {
            break;
        }
        name.push('-');
        name.push_str(&word.to_ascii_lowercase());
    }
    name
}

pub(crate) fn github_start(item: &Value, repo: &str) -> std::io::Result<Start> {
    let issue = Issue::from_item(item)
        .filter(|i| {
            i.target
                .as_ref()
                .is_some_and(|t| t.repository().eq_ignore_ascii_case(repo))
        })
        .ok_or_else(|| std::io::Error::other("GitHub returned a different or incomplete issue."))?;
    Ok(start(&issue))
}

fn start(issue: &Issue) -> Start {
    if let Some(target) = issue.target.as_ref().filter(|target| target.is_pull()) {
        let review = workspaces::Review {
            repo: target.repository().to_owned(),
            number: issue.number,
            head: None,
            // The issues API does not tell.
            fork: true,
            remote: None,
        };
        return review.start(&issue.title);
    }
    // A fork and its upstream can have an issue with the same number.
    let url = issue.target.as_ref().map(|target| target.url());
    let link = url
        .as_ref()
        .map(|url| format!("\n{url}"))
        .unwrap_or_default();
    let mut prompt = format!(
        "Work on GitHub issue #{}: {}{link}\n\n{}",
        issue.number, issue.title, issue.body
    );
    if prompt.len() > PROMPT_LIMIT {
        let mut end = PROMPT_LIMIT;
        while !prompt.is_char_boundary(end) {
            end -= 1;
        }
        prompt.truncate(end);
    }
    Start {
        task: workspaces::Task::linked(url.as_deref()),
        branch: branch_name(issue.number, &issue.title),
        prompt: prompt.trim_end().to_owned(),
    }
}

/// Orca opens PRs first until the user chooses another list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum View {
    Issues,
    Projects,
    #[default]
    #[serde(other)]
    PRs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Source {
    Jira,
    Linear,
    GitLab,
    #[default]
    #[serde(other)]
    GitHub,
}

impl Source {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::Linear => "Linear",
            Self::Jira => "Jira",
            Self::GitLab => "GitLab",
        }
    }

    fn picker(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
        let color = theme::palette(ui.ctx()).foreground;
        match self {
            Self::Jira => icons::paint_brand(ui.painter(), rect, "jira", color),
            Self::Linear => icons::paint_brand(ui.painter(), rect, "linear", color),
            Self::GitHub => icons::paint_brand(ui.painter(), rect, "github", color),
            Self::GitLab => icons::paint(ui.painter(), rect, Icon::Gitlab, color),
        }
        egui::ComboBox::from_id_salt("task_source")
            .selected_text(self.name())
            .width(86.0)
            .show_ui(ui, |ui| {
                for source in [Self::GitHub, Self::GitLab, Self::Linear, Self::Jira] {
                    ui.selectable_value(self, source, source.name());
                }
            })
            .response
            .on_hover_text("Task source")
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    true,
                    format!("Task source: {}", self.name()),
                )
            });
    }
}

pub(super) struct Tasks {
    pub links: workspaces::Links,
    pub source: Source,
    gitlab: gitlab::Tasks,
    linear: linear::Tasks,
    jira: jira::Tasks,
    pub view: View,
    path: PathBuf,
    // Each remote owns its list, jobs, comment editor, and create dialog.
    issues: Option<Issues>,
    other_issues: Option<Issues>,
    // Inactive workspaces retain only edits and write receipts, never a
    // live list reader or a page of search hits.
    drafts: std::collections::HashMap<PathBuf, WorkspaceDrafts>,
    pulls: Option<Pulls>,
    projects: projects::Projects,
    /// The user wants to add the repository of a project's item to Ruca.
    pub(crate) add_project: bool,
    /// How the user left the tables of GitHub projects.
    pub(crate) table_columns: projects::grid::Layouts,
    /// Searches of the last run that no list has taken over yet.
    pub(crate) queries: search::Queries,
}

impl Tasks {
    pub fn new(view: View, source: Source) -> Self {
        Self {
            links: Default::default(),
            source,
            gitlab: Default::default(),
            linear: Default::default(),
            jira: Default::default(),
            view,
            path: PathBuf::new(),
            issues: None,
            other_issues: None,
            drafts: Default::default(),
            pulls: None,
            projects: Default::default(),
            add_project: false,
            table_columns: Default::default(),
            queries: Default::default(),
        }
    }

    pub(crate) fn saved_queries(&self) -> search::Queries {
        let mut queries = self.queries.clone();
        if let Some(search) = self.pulls.as_ref().and_then(|pulls| pulls.search.as_ref()) {
            queries.prs = search.saved();
        }
        if let Some(issues) = &self.issues {
            queries.issues = issues.search.saved();
        }
        queries
    }

    fn select_workspace(&mut self, path: &Path) {
        if self.path == path {
            return;
        }
        let selected = self
            .issues
            .as_ref()
            .map_or(Remote::Origin, |list| list.remote);
        let active = self.issues.take().and_then(Issues::park).map(Box::new);
        let other = self
            .other_issues
            .take()
            .and_then(Issues::park)
            .map(Box::new);
        let pulls = self.pulls.take().and_then(Pulls::park).map(Box::new);
        let linear = std::mem::take(&mut self.linear).park().map(Box::new);
        let jira = std::mem::take(&mut self.jira).park().map(Box::new);
        let projects = std::mem::take(&mut self.projects).park().map(Box::new);
        let issues = active.is_some() || other.is_some();
        let service = linear.is_some() || jira.is_some() || projects.is_some();
        if issues || pulls.is_some() || service {
            self.drafts.insert(
                std::mem::take(&mut self.path),
                WorkspaceDrafts {
                    selected,
                    active,
                    other,
                    pulls,
                    linear,
                    jira,
                    projects,
                },
            );
        }
        self.path = path.to_owned();
        self.gitlab = Default::default();
        if let Some(workspace) = self.drafts.remove(path) {
            self.pulls = workspace.pulls.map(|pulls| *pulls);
            self.linear = workspace.linear.map(|tasks| *tasks).unwrap_or_default();
            self.jira = workspace.jira.map(|tasks| *tasks).unwrap_or_default();
            self.projects = workspace.projects.map(|it| *it).unwrap_or_default();
            if workspace.active.is_none() && workspace.other.is_none() {
                return;
            }
            // An inactive upstream draft must not redirect an origin search.
            self.issues = Some(Issues::restore(workspace.selected, workspace.active));
            self.other_issues = workspace
                .other
                .map(|draft| Issues::restore(draft.remote, Some(draft)));
        }
    }

    #[cfg(test)]
    pub(crate) fn drafting(pulls: Pulls) -> Self {
        let mut tasks = Self::new(View::PRs, Source::GitHub);
        tasks.pulls = Some(pulls);
        tasks
    }

    /// Adds where text for GitHub was written in any workspace, and not sent. What the pages of
    /// pull requests hold is in the window's memory.
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        for list in self.issues.iter().chain(&self.other_issues) {
            list.creation.unsent(places);
            if let Some(open) = &list.open
                && let Some(issue) = list.rows.get(open.at)
            {
                open.unsent(issue, places);
            }
        }
        for kept in self.drafts.values() {
            for draft in kept.active.iter().chain(&kept.other) {
                if let Some(dialog) = &draft.new_issue {
                    dialog.unsent(places);
                }
                if let Some((issue, details)) = &draft.conversation {
                    details.unsent(issue, places);
                }
            }
        }
        let parked = || self.drafts.values();
        for pulls in parked()
            .filter_map(|kept| kept.pulls.as_deref())
            .chain(&self.pulls)
        {
            pulls.unsent(places);
        }
        let linear = parked().filter_map(|kept| kept.linear.as_deref());
        linear
            .chain([&self.linear])
            .for_each(|tasks| tasks.unsent(places));
        let jira = parked().filter_map(|kept| kept.jira.as_deref());
        jira.chain([&self.jira])
            .for_each(|tasks| tasks.unsent(places));
        for projects in parked().filter_map(|kept| kept.projects.as_deref()) {
            projects.unsent(places);
        }
        self.projects.unsent(places);
    }

    /// The choice of list follows the window. Each list loads only when first shown, and
    /// switching between them keeps the filters, open issue and any pull request draft.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> (Option<Start>, Option<String>) {
        self.select_workspace(path);
        let p = theme::palette(ui.ctx());
        controls::toolbar_rows(ui, p.card, |ui| {
            self.source.picker(ui);
            match self.source {
                Source::GitLab => return self.gitlab.toolbar(ui, path),
                Source::Linear => return self.linear.toolbar(ui, path),
                Source::Jira => return self.jira.toolbar(ui, path),
                Source::GitHub => {}
            }
            let views = [
                (View::PRs, "PRs"),
                (View::Issues, "Issues"),
                (View::Projects, "Projects"),
            ];
            if let Some(view) = controls::segmented(ui, self.view, &views) {
                self.view = view;
            }
            match self.view {
                View::Projects => self.projects.toolbar(ui),
                View::PRs => {
                    let pulls = self.pulls.get_or_insert_with(|| {
                        let search = Search::restore(Kind::PullRequest, &mut self.queries);
                        Pulls::tasks(path, ui.ctx(), search)
                    });
                    let ready = pulls.can_refresh();
                    let submit = pulls
                        .search()
                        .is_some_and(|search| search.field(ui, &[path], Remote::Origin, ready));
                    if refresh(ui, ready) || submit {
                        pulls.reload(ui.ctx());
                    }
                }
                View::Issues => {
                    let issues = self.issues.get_or_insert_with(|| {
                        let search = Search::restore(Kind::Issue, &mut self.queries);
                        Issues::open(path, ui.ctx(), Remote::Origin, search)
                    });
                    let ready = issues.can_refresh();
                    let submit = issues.open.is_none()
                        && issues.search.field(ui, &[path], issues.remote, ready);
                    if refresh(ui, ready) || submit {
                        issues.reload(path, ui.ctx());
                    }
                }
            }
        });
        match self.source {
            Source::GitLab => return self.gitlab.show(ui, path, markdown),
            Source::Linear => return self.linear.show(ui, path, markdown),
            Source::Jira => return self.jira.show(ui, path, markdown),
            Source::GitHub => {}
        }
        match self.view {
            View::Projects => {
                let shared = projects::Shared {
                    markdown,
                    links: &mut self.links,
                    columns: &mut self.table_columns,
                    add_project: &mut self.add_project,
                };
                self.projects.show(ui, path, shared)
            }
            View::PRs => {
                let url = self
                    .pulls
                    .as_mut()
                    .unwrap()
                    .show(ui, false, Some(&mut self.links));
                (self.links.start.take(), url)
            }
            View::Issues => {
                let issues = self.issues.as_mut().unwrap();
                let (choice, created) = issues.toolbar(ui, path);
                if let Some(remote) = choice {
                    // Drop the rest of this frame before accepting any row
                    // action for the old repository.
                    let next = self.other_issues.take().unwrap_or_else(|| {
                        Issues::open(path, ui.ctx(), remote, Search::new(Kind::Issue))
                    });
                    self.other_issues = self.issues.replace(next);
                    self.links.start = None;
                    self.links.open = None;
                    ui.ctx().request_discard("GitHub issue source changed");
                    return (None, None);
                }
                let (start, page) = ui
                    .push_id(("issues", path, issues.remote), |ui| {
                        issues.show(ui, path, markdown, &mut self.links)
                    })
                    .inner;
                (start, created.or(page))
            }
        }
    }
}

fn refresh(ui: &mut egui::Ui, enabled: bool) -> bool {
    controls::row_for(ui, 24.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            controls::icon_button(ui, Icon::Refresh, "Refresh").clicked()
        })
        .inner
    })
    .inner
}

/// Offer retries only for reads. A PR submission is handled by its own form.
pub(super) fn read_error(ui: &mut egui::Ui, error: &std::io::Error) -> bool {
    let p = theme::palette(ui.ctx());
    egui::Frame::new()
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.colored_label(p.destructive, error.to_string());
            if ruca_workspace::github::sign_in_helps(error) {
                crate::settings::github_way(ui);
            } else if error.kind() == std::io::ErrorKind::PermissionDenied {
                ui.label("Check that your GitHub sign-in has read access to this repository.");
            }
            controls::ghost_button(ui, true, "Retry").clicked()
        })
        .inner
}

pub(crate) mod comments;
mod create;
pub(crate) mod details;
pub(crate) mod images;
pub(crate) mod people;
#[cfg(test)]
mod remote_tests;

struct WorkspaceDrafts {
    selected: Remote,
    active: Option<Box<IssueDraft>>,
    other: Option<Box<IssueDraft>>,
    pulls: Option<Box<Pulls>>,
    linear: Option<Box<linear::Tasks>>,
    jira: Option<Box<jira::Tasks>>,
    projects: Option<Box<projects::Projects>>,
}

struct IssueDraft {
    remote: Remote,
    new_issue: Option<create::Dialog>,
    conversation: Option<(Issue, details::Details)>,
}

struct Issues {
    remote: Remote,
    repository: Option<String>,
    on_return: crate::github_refresh::OnReturn,
    rows: Vec<Issue>,
    order: table::Order,
    quiet: bool,
    needs_list: bool,
    open: Option<details::Details>,
    creation: create::Dialog,
    pending: Option<Job<(String, Page)>>,
    error: Option<std::io::Error>,
    search: Search,
}

impl Default for Issues {
    fn default() -> Self {
        Self {
            remote: Remote::Origin,
            repository: None,
            on_return: Default::default(),
            rows: vec![],
            order: Default::default(),
            quiet: false,
            needs_list: false,
            open: None,
            creation: create::Dialog::default(),
            pending: None,
            error: None,
            search: Search::new(Kind::Issue),
        }
    }
}

impl Issues {
    fn park(mut self) -> Option<IssueDraft> {
        let new_issue = self.creation.park();
        let conversation = self.open.take().and_then(|details| {
            let index = details.at;
            let kept = details.park()?;
            Some((self.rows.swap_remove(index), kept))
        });
        (new_issue.is_some() || conversation.is_some()).then_some(IssueDraft {
            remote: self.remote,
            new_issue,
            conversation,
        })
    }

    fn restore(remote: Remote, draft: Option<Box<IssueDraft>>) -> Self {
        let mut view = Self {
            remote,
            creation: create::Dialog::for_remote(remote),
            needs_list: true,
            ..Default::default()
        };
        let Some(draft) = draft else { return view };
        debug_assert_eq!(remote, draft.remote);
        if let Some(dialog) = draft.new_issue {
            view.creation = dialog;
        }
        if let Some((row, details)) = draft.conversation {
            // The row identifies the exact issue to recheck when its draft
            // becomes visible. It must never be presented as a whole list.
            view.rows.push(row);
            view.open = Some(details);
        }
        view
    }

    fn open(path: &Path, ctx: &egui::Context, remote: Remote, search: Search) -> Self {
        let mut pane = Self {
            remote,
            search,
            creation: create::Dialog::for_remote(remote),
            ..Default::default()
        };
        pane.reload(path, ctx);
        pane
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, path: &Path) -> (Option<Remote>, Option<String>) {
        let p = theme::palette(ui.ctx());
        let enabled =
            self.creation.idle() && !self.open.as_ref().is_some_and(details::Details::writing);
        controls::toolbar(ui, p.card, |ui| {
            let choice = ui
                .add_enabled_ui(enabled, |ui| {
                    controls::segmented(
                        ui,
                        self.remote,
                        &[(Remote::Origin, "Origin"), (Remote::Upstream, "Upstream")],
                    )
                })
                .inner;
            let mut created = None;
            if self.open.is_none() && choice.is_none() {
                created = self.creation.actions(ui, path);
                if let Some(repo) = &self.repository {
                    ui.add(egui::Label::new(egui::RichText::new(repo).weak().size(12.)).truncate())
                        .on_hover_text(repo);
                }
            }
            (choice, created)
        })
    }

    fn can_refresh(&self) -> bool {
        self.pending.is_none()
            && self
                .open
                .as_ref()
                .is_none_or(|detail| !detail.busy() && self.rows[detail.at].target.is_some())
    }

    fn reload(&mut self, path: &Path, ctx: &egui::Context) {
        self.quiet = false;
        self.on_return.started(ctx);
        if let Some(details) = &mut self.open {
            details.refresh(&self.rows[details.at], path, ctx);
            return;
        }
        self.needs_list = false;
        self.error = None;
        let path = path.to_owned();
        let (query, page) = self.search.request();
        let remote = self.remote;
        self.pending = Some(Job::start(ctx, move || {
            query.read_issues(&path, page, remote)
        }));
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
        links: &mut workspaces::Links,
    ) -> (Option<Start>, Option<String>) {
        if ((self.needs_list && self.open.is_none()) || self.on_return.due(ui.ctx()))
            && self.can_refresh()
            && self.error.is_none()
            && self.creation.idle()
            && self
                .open
                .as_ref()
                .is_none_or(details::Details::can_refresh_automatically)
        {
            self.reload(path, ui.ctx());
            self.quiet = self.open.is_none() && !self.rows.is_empty();
        }
        if let Some(details) = &mut self.open {
            let outcome = details.show(ui, path, &mut self.rows[details.at], markdown, links);
            if outcome.back {
                self.open = None;
                if self.needs_list {
                    self.rows.clear();
                    ui.ctx().request_repaint();
                }
            }
            return (outcome.start, outcome.url);
        }
        let start = self.show_list(ui, path, links);
        if self.creation.show(ui.ctx(), path, markdown) {
            self.reload(path, ui.ctx());
        }
        (start, None)
    }

    fn show_list(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        links: &mut workspaces::Links,
    ) -> Option<Start> {
        let p = theme::palette(ui.ctx());
        if let Some(result) = self.pending.as_ref().and_then(|job| job.poll()) {
            self.pending = None;
            self.quiet = false;
            match result {
                Ok((repo, page)) => {
                    self.repository = Some(repo);
                    self.search.loaded(&page);
                    let rows = parse(&page.rows).into_iter();
                    self.rows = rows.map(|issue| issue.read_by(&page.access)).collect();
                }
                Err(e) => {
                    self.repository = None;
                    self.rows.clear();
                    self.error = Some(e);
                }
            }
            ui.ctx().request_repaint();
        }
        if self.pending.is_none() && self.search.navigation(ui) {
            self.reload(path, ui.ctx());
        }
        if let Some(error) = &self.error
            && read_error(ui, error)
        {
            self.reload(path, ui.ctx());
        }
        let loading = self.pending.is_some() && !self.quiet;
        let found = self.error.is_none().then_some(self.rows.len());
        table::say(ui, false, loading, found);
        if loading {
            table::loading(ui, false);
            return None;
        }
        let mut started = None;
        if self.rows.is_empty() {
            if self.error.is_none() {
                controls::empty_state(
                    ui,
                    if self.search.filtered() {
                        "No matching issues."
                    } else {
                        "No open issues."
                    },
                );
            }
            return None;
        }
        let remote = self.remote;
        for issue in &mut self.rows {
            issue.apply_people(remote, ui.ctx());
        }
        people::notices(ui, self.rows.iter().filter_map(|issue| issue.item(remote)));
        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        };
        let wanted = self.search.local_filter();
        let shown = |issue: &&Issue| {
            wanted.is_empty()
                || format!(
                    "#{} {} {} {}",
                    issue.number,
                    issue.title,
                    issue.author,
                    issue.labels.join(" ")
                )
                .to_lowercase()
                .contains(&wanted)
        };
        let mut rows = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, issue)| shown(issue))
            .collect::<Vec<_>>();
        if rows.is_empty() {
            controls::empty_state(ui, "No matching issues.");
            return None;
        }
        let wide = self.order.header(ui, false, 16.);
        if wide {
            self.order.arrange(&mut rows);
        }
        egui::ScrollArea::vertical()
            .id_salt(("tasks-issues", path, self.search.list_key()))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(16, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (at, issue) in rows {
                            let label = format!("#{} {}", issue.number, issue.title);
                            let (rect, row) = controls::row(
                                ui,
                                if wide { 46. } else { 52. },
                                false,
                                true,
                                fill,
                                &label,
                            );
                            // Orca's row: the number in a pill, the title, its labels, the
                            // author under them, and Start at the trailing edge.
                            let start_rect = egui::Rect::from_center_size(
                                pos2(rect.right() - 49., rect.center().y),
                                egui::vec2(78., 24.),
                            );
                            let url = issue.target.as_ref().map(|target| target.url());
                            let create =
                                links.row(ui, &row, start_rect, issue.number, url.as_deref());
                            let top = rect.top() + 17.0;
                            let (icon, color) = match issue.state {
                                "Completed" => (Icon::CircleCheck, p.link),
                                "Duplicate" => (Icon::Copy, p.muted_foreground),
                                "Not planned" => (Icon::named("CircleSlash"), p.muted_foreground),
                                "Closed" => (Icon::named("CircleX"), p.destructive),
                                _ => (Icon::CircleDot, p.status_success),
                            };
                            let row = row.on_hover_text(format!(
                                "#{} {} · {}",
                                issue.number, issue.title, issue.state
                            ));
                            let assigned = people::assigned(&issue.assignees);
                            let item = issue.item(remote);
                            let editor = item.as_ref().map(|item| people::editor(ui.ctx(), item));
                            let mut editing = item
                                .as_ref()
                                .zip(editor.as_ref().map(|editor| editor.lock().unwrap()));
                            let state = match &editing {
                                Some((_, editor)) if editor.sending() => "Saving…",
                                _ => issue.state,
                            };
                            let pill_text = if state == "Open" {
                                format!("#{}", issue.number)
                            } else {
                                format!("#{} · {state}", issue.number)
                            };
                            let state_label =
                                format!("Status of #{}: {}", issue.number, issue.state);
                            if wide {
                                use table::Item;
                                let labels = issue.labels.iter().cloned().chain(assigned);
                                let mut cells = table::columns(rect);
                                if let Some((item, editor)) = &mut editing {
                                    let at = cells.status.expand2(egui::vec2(5., -10.));
                                    let button = people::hit(ui, at, item, "state", &state_label);
                                    editor.states(ui, &button, path, item, issue.state);
                                    let tools = cells.tools(2);
                                    editor.row(
                                        ui,
                                        tools,
                                        path,
                                        item,
                                        &issue.labels,
                                        &issue.assignees,
                                    );
                                }
                                cells.paint(
                                    ui,
                                    table::Data {
                                        detail: &labels.collect::<Vec<_>>().join(" · "),
                                        ..issue.data()
                                    },
                                    Some((state, color)),
                                );
                            } else {
                                let galley = controls::truncated(
                                    ui,
                                    &pill_text,
                                    theme::mono(11.0),
                                    p.muted_foreground,
                                    f32::INFINITY,
                                );
                                let pill = egui::Rect::from_min_size(
                                    pos2(rect.left() + 10.0, top - 9.0),
                                    egui::vec2(galley.size().x + 26.0, 18.0),
                                );
                                let mut end = start_rect.left() - 12.0;
                                if let Some((item, editor)) = &mut editing {
                                    let button = people::hit(ui, pill, item, "state", &state_label);
                                    editor.states(ui, &button, path, item, issue.state);
                                    let tools = rect.with_min_x(end - 48.).with_max_x(end);
                                    editor.row(
                                        ui,
                                        tools,
                                        path,
                                        item,
                                        &issue.labels,
                                        &issue.assignees,
                                    );
                                    end = tools.left() - 6.;
                                }
                                ui.painter().rect_stroke(
                                    pill,
                                    6,
                                    (1.0, theme::mix(p.border, 0.4, p.background)),
                                    egui::StrokeKind::Inside,
                                );
                                icons::paint(
                                    ui.painter(),
                                    egui::Rect::from_center_size(
                                        pos2(pill.left() + 10.0, top),
                                        egui::vec2(12.0, 12.0),
                                    ),
                                    icon,
                                    color,
                                );
                                ui.painter().galley(
                                    pos2(pill.left() + 19.0, top - galley.size().y / 2.0),
                                    galley,
                                    p.muted_foreground,
                                );
                                let mut x = pill.right() + 10.0;
                                x += controls::text(
                                    ui,
                                    pos2(x, top),
                                    (end - x) * 0.75,
                                    &issue.title,
                                    theme::sans(13.0),
                                    p.foreground,
                                ) + 8.0;
                                for name in &issue.labels {
                                    let chip = controls::truncated(
                                        ui,
                                        name,
                                        theme::sans(10.0),
                                        p.muted_foreground,
                                        120.0,
                                    );
                                    let size = chip.size() + egui::vec2(12.0, 4.0);
                                    if x + size.x > end {
                                        break;
                                    }
                                    let frame = egui::Rect::from_min_size(
                                        pos2(x, top - size.y / 2.0),
                                        size,
                                    );
                                    ui.painter().rect(
                                        frame,
                                        9,
                                        p.wash(0.04),
                                        (1.0, theme::mix(p.border, 0.4, p.background)),
                                        egui::StrokeKind::Inside,
                                    );
                                    ui.painter().galley(
                                        frame.center() - chip.size() / 2.0,
                                        chip,
                                        p.muted_foreground,
                                    );
                                    x += size.x + 6.0;
                                }
                                controls::text(
                                    ui,
                                    pos2(pill.left(), rect.top() + 37.0),
                                    end - pill.left(),
                                    &std::iter::once(issue.author.clone())
                                        .chain(assigned)
                                        .collect::<Vec<_>>()
                                        .join(" · "),
                                    theme::sans(12.0),
                                    p.muted_foreground,
                                );
                            }
                            ui.painter()
                                .hline(rect.x_range(), rect.bottom() - 0.5, p.hairline());
                            if create {
                                started = Some(start(issue));
                            } else if row.clicked() {
                                // The selected row now owns its own read.
                                // A late page response must never change its index.
                                self.pending = None;
                                self.quiet = false;
                                self.on_return.started(ui.ctx());
                                self.open = Some(details::Details::open(
                                    at,
                                    issue,
                                    path,
                                    ui.ctx(),
                                    self.remote,
                                ));
                            }
                        }
                    });
            });
        started
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_issue_filter_and_open_item_survive_switches_but_never_follow_another_workspace() {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_owned();
        let mut markdown = egui_commonmark::CommonMarkCache::default();
        let mut tasks = Tasks::new(View::Issues, Source::GitHub);
        tasks.path = path.clone();
        tasks.issues = Some(Issues::default());
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(760.0, 400.0))
            .build_ui_state(
                move |ui, tasks: &mut Tasks| {
                    tasks.show(ui, &path, &mut markdown);
                },
                tasks,
            );
        harness.get_by_label("No open issues.");
        assert!(harness.state().pulls.is_none());
        let issues = harness.state_mut().issues.as_mut().unwrap();
        issues.rows = parse(
            serde_json::json!([
                {"number": 8, "title": "Save", "user": {"login": "ada"}},
                {"number": 9, "title": "Open", "user": {"login": "lin"}}
            ])
            .as_array()
            .unwrap(),
        );
        issues.search.draft = "missing".into();
        harness.run_steps(2);
        harness.get_by_label("No matching issues.");
        harness.state_mut().issues.as_mut().unwrap().search.draft = "LIN".into();
        harness.run_steps(2);
        assert!(harness.query_by_label("#8 Save").is_none());
        harness.get_by_label("#9 Open").click();
        harness.run_steps(2);
        harness.get_by_label("Start workspace");
        harness.get_by_label("PRs").click();
        harness.run_steps(2);
        assert!(harness.query_by_label("Start workspace").is_none());
        harness.get_by_label("Issues").click();
        harness.run_steps(2);
        harness.get_by_label("Issue #9");
        harness.get_by_label("Back").click();
        harness.run_steps(2);
        harness.get_by_label("#9 Open");
        assert!(harness.query_by_label("#8 Save").is_none());

        harness.state_mut().path = root.path().join("other");
        harness.run_steps(2);
        assert_eq!(harness.state().view, View::Issues);
        assert!(harness.state().pulls.is_none());
        assert!(
            harness
                .state()
                .issues
                .as_ref()
                .unwrap()
                .search
                .draft
                .is_empty()
        );
        assert!(harness.query_by_label("#9 Open").is_none());
    }

    #[test]
    fn only_closed_issues_show_their_reported_close_reason() {
        for (reason, expected) in [
            ("completed", "Completed"),
            ("not_planned", "Not planned"),
            ("duplicate", "Duplicate"),
            ("unknown", "Closed"),
        ] {
            let mut row = serde_json::json!({"state":"closed","state_reason":reason});
            assert_eq!(issue_state(&row), expected);
            row["state"] = "open".into();
            assert_eq!(issue_state(&row), "Open");
        }
        let pull = |state: &str, draft: bool, merged: Value| {
            let row = serde_json::json!({"state":state,"draft":draft,"pull_request":{"merged_at":merged}});
            issue_state(&row)
        };
        assert_eq!(pull("open", false, Value::Null), "Open");
        assert_eq!(pull("open", true, Value::Null), "Draft");
        assert_eq!(pull("closed", true, Value::Null), "Closed");
        assert_eq!(
            pull("closed", false, "2026-01-01T08:00:00Z".into()),
            "Merged"
        );
    }

    #[test]
    fn an_issue_becomes_a_branch_name_and_a_first_prompt() {
        let listing = serde_json::json!({"items": [
            {"number": 12, "title": "Fix: the “Save” button — crashes on ünïcode paths!",
             "body": "Steps:\n1. open\n", "user": {"login": "ada"},
             "labels": [{"name": "bug"}, {"name": "editor"}]},
            {"title": "no number"},
            {"number": 13, "title": "Empty", "body": null, "user": null, "labels": []},
        ], "nextPage": null});
        let issues = parse(listing["items"].as_array().unwrap());
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].labels, ["bug", "editor"]);
        assert_eq!(issues[0].author, "ada");
        let started = start(&issues[0]);
        assert_eq!(
            started.branch,
            "issue-12-fix-the-save-button-crashes-on-n-code"
        );
        assert!(
            started
                .prompt
                .starts_with("Work on GitHub issue #12: Fix: the")
        );
        assert!(started.prompt.ends_with("Steps:\n1. open"));
        assert_eq!(start(&issues[1]).branch, "issue-13-empty");
        assert_eq!(start(&issues[1]).prompt, "Work on GitHub issue #13: Empty");
        // A long body is cut on a character, not in the middle of one.
        let long = Issue {
            number: 1,
            title: "t".into(),
            body: "é".repeat(PROMPT_LIMIT),
            author: String::new(),
            labels: vec![],
            state: "Open",
            target: None,
            updated: String::new(),
            assignees: vec![],
            comments: 0,
            loaded: Instant::now(),
            access: None,
        };
        assert!(start(&long).prompt.len() <= PROMPT_LIMIT);
    }
}
