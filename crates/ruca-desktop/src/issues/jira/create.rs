//! Jira issue creation is separate from the list and board. Only the applied
//! project filter can preselect a project. Never infer a destination from JQL.

use super::{Preset, Query, link};
use crate::{controls, job::Job, theme, toast};
use eframe::egui::{self, Ui};
use ruca_workspace::jira::create::{
    Catalog, Draft, Field, Input, IssueType, Project, Screen, Submission,
};
use std::path::Path;

enum Metadata {
    Projects(Catalog),
    Types(Vec<IssueType>),
    Fields(Screen),
}

#[derive(Default)]
pub(super) struct Dialog {
    visible: bool,
    discarding: bool,
    catalog: Option<Catalog>,
    site_filter: Option<String>,
    assignees: Assignees,
    project: Option<Project>,
    types: Vec<IssueType>,
    kind: Option<IssueType>,
    screen: Option<Screen>,
    loading: Option<Job<Metadata>>,
    posting: Option<Job<Submission>>,
    project_filter: String,
    draft: Draft,
    failed: Option<String>,
    changed: bool,
    uncertain: Option<String>,
    checked: bool,
    created: Option<(String, String)>,
}

fn preselect<'a>(catalog: &'a Catalog, applied: &Query) -> Option<&'a Project> {
    if applied.mode == Preset::Custom || applied.project.trim().is_empty() {
        return None;
    }
    catalog.projects.iter().find(|project| {
        project.key.eq_ignore_ascii_case(applied.project.trim())
            || project.id == applied.project.trim()
    })
}

impl Dialog {
    fn dirty(&self) -> bool {
        self.uncertain.is_some()
            || !self.draft.summary.is_empty()
            || !self.draft.description.is_empty()
            || self.draft.values.values().flatten().any(|s| !s.is_empty())
    }

    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        let Draft {
            summary,
            description,
            values,
            ..
        } = &self.draft;
        let mut texts = [summary, description]
            .into_iter()
            .chain(values.values().flatten());
        if texts.any(|text| !text.trim().is_empty()) {
            places.push(crate::unsent::titled("New Jira issue", summary));
        }
    }

    /// Keeps the draft, a create that has not reported and the duplicate warning.
    pub(super) fn park(mut self) -> Option<Self> {
        self.visible = self.posting.is_some();
        self.discarding = false;
        self.loading = None;
        (self.dirty() || self.visible).then_some(self)
    }

    #[cfg(test)]
    pub(super) fn drafting(summary: &str) -> Self {
        let mut dialog = Self {
            visible: true,
            uncertain: Some("No reply".into()),
            ..Default::default()
        };
        dialog.draft.summary = summary.into();
        dialog
    }

    #[cfg(test)]
    pub(super) fn draft_title(&self) -> &str {
        &self.draft.summary
    }

    fn busy(&self) -> bool {
        self.loading.is_some() || self.posting.is_some()
    }

    fn ready(&self) -> bool {
        self.visible
            && !self.busy()
            && !self.changed
            && !self.discarding
            && self.failed.is_none()
            && (self.uncertain.is_none() || self.checked)
            && self.screen.as_ref().is_some_and(|screen| {
                self.catalog
                    .as_ref()
                    .is_some_and(|catalog| catalog.account == screen.account)
                    && self
                        .site_filter
                        .as_ref()
                        .is_none_or(|site| *site == screen.account.site)
                    && self.project.as_ref() == Some(&screen.project)
                    && self.kind.as_ref() == Some(&screen.kind)
                    && screen.validate(&self.draft).is_ok()
            })
    }

    fn load(&mut self, ctx: &egui::Context, path: &Path, applied: &Query) {
        if self.posting.is_some() {
            return;
        }
        self.failed = None;
        let site = applied.site.clone();
        self.site_filter.clone_from(&site);
        if let Some(filter) = &site
            && self
                .catalog
                .as_ref()
                .is_some_and(|catalog| catalog.account.site != *filter)
        {
            self.changed = self.dirty();
            self.catalog = None;
            self.project = None;
            self.types.clear();
            self.clear_type();
        }
        let path = path.to_owned();
        self.loading = Some(Job::start(ctx, move || {
            Catalog::read(&path, site.as_deref()).map(Metadata::Projects)
        }));
    }

    /// Remember the project only within an unchanged account and site. Project
    /// keys can name different records after a move, so check the numeric ID too.
    fn catalog(&mut self, next: Catalog, applied: &Query) -> Option<Project> {
        let changed = self
            .catalog
            .as_ref()
            .is_some_and(|old| old.account != next.account);
        let retained = self.project.as_ref().and_then(|old| {
            next.projects
                .iter()
                .find(|p| p.id == old.id && p.key == old.key)
        });
        let invalid = changed || self.project.is_some() && retained.is_none();
        let selected = if invalid {
            self.changed = self.dirty();
            None
        } else if self.dirty() {
            retained.or_else(|| preselect(&next, applied)).cloned()
        } else {
            preselect(&next, applied).cloned()
        };
        self.catalog = Some(next);
        self.types.clear();
        if self.project != selected || invalid {
            self.project = None;
            self.clear_type();
        }
        selected
    }

    fn clear_type(&mut self) {
        self.kind = None;
        self.screen = None;
        self.assignees = Assignees::default();
        self.draft.values.clear();
    }

    fn pick_project(&mut self, ctx: &egui::Context, path: &Path, project: Project) {
        if self.project.as_ref() != Some(&project) {
            self.clear_type();
        }
        self.types.clear();
        self.project = Some(project.clone());
        self.failed = None;
        let Some(catalog) = &self.catalog else { return };
        let account = catalog.account.clone();
        let path = path.to_owned();
        self.loading = Some(Job::start(ctx, move || {
            account.types(&path, &project).map(Metadata::Types)
        }));
    }

    fn pick_type(&mut self, ctx: &egui::Context, path: &Path, kind: IssueType) {
        if self.kind.as_ref() != Some(&kind) {
            self.clear_type();
        }
        let (Some(project), Some(catalog)) = (&self.project, &self.catalog) else {
            return;
        };
        let account = catalog.account.clone();
        let project = project.clone();
        self.kind = Some(kind.clone());
        self.failed = None;
        let path = path.to_owned();
        self.loading = Some(Job::start(ctx, move || {
            account.screen(&path, &project, &kind).map(Metadata::Fields)
        }));
    }

    fn poll(&mut self, ctx: &egui::Context, path: &Path, applied: &Query) {
        let Some(result) = self.loading.as_ref().and_then(Job::poll) else {
            return;
        };
        self.loading = None;
        match result {
            Err(error) => self.failed = Some(error.to_string()),
            Ok(Metadata::Projects(catalog)) => {
                if let Some(project) = self.catalog(catalog, applied) {
                    self.pick_project(ctx, path, project);
                }
            }
            Ok(Metadata::Types(types)) => {
                self.types = types;
                if self.kind.as_ref().is_some_and(|k| !self.types.contains(k)) {
                    self.changed = self.dirty();
                    self.clear_type();
                }
                let selected = self
                    .kind
                    .clone()
                    .or_else(|| (self.types.len() == 1).then(|| self.types[0].clone()));
                if let Some(selected) = selected {
                    self.pick_type(ctx, path, selected);
                }
            }
            Ok(Metadata::Fields(screen)) => {
                if self.screen.as_ref().is_some_and(|old| *old != screen) {
                    self.changed = self.dirty();
                    self.draft.values.clear();
                    self.assignees = Assignees::default();
                }
                self.screen = Some(screen);
            }
        }
        ctx.request_repaint();
    }

    fn submit(&mut self, ctx: &egui::Context, path: &Path) {
        if !self.ready() {
            return;
        }
        let Some(screen) = self.screen.clone() else {
            return;
        };
        let path = path.to_owned();
        let draft = self.draft.clone();
        self.checked = false;
        self.posting = Some(Job::start(ctx, move || Ok(screen.submit(&path, &draft))));
    }

    fn finish(&mut self, ctx: &egui::Context, result: Submission) -> bool {
        self.posting = None;
        match result {
            Submission::Created { key, url } => {
                toast::info(ctx, format!("Created Jira issue {key}"));
                *self = Self {
                    created: Some((key, url)),
                    ..Default::default()
                };
                true
            }
            Submission::Blocked(message) => {
                self.failed = Some(message);
                false
            }
            Submission::Unconfirmed(message) => {
                self.uncertain = Some(message);
                self.checked = false;
                false
            }
        }
    }

    pub fn button(&mut self, ui: &mut Ui, path: &Path, applied: &Query) -> Option<String> {
        if controls::ghost_button(
            ui,
            true,
            if self.dirty() {
                "Resume draft"
            } else {
                "New issue"
            },
        )
        .clicked()
        {
            self.visible = true;
            self.load(ui.ctx(), path, applied);
        }
        if let Some((key, url)) = &self.created
            && ui.link(key).on_hover_text(url).clicked()
        {
            return link(url);
        }
        None
    }

    pub fn show(&mut self, ctx: &egui::Context, path: &Path, applied: &Query) -> bool {
        if !self.visible {
            return false;
        }
        self.poll(ctx, path, applied);
        if let Some(result) = self.posting.as_ref().and_then(Job::poll) {
            let result = result.unwrap_or_else(|err| Submission::Unconfirmed(err.to_string()));
            if self.finish(ctx, result) {
                return true;
            }
        }
        let mut cancel = false;
        let mut discard = false;
        let mut submit = false;
        let posting = self.posting.is_some();
        let screen = ctx.screen_rect();
        let modal = egui::Modal::new(egui::Id::new(("jira-new-issue", path)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((screen.width() - 80.0).clamp(290.0, 620.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading("New Jira issue");
                if self.discarding {
                    ui.label("Discard the summary, description and selected fields?");
                    ui.horizontal(|ui| {
                        if controls::ghost_button(ui, true, "Keep editing").clicked() {
                            self.discarding = false;
                        }
                        discard =
                            controls::destructive_button(ui, true, "Confirm discard").clicked();
                    });
                    return;
                }
                if let Some(catalog) = &self.catalog {
                    let account = &catalog.account;
                    ui.label(format!("{} · {}", account.site, account.display_name))
                        .on_hover_text(&account.user);
                }
                if self.busy() {
                    ui.horizontal(|ui| {
                        crate::motion::spinner(ui);
                        ui.weak(if posting {
                            "Creating issue…"
                        } else {
                            "Loading Jira metadata…"
                        });
                    });
                }
                egui::ScrollArea::vertical()
                    .id_salt("jira-form")
                    .max_height((screen.height() - 225.0).max(110.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!posting, |ui| self.fields(ui, path, applied));
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if self.dirty()
                        && controls::ghost_button(ui, !posting, "Discard draft").clicked()
                    {
                        self.discarding = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        submit =
                            controls::primary_button(ui, self.ready(), "Create issue").clicked();
                        cancel = controls::ghost_button(ui, !posting, "Cancel")
                            .on_hover_text("Keep this draft in the current workspace")
                            .clicked();
                        if let (Some(project), Some(kind)) = (&self.project, &self.kind) {
                            ui.weak(format!("{} · {}", project.key, kind.name));
                        }
                    });
                });
            });
        if discard {
            *self = Self {
                created: self.created.take(),
                ..Default::default()
            };
        } else if submit {
            self.submit(ctx, path);
        } else if !posting && (cancel || modal.should_close()) {
            self.visible = false;
            self.discarding = false;
        }
        false
    }

    fn fields(&mut self, ui: &mut Ui, path: &Path, applied: &Query) {
        let p = theme::palette(ui.ctx());
        if let Some(error) = &self.failed {
            ui.colored_label(p.destructive, error);
            if controls::ghost_button(ui, true, "Reload Jira metadata").clicked() {
                self.load(ui.ctx(), path, applied);
            }
        }
        if self.changed {
            ui.colored_label(
                p.status_warning,
                "The destination or create screen changed. Review the project and fields.",
            );
            if controls::ghost_button(ui, true, "Use this destination for my draft").clicked() {
                self.changed = false;
            }
        }
        if let Some(message) = &self.uncertain {
            ui.colored_label(p.destructive, message);
            ui.weak("Check Jira before submitting again. The previous request may have created an issue.");
            ui.checkbox(
                &mut self.checked,
                "I checked that the issue was not created",
            );
        }
        ui.add_enabled_ui(!self.busy(), |ui| self.selectors(ui, path));
        let summary = ui.label("Summary");
        ui.add(
            egui::TextEdit::singleline(&mut self.draft.summary)
                .id_salt("summary")
                .hint_text("What needs attention?")
                .desired_width(f32::INFINITY),
        )
        .labelled_by(summary.id);
        if self.busy() && self.posting.is_none() {
            return;
        }
        let Some(screen) = &self.screen else {
            return;
        };
        if screen.description.is_some() || !self.draft.description.is_empty() {
            let label = ui.label(if screen.description == Some(true) {
                "Description *"
            } else {
                "Description"
            });
            ui.add(
                egui::TextEdit::multiline(&mut self.draft.description)
                    .id_salt("description")
                    .desired_rows(5)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        }
        for field in &screen.fields {
            ui.push_id(&field.key, |ui| {
                field_input(ui, screen, field, &mut self.draft);
                if field.key == "assignee"
                    && field.input == Input::User
                    && field.options.is_empty()
                    && !field.multiple
                {
                    self.assignees.show(ui, path, screen, &mut self.draft);
                }
            });
        }
        if let Err(error) = screen.validate(&self.draft) {
            ui.weak(error.to_string());
        }
    }

    fn selectors(&mut self, ui: &mut Ui, path: &Path) {
        let Some(catalog) = &self.catalog else { return };
        let project_label = |p: &Project| format!("{} · {}", p.key, p.name);
        let mut pick = None;
        ui.label("Project");
        egui::ComboBox::from_id_salt("jira-create-project")
            .width(ui.available_width())
            .selected_text(
                self.project
                    .as_ref()
                    .map(project_label)
                    .unwrap_or_else(|| "Choose a project".into()),
            )
            .show_ui(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.project_filter).hint_text("Find project"),
                );
                let wanted = self.project_filter.trim().to_lowercase();
                for project in &catalog.projects {
                    let label = project_label(project);
                    if label.to_lowercase().contains(&wanted)
                        && ui
                            .selectable_label(self.project.as_ref() == Some(project), label)
                            .clicked()
                    {
                        pick = Some(project.clone());
                    }
                }
            })
            .response
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    ui.is_enabled(),
                    "Choose Jira project",
                )
            });
        if catalog.projects.is_empty() {
            ui.weak("No projects available on this site.");
        }
        if let Some(project) = pick {
            self.project_filter.clear();
            self.pick_project(ui.ctx(), path, project);
            return;
        }
        if self.project.is_none() {
            return;
        }
        ui.label("Issue type");
        let mut choose = None;
        egui::ComboBox::from_id_salt("jira-create-type")
            .width(ui.available_width())
            .selected_text(
                self.kind
                    .as_ref()
                    .map(|k| k.name.as_str())
                    .unwrap_or("Choose an issue type"),
            )
            .show_ui(ui, |ui| {
                for kind in &self.types {
                    if ui
                        .selectable_label(self.kind.as_ref() == Some(kind), &kind.name)
                        .clicked()
                    {
                        choose = Some(kind.clone());
                    }
                }
            })
            .response
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    ui.is_enabled(),
                    "Choose Jira issue type",
                )
            });
        if !self.busy() && self.types.is_empty() {
            ui.weak("No issue types available for this project.");
        }
        if let Some(kind) = choose {
            self.pick_type(ui.ctx(), path, kind);
        }
    }
}

fn field_input(ui: &mut Ui, screen: &Screen, field: &Field, draft: &mut Draft) {
    let label = ui.label(format!(
        "{}{}",
        field.name,
        if field.required { " *" } else { "" }
    ));
    let values = draft.values.entry(field.key.clone()).or_default();
    if !field.options.is_empty() {
        let selected = field
            .options
            .iter()
            .filter(|opt| values.contains(&opt.id))
            .map(|opt| opt.label.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        egui::ComboBox::from_id_salt("choices")
            .width(ui.available_width())
            .selected_text(if selected.is_empty() {
                "Choose…"
            } else {
                &selected
            })
            .show_ui(ui, |ui| {
                if !field.required
                    && ui
                        .selectable_label(values.is_empty(), "Use default")
                        .clicked()
                {
                    values.clear();
                }
                for option in &field.options {
                    let mut checked = values.contains(&option.id);
                    if field.multiple {
                        if ui.checkbox(&mut checked, &option.label).changed() {
                            if checked {
                                values.push(option.id.clone());
                            } else {
                                values.retain(|v| *v != option.id);
                            }
                        }
                    } else if ui.selectable_label(checked, &option.label).clicked() {
                        *values = vec![option.id.clone()];
                    }
                }
            })
            .response
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    ui.is_enabled(),
                    format!("Choose {}", field.name),
                )
            });
        return;
    }
    if field.input == Input::Unsupported {
        ui.colored_label(
            theme::palette(ui.ctx()).destructive,
            "This required field needs Jira’s own editor.",
        );
        return;
    }
    if values.is_empty() {
        values.push(String::new());
    }
    let text = &mut values[0];
    let hint = match field.input {
        Input::User if screen.account.server => "Jira username",
        Input::User => "Jira account ID",
        Input::Date => "YYYY-MM-DD",
        Input::Parent => "Parent issue key",
        Input::Number => "Number",
        _ => "Text",
    };
    let hint = if field.multiple {
        format!("{hint} · comma-separated")
    } else {
        hint.to_owned()
    };
    let edit = if field.input == Input::Paragraph {
        egui::TextEdit::multiline(text).desired_rows(3)
    } else {
        egui::TextEdit::singleline(text)
    };
    ui.add(edit.hint_text(hint).desired_width(f32::INFINITY))
        .labelled_by(label.id);
    if field.input == Input::User
        && !field.multiple
        && controls::ghost_button(ui, true, "Use my account").clicked()
    {
        text.clone_from(&screen.account.user);
    }
}

#[derive(Default)]
struct Assignees {
    query: String,
    pending: Option<Job<Vec<(String, String)>>>,
    results: Vec<(String, String)>,
    message: Option<String>,
}

impl Assignees {
    fn show(&mut self, ui: &mut Ui, path: &Path, screen: &Screen, draft: &mut Draft) {
        ui.collapsing("Find assignee", |ui| {
            if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
                self.pending = None;
                match result {
                    Ok(rows) if rows.is_empty() => {
                        self.message = Some("No assignable users found.".into())
                    }
                    Ok(rows) => self.results = rows,
                    Err(error) => self.message = Some(error.to_string()),
                }
            }
            ui.horizontal(|ui| {
                let search = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Name"));
                if search.changed() {
                    self.pending = None;
                    self.results.clear();
                    self.message = None;
                }
                if controls::ghost_button(
                    ui,
                    self.pending.is_none() && !self.query.trim().is_empty(),
                    "Search Jira",
                )
                .clicked()
                {
                    let (screen, path, query) =
                        (screen.clone(), path.to_owned(), self.query.clone());
                    self.pending = Some(Job::start(ui.ctx(), move || {
                        screen.assignees(&path, &query)
                    }));
                    self.message = None;
                    self.results.clear();
                }
                if self.pending.is_some() {
                    crate::motion::spinner(ui);
                }
            });
            if let Some(message) = &self.message {
                ui.weak(message);
            }
            for (id, name) in &self.results {
                if ui
                    .selectable_label(
                        draft.values.get("assignee").and_then(|v| v.first()) == Some(id),
                        format!("{name} · {id}"),
                    )
                    .clicked()
                {
                    draft.values.insert("assignee".into(), vec![id.clone()]);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_workspace::jira::create::Account;
    use serde_json::json;

    fn catalog(site: &str) -> Catalog {
        Catalog {
            account: Account {
                site: site.into(),
                user: "user-1".into(),
                display_name: "Ada".into(),
                server: false,
                cloud_id: None,
            },
            projects: vec![Project {
                key: "APP".into(),
                id: "56".into(),
                name: "App team".into(),
            }],
        }
    }

    fn seeded() -> Dialog {
        let catalog = catalog("https://first.atlassian.net");
        let project = catalog.projects[0].clone();
        let kind = IssueType {
            id: "3".into(),
            name: "Task".into(),
            subtask: false,
        };
        let screen=Screen::from_metadata(&catalog.account,&project,&kind,&[
            json!({"key":"summary"}),
            json!({"key":"description"}),
            json!({"key":"assignee","name":"Assignee","schema":{"type":"user"}}),
            json!({"key":"priority","name":"Priority","required":true,"allowedValues":[{"id":"2","name":"High"}]}),
        ]).unwrap();
        Dialog {
            visible: true,
            project: Some(project),
            types: vec![kind.clone()],
            kind: Some(kind),
            screen: Some(screen),
            catalog: Some(catalog),
            ..Default::default()
        }
    }

    fn window() -> Harness<'static, Dialog> {
        let mut h = Harness::builder()
            .with_size(egui::vec2(820.0, 860.0))
            .build_ui_state(
                |ui, dialog: &mut Dialog| {
                    dialog.show(ui.ctx(), Path::new("offline"), &Query::default());
                },
                seeded(),
            );
        h.run_steps(4);
        h
    }

    #[test]
    fn every_control_has_a_name() {
        assert_eq!(crate::focus::tests::nameless(&window()), [""; 0]);
    }

    #[test]
    fn project_filter_uses_keys_or_ids_but_never_a_jql_draft() {
        let catalog = catalog("https://first.atlassian.net");
        let mut query = Query::default();
        for value in ["  app  ", "56"] {
            query.project = value.into();
            assert_eq!(preselect(&catalog, &query), Some(&catalog.projects[0]));
        }
        query.mode = Preset::Custom;
        query.jql = "project = APP".into();
        assert!(preselect(&catalog, &query).is_none());
    }

    #[test]
    fn changing_accounts_or_reusing_a_project_key_drops_the_screen_and_user_selections() {
        for change_site in [false, true] {
            let mut dialog = seeded();
            dialog.draft.summary = "Draft".into();
            dialog
                .draft
                .values
                .insert("assignee".into(), vec!["user-1".into()]);
            let mut next = catalog("https://first.atlassian.net");
            if change_site {
                next.account.site = "https://second.atlassian.net".into();
            } else {
                next.projects[0].id = "99".into();
            }
            let selected = dialog.catalog(
                next,
                &Query {
                    project: "APP".into(),
                    ..Default::default()
                },
            );
            assert!(selected.is_none() && dialog.changed);
            assert!(dialog.screen.is_none() && dialog.draft.values.is_empty());
            assert_eq!(dialog.draft.summary, "Draft");
            assert!(!dialog.ready());
        }
    }

    #[test]
    fn only_a_complete_form_is_enabled_and_cancel_keeps_the_draft() {
        let mut h = window();
        h.get_by_label("New Jira issue");
        h.get_by_label("https://first.atlassian.net · Ada");
        h.get_by_label("Create issue");
        assert!(!h.state().ready());
        h.state_mut().draft.summary = "New ticket".into();
        h.run_steps(5);
        assert!(!h.state().ready());
        h.get_by_label("Use my account").click();
        h.run_steps(3);
        assert_eq!(h.state().draft.values["assignee"], ["user-1"]);
        h.get_by_label("Choose Priority").click();
        h.run_steps(4);
        h.get_by_label("High").click();
        h.run_steps(5);
        assert_eq!(h.state().draft.values["priority"], ["2"]);
        assert!(h.state().ready());
        h.state_mut().site_filter = Some("https://different.atlassian.net".into());
        assert!(!h.state().ready());
        h.state_mut().site_filter = None;
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.state().dirty() && !h.state().visible);
        assert!(h.state().posting.is_none());
    }

    #[test]
    fn the_dialog_keeps_a_failed_draft_and_requires_a_duplicate_check_after_an_unknown_response() {
        let mut h = window();
        let ctx = h.ctx.clone();
        let dialog = h.state_mut();
        dialog.draft.summary = "New ticket".into();
        dialog
            .draft
            .values
            .insert("priority".into(), vec!["2".into()]);
        assert!(dialog.ready());
        dialog.posting = Some(Job::start(&ctx, || {
            Ok(Submission::Unconfirmed("Lost confirmation".into()))
        }));
        assert!(!dialog.ready());
        for _ in 0..100 {
            h.run_steps(2);
            if h.state().posting.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run_steps(6);
        h.get_by_label("Lost confirmation");
        assert_eq!(h.state().draft.summary, "New ticket");
        assert!(!h.state().ready());
        h.get_by_label("I checked that the issue was not created")
            .click();
        h.run_steps(3);
        assert!(h.state().ready() && h.state().posting.is_none());
        assert!(h.state_mut().finish(
            &ctx,
            Submission::Created {
                key: "APP-8".into(),
                url: "https://first.atlassian.net/browse/APP-8".into()
            }
        ));
        assert!(!h.state().dirty());
        assert_eq!(h.state().created.as_ref().unwrap().0, "APP-8");
    }
}
