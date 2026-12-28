//! A combined GitHub list reads each selected project with its own local
//! checkout, credential selection, and page. No credential crosses rows.
use super::{
    Issue, Job, Kind, Page, Pulls, Remote, Search, Source, Start, View, controls, details, egui,
    table, theme,
    workspaces::{Links, Review},
};
use crate::{Desktop, Project, ProjectKind};
use egui::{Margin, Ui, pos2, vec2};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    path::PathBuf,
};

#[derive(Default)]
pub(crate) struct Scope {
    selected: Vec<Project>,
    draft: Option<BTreeSet<PathBuf>>,
    batch: Option<Box<Batch>>,
}

struct Batch {
    kind: Kind,
    search: Search,
    /// The list not shown now, with its search.
    other: Option<(Kind, Search)>,
    order: table::Order,
    todo: VecDeque<Project>,
    jobs: Vec<(Project, Job<Page>)>,
    results: BTreeMap<PathBuf, io::Result<Page>>,
    detail: Option<(Project, Detail)>,
}

enum Detail {
    Issue(Box<Issue>, Box<details::Details>),
    Pull(Box<Pulls>),
}

pub(crate) enum Action {
    Open(Project, super::workspaces::OpenTarget),
    Help(Project, Box<crate::pulls::actions::Request>),
    Browser(String),
    Create(Project, Start),
}

impl Scope {
    pub(crate) fn active(&self) -> bool {
        self.batch.is_some()
    }

    pub(crate) fn restore(
        &mut self,
        projects: &[Project],
        saved: &[String],
        view: View,
        queries: &mut super::search::Queries,
    ) {
        self.selected = projects
            .iter()
            .filter(|p| p.kind == ProjectKind::Git)
            .filter(|p| saved.iter().any(|path| p.path.to_str() == Some(path)))
            .cloned()
            .collect();
        if !self.selected.is_empty() {
            let mut batch = Batch::new(&self.selected, list_kind(view));
            batch.search = Search::restore(batch.kind, queries);
            self.batch = Some(Box::new(batch));
        }
    }

    /// The selected projects and their search, for the next launch.
    pub(crate) fn save(&self, queries: &mut super::search::Queries) -> Vec<String> {
        let Some(batch) = &self.batch else {
            return vec![];
        };
        *queries.of(batch.kind) = batch.search.saved();
        if let Some((kind, search)) = &batch.other {
            *queries.of(*kind) = search.saved();
        }
        self.selected
            .iter()
            .filter_map(|p| p.path.to_str().map(str::to_owned))
            .collect()
    }

    pub(crate) fn editing(&self) -> bool {
        let detail = self.batch.as_ref().and_then(|batch| batch.detail.as_ref());
        detail.is_some_and(|(_, detail)| match detail {
            Detail::Issue(_, panel) => !panel.can_refresh_automatically(),
            Detail::Pull(pulls) => pulls.holds_work(),
        })
    }

    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        let detail = self.batch.as_ref().and_then(|batch| batch.detail.as_ref());
        match detail {
            Some((_, Detail::Issue(issue, panel))) => panel.unsent(issue, places),
            Some((_, Detail::Pull(pulls))) => pulls.unsent(places),
            None => {}
        }
    }

    pub(crate) fn leave(&mut self) {
        self.batch = None;
        self.draft = None;
    }

    /// Removing one project must not discard another project's open editor.
    /// Retire only reads and rows that belonged to removed registrations.
    fn reconcile(&mut self, ui: &mut Ui, projects: &[Project]) -> bool {
        let Some(batch) = &mut self.batch else {
            return false;
        };
        let before = self.selected.len();
        self.selected.retain_mut(|project| {
            let Some(current) = projects
                .iter()
                .find(|p| p.path == project.path && p.kind == project.kind)
            else {
                return false;
            };
            if current.name != project.name {
                project.name.clone_from(&current.name);
            }
            true
        });
        let present = |path: &PathBuf| self.selected.iter().any(|p| &p.path == path);
        if self.selected.len() != before {
            batch.todo.retain(|project| present(&project.path));
            batch.jobs.retain(|(project, _)| present(&project.path));
            batch.results.retain(|path, _| present(path));
            batch.update_pages();
            crate::toast::info(ui.ctx(), "Removed unavailable projects from Tasks.");
            ui.ctx().request_repaint();
        }
        if let Some((project, detail)) = &mut batch.detail
            && !present(&project.path)
        {
            let retired = match detail {
                Detail::Issue(row, panel) => panel.detached(ui, row),
                Detail::Pull(pulls) => pulls.detached(ui),
            };
            if !retired {
                return false;
            }
            batch.detail = None;
            ui.ctx().request_repaint();
        }
        if self.selected.is_empty() {
            self.leave();
            return false;
        }
        true
    }

    pub(crate) fn picker(
        &mut self,
        ui: &mut Ui,
        projects: &[Project],
        current: Option<&Project>,
        view: View,
    ) {
        let git = || projects.iter().filter(|p| p.kind == ProjectKind::Git);
        if !self.active() && git().count() < 2 {
            return;
        }
        let locked = self.batch.as_ref().is_some_and(|b| b.detail.is_some());
        let label = if self.active() {
            format!("Selected projects ({})", self.selected.len())
        } else {
            "Choose projects".to_owned()
        };
        let toggle = ui
            .add_enabled(!locked, egui::Button::new(label).frame(false))
            .on_disabled_hover_text("Return to the list before changing projects.");
        let popup = egui::Popup::menu(&toggle)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if !popup.is_open() {
            self.draft = None;
        }
        let mut apply = false;
        let mut leave = false;
        popup.show(|ui|{
            ui.set_width(288.);
            let draft=self.draft.get_or_insert_with(||{
                if self.selected.is_empty(){current.into_iter().map(|p|p.path.clone()).collect()}
                else{self.selected.iter().map(|p|p.path.clone()).collect()}
            });
            draft.retain(|path|git().any(|p|p.path==*path));
            if ui.button("Current workspace").clicked(){leave=true;ui.close();}
            ui.separator();
            ui.weak("Combine GitHub lists from the selected projects. Each project uses its origin and account.");
            let mut all=!draft.is_empty() && draft.len()==git().count();
            if ui.checkbox(&mut all,"All Git projects").changed() {
                draft.clear();
                if all {draft.extend(git().map(|p|p.path.clone()));}
            }
            egui::ScrollArea::vertical().max_height(310.).show(ui,|ui|{
                for project in git(){
                    let mut on=draft.contains(&project.path);
                    if ui.checkbox(&mut on,&project.name).on_hover_text(project.path.display().to_string()).changed(){
                        if on {draft.insert(project.path.clone());}else{draft.remove(&project.path);}
                    }
                }
            });
            if controls::primary_button(ui,!draft.is_empty(),"Show selected").clicked(){apply=true;ui.close();}
        });
        if leave {
            self.leave();
        }
        if apply && let Some(draft) = self.draft.take() {
            self.selected = git().filter(|p| draft.contains(&p.path)).cloned().collect();
            self.batch = Some(Box::new(Batch::new(&self.selected, list_kind(view))));
        }
    }
}

fn list_kind(view: View) -> Kind {
    if view == View::PRs {
        Kind::PullRequest
    } else {
        Kind::Issue
    }
}

impl Batch {
    fn new(selected: &[Project], kind: Kind) -> Self {
        Self {
            kind,
            search: Search::new(kind),
            other: None,
            order: Default::default(),
            todo: selected.iter().cloned().collect(),
            jobs: vec![],
            results: Default::default(),
            detail: None,
        }
    }

    fn reload(&mut self, selected: &[Project]) {
        self.todo = selected.iter().cloned().collect();
        self.jobs.clear();
        self.results.clear();
    }

    fn poll(&mut self, ui: &Ui, store: &crate::Store) {
        let mut changed = false;
        for index in (0..self.jobs.len()).rev() {
            if let Some(result) = self.jobs[index].1.poll() {
                let (project, _) = self.jobs.swap_remove(index);
                self.results.insert(project.path, result);
                changed = true;
            }
        }
        while self.jobs.len() < 3
            && let Some(project) = self.todo.pop_front()
        {
            let path = project.path.clone();
            let (query, page) = self.search.request();
            let store = store.clone();
            self.jobs.push((
                project,
                Job::start(ui.ctx(), move || {
                    let owner = store.get(&path)?;
                    if owner.path != path || owner.kind != ProjectKind::Git {
                        return Err(io::Error::other("Project registration changed."));
                    }
                    if query.kind() == Kind::Issue {
                        query
                            .read_issues(&path, page, Remote::Origin)
                            .map(|(_, page)| page)
                    } else {
                        query.read(&path, page)
                    }
                }),
            ));
        }
        if changed {
            self.update_pages();
        }
    }

    fn update_pages(&mut self) {
        if self.jobs.is_empty() && self.todo.is_empty() {
            let pages = self
                .results
                .values()
                .filter_map(|v| v.as_ref().ok())
                .map(|p| p.pages)
                .max()
                .unwrap_or(1);
            let read = self.results.values().filter_map(|v| v.as_ref().ok());
            self.search.filters.saw(read.flat_map(|page| &page.rows));
            self.search.loaded(&Page {
                pages,
                rows: vec![],
                total: None,
                access: None,
            });
        }
    }

    fn detail(
        &mut self,
        ui: &mut Ui,
        selected: &[Project],
        markdown: &mut egui_commonmark::CommonMarkCache,
        links: &mut Links,
    ) -> Option<Action> {
        let (project, detail) = self.detail.as_mut()?;
        let (back, open, start) = match detail {
            Detail::Issue(row, panel) => {
                let reply = panel.show(ui, &project.path, row, markdown, links);
                (reply.back, reply.url, reply.start)
            }
            Detail::Pull(pulls) => {
                if pulls.unavailable() && ui.button("Back to selected projects").clicked() {
                    self.detail = None;
                    return None;
                }
                let url = pulls.show(ui, false, Some(links));
                (pulls.back_to_list(), url, links.start.take())
            }
        };
        let action = links
            .open
            .take()
            .map(|path| Action::Open(project.clone(), path))
            .or_else(|| {
                links
                    .help
                    .take()
                    .map(|help| Action::Help(project.clone(), Box::new(help)))
            })
            .or_else(|| start.map(|start| Action::Create(project.clone(), start)))
            .or_else(|| open.map(Action::Browser));
        if back {
            match detail {
                // GitHub's search can take a while to find out about a change.
                Detail::Issue(issue, _) => {
                    if let Some(Ok(page)) = self.results.get_mut(&project.path)
                        && let Some(item) = page
                            .rows
                            .iter_mut()
                            .find(|item| item["number"] == issue.number)
                    {
                        issue.write_to(item);
                    }
                }
                Detail::Pull(pulls) if pulls.list_stale() => self.reload(selected),
                Detail::Pull(_) => {}
            }
            self.detail = None;
            ui.ctx().request_repaint();
        }
        action
    }

    fn rows<'a>(&'a self, selected: &'a [Project]) -> Vec<Row<'a>> {
        let needle = self.search.local_filter();
        let mut rows = vec![];
        for project in selected {
            let Some(Ok(page)) = self.results.get(&project.path) else {
                continue;
            };
            for item in &page.rows {
                if let Some(row) = Row::parse(project, item, self.kind)
                    && (needle.is_empty()
                        || format!(
                            "#{} {} {} {}",
                            row.number, row.title, row.author, project.name
                        )
                        .to_lowercase()
                        .contains(&needle))
                {
                    rows.push(row);
                }
            }
        }
        rows.sort_by(|a, b| b.updated.cmp(a.updated));
        rows
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        selected: &[Project],
        store: &crate::Store,
        markdown: &mut egui_commonmark::CommonMarkCache,
        links: &mut BTreeMap<PathBuf, Links>,
        queries: &mut super::search::Queries,
    ) -> Option<Action> {
        if let Some((project, _)) = &self.detail {
            let owner = links.get_mut(&project.path)?;
            return self.detail(ui, selected, markdown, owner);
        }
        self.poll(ui, store);
        let loading = !self.jobs.is_empty() || !self.todo.is_empty();
        let mut reload = false;
        let mut kind = self.kind;
        let p = theme::palette(ui.ctx());
        controls::toolbar_rows(ui, p.card, |ui| {
            if let Some(choice) = controls::segmented(
                ui,
                self.kind,
                &[(Kind::PullRequest, "PRs"), (Kind::Issue, "Issues")],
            ) {
                kind = choice;
            }
            let paths: Vec<_> = selected.iter().map(|p| p.path.as_path()).collect();
            reload = self.search.field(ui, &paths, Remote::Origin, !loading)
                || super::refresh(ui, !loading);
        });
        if kind != self.kind {
            let mut next = Self::new(selected, kind);
            next.search = match self.other.take() {
                Some((_, search)) => search,
                None => Search::restore(kind, queries),
            };
            std::mem::swap(self, &mut next);
            self.other = Some((next.kind, next.search));
            ui.ctx().request_repaint();
            return None;
        }
        if reload || (!loading && self.search.navigation(ui)) {
            self.reload(selected);
            ui.ctx().request_repaint();
            return None;
        }
        let pulls = self.kind == Kind::PullRequest;
        if loading {
            table::say(ui, pulls, true, None);
            table::loading(ui, pulls);
            return None;
        }
        let errors: Vec<_> = selected
            .iter()
            .filter_map(|p| Some((p, self.results.get(&p.path)?.as_ref().err()?)))
            .collect();
        let failed = errors.len() == selected.len();
        if !errors.is_empty() {
            egui::CollapsingHeader::new(format!("Projects with errors · {}", errors.len()))
                .default_open(true)
                .show(ui, |ui| {
                    for (project, error) in errors {
                        ui.colored_label(p.destructive, format!("{} · {error}", project.name));
                    }
                });
        }
        if failed {
            table::say(ui, pulls, false, None);
            return None;
        }
        let wide = self.order.header(ui, false, 12.);
        let rows = self.rows(selected);
        table::say(ui, pulls, false, Some(rows.len()));
        if rows.is_empty() {
            controls::empty_state(ui, "No matching tasks in these projects.");
            return None;
        }
        let mut sorted = rows.iter().enumerate().collect::<Vec<_>>();
        if wide {
            self.order.arrange(&mut sorted);
        }
        let mut action = None;
        let mut picked = None;
        egui::ScrollArea::vertical()
            .id_salt(("combined-task-list", self.search.list_key()))
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        for (i, row) in sorted {
                            let label =
                                format!("{} #{} {}", row.project.name, row.number, row.title);
                            let (rect, response) = controls::row(
                                ui,
                                46.,
                                false,
                                true,
                                controls::RowFill {
                                    hover: p.hover(p.background),
                                    current: p.accent,
                                },
                                &label,
                            );
                            let button = egui::Rect::from_center_size(
                                pos2(rect.right() - 49., rect.center().y),
                                vec2(78., 24.),
                            );
                            if let Some(group) = links.get_mut(&row.project.path) {
                                if group.row(ui, &response, button, row.number, Some(&row.url)) {
                                    if let Some(start) = row.start(self.kind) {
                                        action = Some(Action::Create(row.project.clone(), start));
                                    }
                                } else if let Some(path) = group.open.take() {
                                    action = Some(Action::Open(row.project.clone(), path));
                                }
                            }
                            if wide {
                                use table::Item;
                                table::columns(rect).paint(
                                    ui,
                                    row.data(),
                                    Some((row.state, p.muted_foreground)),
                                );
                            } else {
                                let room = button.left() - rect.left() - 18.;
                                controls::text(
                                    ui,
                                    pos2(rect.left() + 6., rect.top() + 14.),
                                    room,
                                    row.title,
                                    theme::sans(13.),
                                    p.foreground,
                                );
                                controls::text(
                                    ui,
                                    pos2(rect.left() + 6., rect.top() + 32.),
                                    room,
                                    &format!(
                                        "{} · #{} · {}",
                                        row.project.name, row.number, row.state
                                    ),
                                    theme::sans(11.5),
                                    p.muted_foreground,
                                );
                            }
                            if response.on_hover_text(&row.url).clicked() {
                                picked = Some(i);
                            }
                        }
                    });
            });
        if let Some(at) = picked {
            let row = &rows[at];
            let project = row.project.clone();
            let page = self.results.get(&project.path)?.as_ref().ok()?;
            let detail = if self.kind == Kind::Issue {
                let issue = Issue::from_item(row.item)?.read_by(&page.access);
                let panel =
                    details::Details::open(0, &issue, &project.path, ui.ctx(), Remote::Origin);
                Detail::Issue(Box::new(issue), Box::new(panel))
            } else {
                Detail::Pull(Box::new(Pulls::selected_task(
                    &project.path,
                    row.item,
                    &page.access,
                    ui.ctx(),
                )?))
            };
            self.detail = Some((project, detail));
            ui.ctx().request_repaint();
        }
        action
    }
}

struct Row<'a> {
    project: &'a Project,
    item: &'a serde_json::Value,
    number: u64,
    title: &'a str,
    updated: &'a str,
    author: &'a str,
    state: &'static str,
    repo: &'a str,
    url: String,
}
impl<'a> Row<'a> {
    fn parse(project: &'a Project, item: &'a serde_json::Value, kind: Kind) -> Option<Self> {
        let number = item["number"].as_u64().filter(|n| *n > 0)?;
        let repo = item["base"]["repo"]["full_name"].as_str().or_else(|| {
            item["repository_url"]
                .as_str()?
                .strip_prefix("https://api.github.com/repos/")
        })?;
        let (part, state) = match kind {
            Kind::Issue => ("issues", super::issue_state(item)),
            Kind::PullRequest => (
                "pull",
                if item["pull_request"]["merged_at"].is_string() {
                    "Merged"
                } else if item["state"] == "closed" {
                    "Closed"
                } else if item["draft"] == true {
                    "Draft"
                } else {
                    "Open"
                },
            ),
        };
        Some(Self {
            project,
            item,
            repo,
            number,
            title: item["title"].as_str()?,
            updated: item["updated_at"].as_str().unwrap_or_default(),
            author: item["user"]["login"].as_str().unwrap_or_default(),
            state,
            url: format!("https://github.com/{repo}/{part}/{number}"),
        })
    }
    fn start(&self, kind: Kind) -> Option<Start> {
        match kind {
            Kind::Issue => super::github_start(self.item, self.repo).ok(),
            Kind::PullRequest => Some(
                Review {
                    repo: self.repo.into(),
                    number: self.number,
                    head: self.item["head"]["sha"].as_str().map(str::to_owned),
                    fork: self.item["head"]["repo"]["full_name"]
                        .as_str()
                        .is_none_or(|r| !r.eq_ignore_ascii_case(self.repo)),
                    remote: Some("origin"),
                }
                .start(self.title),
            ),
        }
    }
}

impl table::Item for Row<'_> {
    fn data(&self) -> table::Data<'_> {
        table::Data {
            number: self.number,
            title: self.title,
            detail: &self.project.name,
            author: self.author,
            updated: self.updated,
        }
    }
}

impl Desktop {
    pub(crate) fn selected_tasks(&mut self, ui: &mut Ui) -> Option<Action> {
        if !self.project_tasks.reconcile(ui, &self.projects) {
            return None;
        }
        let projects = &self.project_tasks.selected;
        let mut links = projects
            .iter()
            .map(|p| (p.path.clone(), self.task_links_for(p)))
            .collect();
        let batch = self.project_tasks.batch.as_mut()?;
        let action = batch.show(
            ui,
            projects,
            &self.store,
            &mut self.markdown,
            &mut links,
            &mut self.tasks.queries,
        );
        self.tasks.source = Source::GitHub;
        self.tasks.view = if batch.kind == Kind::Issue {
            View::Issues
        } else {
            View::PRs
        };
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Form, Store, configure_style};
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;
    use std::process::Command;

    fn app(root: &std::path::Path) -> io::Result<Desktop> {
        let store = Store::new(root.join("profile"));
        for name in ["api", "web"] {
            let path = root.join(name);
            std::fs::create_dir(&path)?;
            assert!(
                Command::new("git")
                    .current_dir(&path)
                    .args(["init", "-q", "-b", "main"])
                    .status()?
                    .success()
            );
            store.add(&path)?;
        }
        let mut app = Desktop::new(store)?;
        app.page = crate::Page::Tasks;
        app.tasks.view = View::Issues;
        app.tasks.source = Source::GitHub;
        app.listings_stale = false;
        app.agents.clear();
        Ok(app)
    }

    fn page(repo: &str, title: &str, day: &str) -> Page {
        Page {
            rows: vec![json!({
                "repository_url":format!("https://api.github.com/repos/team/{repo}"),
                "number":8,"id":if repo=="api"{12}else{13},"title":title,
                "user":{"login":"local"},"updated_at":day,
                "body":format!("Description from {repo}")
            })],
            pages: 1,
            total: Some(1),
            access: Some(Default::default()),
        }
    }
    fn loaded(app: &mut Desktop) {
        let selected = app.projects.clone();
        let mut batch = Batch::new(&selected, Kind::Issue);
        batch.todo.clear();
        batch.results.insert(
            selected[0].path.clone(),
            Ok(page("api", "First", "2026-12-15")),
        );
        batch.results.insert(
            selected[1].path.clone(),
            Ok(page("web", "Second", "2026-12-18")),
        );
        app.project_tasks = Scope {
            selected,
            draft: None,
            batch: Some(Box::new(batch)),
        };
    }

    #[test]
    fn selecting_projects_is_explicit_and_keeps_the_active_checkout_unchanged() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let app = app(tmp.path())?;
        let owner = app.workspace.clone();
        let mut h = Harness::builder()
            .with_size(vec2(960., 620.))
            .build_ui_state(
                |ui, app: &mut Desktop| {
                    app.project_tasks.picker(
                        ui,
                        &app.projects,
                        app.project.as_ref(),
                        app.tasks.view,
                    );
                },
                app,
            );
        h.run_steps(3);
        h.get_by_label("Choose projects").click();
        h.run_steps(4);
        h.get_by_label("All Git projects").click();
        h.run_steps(3);
        assert!(!h.state().project_tasks.active());
        h.get_by_label("Show selected").click();
        h.run_steps(3);
        assert_eq!(h.state().project_tasks.selected, h.state().projects);
        assert_eq!(
            h.state().project_tasks.batch.as_ref().unwrap().todo.len(),
            2
        );
        h.get_by_label("Selected projects (2)").click();
        h.run_steps(3);
        h.get_by_label("Current workspace").click();
        h.run_steps(3);
        assert!(!h.state().project_tasks.active());
        assert_eq!(h.state().workspace, owner);
        Ok(())
    }

    #[test]
    fn duplicate_numbers_start_the_clicked_project_and_use_its_link_and_prompt() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = app(tmp.path())?;
        let owner = app.project.clone();
        loaded(&mut app);
        let mut h = Harness::builder()
            .with_size(vec2(1390., 820.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&h.ctx);
        h.run_steps(4);
        let web = h.get_by_label("web #8 Second").rect();
        let api = h.get_by_label("api #8 First").rect();
        assert!(web.top() < api.top());
        h.get_all_by_label("Start #8")
            .find(|node| web.contains(node.rect().center()))
            .unwrap()
            .click();
        h.run_steps(4);
        let Some(Form::Worktree {
            project,
            prompt,
            source,
            from_issue,
            full_access,
            ..
        }) = &h.state().form
        else {
            panic!("Missing workspace form")
        };
        assert_eq!(project.name, "web");
        assert!(prompt.contains("Description from web"));
        assert_eq!(
            source.task.as_ref().unwrap().url,
            "https://github.com/team/web/issues/8"
        );
        assert!(*from_issue && !*full_access);
        assert_eq!(h.state().project, owner);
        assert!(h.state().session_starts.is_empty());
        Ok(())
    }

    #[test]
    fn a_failed_project_keeps_other_results_and_reload_discards_all_previous_receivers()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = app(tmp.path())?;
        loaded(&mut app);
        let projects = &app.project_tasks.selected;
        let batch = app.project_tasks.batch.as_mut().unwrap();
        batch
            .results
            .insert(projects[0].path.clone(), Err(io::Error::other("offline")));
        let rows = batch.rows(projects);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].project.name, "web");
        let ctx = egui::Context::default();
        batch.jobs.push((
            projects[0].clone(),
            Job::start(&ctx, || Ok(page("api", "obsolete", "2026-01-01"))),
        ));
        batch.reload(projects);
        assert!(batch.jobs.is_empty() && batch.results.is_empty());
        assert_eq!(batch.todo.len(), 2);
        Ok(())
    }

    #[test]
    fn a_search_that_fails_everywhere_shows_its_error_instead_of_an_empty_list() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = app(tmp.path())?;
        loaded(&mut app);
        for result in app
            .project_tasks
            .batch
            .as_mut()
            .unwrap()
            .results
            .values_mut()
        {
            *result = Err(io::Error::other("refused"));
        }
        let mut h = Harness::builder()
            .with_size(vec2(960., 620.))
            .build_ui_state(
                |ui, app: &mut Desktop| {
                    app.selected_tasks(ui);
                },
                app,
            );
        h.run_steps(4);
        h.get_by_label("api · refused");
        h.get_by_label("web · refused");
        assert!(
            h.query_by_label("No matching tasks in these projects.")
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn a_launch_restores_the_registered_selection_and_its_search() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = app(tmp.path())?;
        loaded(&mut app);
        let search = &mut app.project_tasks.batch.as_mut().unwrap().search;
        assert!(search.apply("is:closed (crash OR hang)".into()));
        app.tasks.queries.prs = "base:main".into();
        let ctx = egui::Context::default();
        app.save_state(&ctx);
        let reopen = || Desktop::new(Store::new(tmp.path().join("profile")));
        let again = reopen()?;
        let scope = &again.project_tasks;
        assert_eq!(scope.selected, app.projects);
        let batch = scope.batch.as_ref().unwrap();
        assert_eq!(batch.kind, Kind::Issue);
        assert_eq!(batch.search.saved(), "is:closed (crash OR hang)");
        assert_eq!(batch.todo.len(), 2);
        assert!(batch.jobs.is_empty());
        assert_eq!(again.tasks.queries.prs, "base:main");
        assert!(again.tasks.queries.issues.is_empty());
        // Opening and closing without a visit to Tasks keeps everything.
        assert!(again.snapshot(&ctx).task_projects == app.saved.task_projects);
        assert!(again.snapshot(&ctx).task_queries == app.saved.task_queries);

        // The other list takes over its own search, and the first one keeps its own.
        let mut h = Harness::builder()
            .with_size(vec2(960., 620.))
            .build_ui_state(
                |ui, app: &mut Desktop| {
                    app.selected_tasks(ui);
                },
                again,
            );
        h.run_steps(2);
        h.get_by_label("PRs").click();
        h.run_steps(4);
        let batch = h.state().project_tasks.batch.as_ref().unwrap();
        assert_eq!(batch.kind, Kind::PullRequest);
        assert_eq!(batch.search.saved(), "base:main");
        // The workspace's own list, with another search, does not replace the hidden one.
        h.state_mut().tasks.issues = Some(super::super::Issues::default());
        assert!(h.state().snapshot(&ctx).task_queries == app.saved.task_queries);
        h.get_by_label("Issues").click();
        h.run_steps(4);
        let batch = h.state().project_tasks.batch.as_ref().unwrap();
        assert_eq!(batch.search.saved(), "is:closed (crash OR hang)");
        assert!(h.state().snapshot(&ctx).task_queries == app.saved.task_queries);

        app.store.remove(&app.projects[1].path)?;
        let again = reopen()?;
        assert_eq!(again.project_tasks.selected, app.projects[..1]);
        // A selection the user left stays closed, and its search with it.
        app.project_tasks.leave();
        app.save_state(&ctx);
        let again = reopen()?;
        assert!(!again.project_tasks.active());
        assert!(again.tasks.queries.issues.is_empty());
        Ok(())
    }

    #[test]
    fn removing_a_different_project_keeps_the_open_conversation_and_retiring_its_owner_offers_copy()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = app(tmp.path())?;
        loaded(&mut app);
        let remaining = app.projects[0].clone();
        let removed = app.projects[1].clone();
        let mut h = Harness::builder()
            .with_size(vec2(1100., 830.))
            .build_ui_state(
                |ui, app: &mut Desktop| {
                    app.selected_tasks(ui);
                },
                app,
            );
        configure_style(&h.ctx);
        h.run_steps(3);
        h.get_by_label("api #8 First").click();
        h.run_steps(4);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(&h.state().project_tasks.batch.as_ref().unwrap().detail,Some((_,Detail::Issue(_,panel))) if panel.busy())
        {
            h.run_steps(2);
            assert!(std::time::Instant::now() < deadline);
        }
        h.run_steps(3);
        let field = egui::accesskit::Role::MultilineTextInput;
        h.get_by_role(field).click();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Text("Keep my reply".to_owned()));
        h.run_steps(3);
        assert_eq!(
            h.get_by_role(field).value().as_deref(),
            Some("Keep my reply")
        );
        let mut unsent = vec![];
        h.state().project_tasks.unsent(&mut unsent);
        assert!(unsent.len() == 1 && unsent[0].contains('8'), "{unsent:?}");
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.projects.retain(|p| p.path == remaining.path);
        let batch = app.project_tasks.batch.as_mut().unwrap();
        batch.todo.push_back(removed.clone());
        batch.jobs.push((
            removed,
            Job::start(&ctx, || Ok(page("web", "stale", "2026-12-20"))),
        ));
        h.run_steps(4);
        let scope = &h.state().project_tasks;
        assert_eq!(scope.selected.len(), 1);
        assert_eq!(scope.selected[0], remaining);
        let batch = scope.batch.as_ref().unwrap();
        assert!(batch.jobs.is_empty() && batch.todo.is_empty());
        assert_eq!(batch.results.len(), 1);
        assert_eq!(
            h.get_by_role(field).value().as_deref(),
            Some("Keep my reply")
        );
        h.state_mut().projects.clear();
        h.run_steps(4);
        h.get_by_label("Project removed");
        h.get_by_label("Keep my reply");
        h.get_by_label("Copy comment");
        assert!(h.query_by_label("Post comment").is_none());
        h.get_by_label("Discard drafts").click();
        h.run_steps(3);
        assert!(!h.state().project_tasks.active());
        Ok(())
    }

    #[test]
    fn removing_the_project_of_an_open_pull_request_still_reports_a_merge_under_way()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        for refused in [true, false] {
            let root = tmp.path().join(refused.to_string());
            std::fs::create_dir(&root)?;
            let mut app = app(&root)?;
            loaded(&mut app);
            let removed = app.projects[0].clone();
            let mut h = Harness::builder()
                .with_size(vec2(960., 620.))
                .build_ui_state(
                    |ui, app: &mut Desktop| {
                        app.selected_tasks(ui);
                    },
                    app,
                );
            let (reply, replies) = std::sync::mpsc::channel();
            let pulls = Pulls::merging(&removed.path, &h.ctx, replies);
            let batch = h.state_mut().project_tasks.batch.as_mut().unwrap();
            batch.detail = Some((removed.clone(), Detail::Pull(Box::new(pulls))));
            // Nothing else may take the place of the page meanwhile.
            assert!(h.state().project_tasks.editing());
            h.state_mut().projects.retain(|p| p.path != removed.path);
            h.run_steps(3);
            h.get_by_label("Project removed");
            h.get_by_label("Waiting for GitHub to confirm the submitted change…");
            let result = if refused {
                Err(io::Error::other("It conflicts."))
            } else {
                Ok(())
            };
            reply.send(result).unwrap();
            let waiting = |h: &Harness<'_, Desktop>| {
                let label = "Waiting for GitHub to confirm the submitted change…";
                h.query_by_label(label).is_some()
            };
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while waiting(&h) {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
                h.run_steps(1);
            }
            if refused {
                h.get_by_label("owner/repo #7");
                h.get_by_label("It conflicts.");
                h.get_by_label("Close").click();
            }
            h.run_steps(3);
            // Back to the list of the projects that are left.
            h.get_by_label("web #8 Second");
            assert_eq!(h.state().project_tasks.selected.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn an_issue_changed_on_its_page_shows_the_change_in_the_combined_list() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = app(tmp.path())?;
        loaded(&mut app);
        let project = app.projects[0].clone();
        let batch = app.project_tasks.batch.as_mut().unwrap();
        let Some(Ok(page)) = batch.results.get_mut(&project.path) else {
            panic!("missing page")
        };
        page.rows[0]["labels"] = json!([{"name":"bug","color":"ff0000"}]);
        let mut issue = Issue::from_item(&page.rows[0]).unwrap();
        for state in ["Open", "Closed", "Completed", "Not planned", "Duplicate"] {
            issue.state = state;
            issue.write_to(&mut page.rows[0]);
            assert_eq!(super::super::issue_state(&page.rows[0]), state);
        }
        issue.title = "Changed".into();
        issue.state = "Not planned";
        issue.labels.push("later".into());
        issue.assignees = vec!["someone".into()];
        let panel = details::Details::new(0);
        batch.detail = Some((
            project.clone(),
            Detail::Issue(Box::new(issue), Box::new(panel)),
        ));
        let mut h = Harness::builder()
            .with_size(vec2(1100., 620.))
            .build_ui_state(
                |ui, app: &mut Desktop| {
                    app.selected_tasks(ui);
                },
                app,
            );
        h.run_steps(3);
        h.get_by_label("Back").click();
        h.run_steps(4);
        h.get_by_label("api #8 Changed");
        h.get_by_label("web #8 Second");
        let batch = h.state().project_tasks.batch.as_ref().unwrap();
        let Some(Ok(page)) = batch.results.get(&project.path) else {
            panic!("the list is read again")
        };
        let item = &page.rows[0];
        assert_eq!(super::super::issue_state(item), "Not planned");
        assert_eq!(
            item["labels"],
            json!([{"name":"bug","color":"ff0000"},{"name":"later"}])
        );
        assert_eq!(item["assignees"][0]["login"], "someone");
        assert_eq!(item["user"]["login"], "local");
        Ok(())
    }

    #[test]
    fn a_window_too_narrow_for_the_columns_does_not_keep_their_sort_order() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = app(tmp.path())?;
        loaded(&mut app);
        let mut h = Harness::builder()
            .with_size(vec2(1100., 620.))
            .build_ui_state(
                |ui, app: &mut Desktop| {
                    app.selected_tasks(ui);
                },
                app,
            );
        h.run_steps(3);
        let first_on_top = |h: &Harness<'_, Desktop>| {
            let top = |label| h.get_by_label(label).rect().top();
            top("api #8 First") < top("web #8 Second")
        };
        assert!(!first_on_top(&h));
        h.get_by_label("Sort page by Title").click();
        h.run_steps(3);
        assert!(first_on_top(&h));
        h.set_size(vec2(600., 620.));
        h.run_steps(3);
        assert!(!first_on_top(&h));
        Ok(())
    }
}
