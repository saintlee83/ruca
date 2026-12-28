//! Explicit, account-bound creation from the Linear page. Each draft keeps
//! its request UUID through failed submissions and reopening the dialog.

use super::{Job, Linear, Team, field, link, team_page, text};
use crate::{controls, icons::Icon, theme};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::Uuid;
use ruca_workspace::linear::IssueFields;
use serde_json::Value;
use std::{io, path::Path};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Issue,
    Project,
}

impl Kind {
    fn heading(self) -> &'static str {
        match self {
            Self::Issue => "New Linear issue",
            Self::Project => "New Linear project",
        }
    }

    fn action(self) -> &'static str {
        match self {
            Self::Issue => "Create issue",
            Self::Project => "Create project",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Issue => "Issue title",
            Self::Project => "Project name",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Owner {
    account: Option<String>,
    viewer: String,
    organization: String,
}

impl Owner {
    pub(super) fn read(who: &Value) -> io::Result<Self> {
        Ok(Self {
            account: who["accountName"].as_str().map(str::to_owned),
            viewer: field(&who["id"])?,
            organization: field(&who["organization"]["id"])?,
        })
    }

    pub(super) fn verify(&self, current: &Self) -> io::Result<()> {
        if self != current {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The Linear account or organization changed. Switch back before submitting this draft.",
            ));
        }
        Ok(())
    }
}

struct Directory {
    owner: Owner,
    label: String,
    teams: Vec<Team>,
    next: Option<String>,
}

impl Directory {
    fn read(path: &Path, after: Option<&str>) -> io::Result<Self> {
        let (client, identity) = Linear::for_creation(path)?;
        let owner = Owner::read(&identity)?;
        let label = [
            owner.account.as_deref().unwrap_or("Default account"),
            identity["displayName"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&owner.viewer),
            identity["organization"]["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&owner.organization),
        ]
        .join("  ·  ");
        let data = client.teams(100, after)?;
        let (mut teams, next) = team_page(&data)?;
        if next.is_some() && next.as_deref() == after {
            return Err(io::Error::other("Linear repeated a team page."));
        }
        for (team, raw) in teams.iter_mut().zip(super::nodes(&data)?) {
            let key = text(&raw["key"]);
            if !key.is_empty() {
                team.name = format!("{key} · {}", team.name);
            }
        }
        Ok(Self {
            owner,
            label,
            teams,
            next,
        })
    }
}

#[derive(Clone)]
struct Draft {
    id: Uuid,
    kind: Kind,
    owner: Option<Owner>,
    team: Option<String>,
    title: String,
    description: String,
    priority: Option<u8>,
    due: String,
    assign_me: bool,
    error: Option<String>,
}

impl Draft {
    fn new(kind: Kind, team: Option<&str>) -> Self {
        Self {
            id: Uuid::new_v4(),
            kind,
            owner: None,
            team: team.map(str::to_owned),
            title: String::new(),
            description: String::new(),
            priority: None,
            due: String::new(),
            assign_me: false,
            error: None,
        }
    }

    fn has_input(&self) -> bool {
        !self.title.is_empty()
            || !self.description.is_empty()
            || self.priority.is_some()
            || !self.due.is_empty()
            || self.assign_me
            || self.error.is_some()
    }

    fn problem(&self) -> Option<&'static str> {
        let title = self.title.trim();
        if title.len() > 1024 || title.chars().any(char::is_control) {
            return Some("Use a single-line title of at most 1,024 bytes.");
        }
        if self.description.len() > 65_536 || self.description.contains('\0') {
            return Some("Use a description of at most 64 KiB without NUL characters.");
        }
        let date = self.due.trim();
        if !date.is_empty()
            && !date
                .parse::<jiff::civil::Date>()
                .is_ok_and(|d| d.to_string() == date)
        {
            return Some("Use a valid due date in YYYY-MM-DD format.");
        }
        None
    }

    fn issue_fields(&self, owner: &Owner) -> IssueFields {
        IssueFields {
            title: Some(self.title.trim().into()),
            description: (!self.description.is_empty()).then(|| self.description.clone()),
            priority: self.priority,
            assignee: self.assign_me.then(|| Some(owner.viewer.clone())),
            due_date: (!self.due.trim().is_empty()).then(|| Some(self.due.trim().to_owned())),
            ..Default::default()
        }
    }

    fn submit(&self, path: &Path) -> io::Result<Receipt> {
        let (client, identity) = Linear::for_creation(path)?;
        let current = Owner::read(&identity)?;
        self.send(&current, |team, id| match self.kind {
            Kind::Issue => client.create_issue(team, &self.issue_fields(&current), Some(id)),
            Kind::Project => client.create_project(
                self.title.trim(),
                &[team.to_owned()],
                (!self.description.is_empty()).then_some(self.description.as_str()),
                Some(id),
            ),
        })
    }

    fn send(
        &self,
        current: &Owner,
        write: impl FnOnce(&str, &str) -> io::Result<Value>,
    ) -> io::Result<Receipt> {
        let owner = self
            .owner
            .as_ref()
            .ok_or_else(|| io::Error::other("Verify a Linear account first."))?;
        owner.verify(current)?;
        let team = self
            .team
            .as_deref()
            .ok_or_else(|| io::Error::other("Choose a Linear team."))?;
        let id = self.id.to_string();
        let row = write(team, &id)?;
        if row["id"] != id {
            return Err(io::Error::other("Linear returned a different record."));
        }
        let label = match self.kind {
            Kind::Issue => text(&row["identifier"]),
            Kind::Project => text(&row["name"]),
        };
        Ok(Receipt {
            label: if label.is_empty() { id } else { label.into() },
            url: link(text(&row["url"])),
        })
    }
}

struct Receipt {
    label: String,
    url: Option<String>,
}

struct Dialog {
    draft: Draft,
    directory: Option<Directory>,
    loading: Option<Job<Directory>>,
    read_error: Option<String>,
    pending: Option<Job<Receipt>>,
    created: Option<Receipt>,
    focus: bool,
}

impl Dialog {
    fn new(draft: Draft) -> Self {
        Self {
            draft,
            directory: None,
            loading: None,
            read_error: None,
            pending: None,
            created: None,
            focus: true,
        }
    }

    fn load(&mut self, ctx: &egui::Context, path: &Path) {
        if self.loading.is_some() || self.pending.is_some() || self.created.is_some() {
            return;
        }
        let root = path.to_owned();
        let after = self.directory.as_ref().and_then(|d| d.next.clone());
        self.read_error = None;
        self.loading = Some(Job::start(ctx, move || {
            Directory::read(&root, after.as_deref())
        }));
    }

    fn accept(&mut self, mut page: Directory) -> io::Result<()> {
        if let Some(owner) = &self.draft.owner {
            owner.verify(&page.owner)?;
        }
        if let Some(previous) = &self.directory {
            previous.owner.verify(&page.owner)?;
            let mut teams = previous.teams.clone();
            for team in page.teams {
                if !teams.iter().any(|existing| existing.id == team.id) {
                    teams.push(team);
                }
            }
            page.teams = teams;
        }
        if self.draft.team.is_none() && page.next.is_none() && page.teams.len() == 1 {
            self.draft.team = Some(page.teams[0].id.clone());
        }
        self.draft.owner = Some(page.owner.clone());
        self.directory = Some(page);
        Ok(())
    }

    fn can_submit(&self) -> bool {
        self.pending.is_none()
            && self.created.is_none()
            && self.loading.is_none()
            && self.read_error.is_none()
            && !self.draft.title.trim().is_empty()
            && self.draft.problem().is_none()
            && self.directory.as_ref().is_some_and(|d| {
                self.draft.owner.as_ref() == Some(&d.owner)
                    && d.teams
                        .iter()
                        .any(|t| self.draft.team.as_ref() == Some(&t.id))
            })
    }

    /// Only the dialog's explicit Create action dispatches a write.
    fn start(&mut self, dispatch: impl FnOnce(Draft) -> Job<Receipt>) {
        if self.can_submit() {
            self.draft.error = None;
            self.pending = Some(dispatch(self.draft.clone()));
        }
    }

    fn poll(&mut self) -> bool {
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            if let Err(error) = result.and_then(|page| self.accept(page)) {
                self.read_error = Some(error.to_string());
            }
        }
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match result {
                Ok(receipt) => {
                    self.created = Some(receipt);
                    return true;
                }
                Err(error) => self.draft.error = Some(error.to_string()),
            }
        }
        false
    }
}

#[derive(Default)]
pub(super) struct Creation {
    dialog: Option<Box<Dialog>>,
    issue: Option<Draft>,
    project: Option<Draft>,
}

impl Creation {
    /// A create that has not reported stays open, so its result is still shown.
    pub(super) fn park(mut self) -> Option<Self> {
        self.close(false);
        (self.dialog.is_some() || self.issue.is_some() || self.project.is_some()).then_some(self)
    }

    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        let open = self.dialog.iter();
        let open = open
            .filter(|open| open.created.is_none())
            .map(|open| &open.draft);
        for draft in open.chain(&self.issue).chain(&self.project) {
            let texts = [&draft.title, &draft.description];
            if texts.iter().any(|text| !text.trim().is_empty()) {
                let what = format!("Linear: {}", draft.kind.heading());
                places.push(crate::unsent::titled(&what, &draft.title));
            }
        }
    }

    #[cfg(test)]
    pub(super) fn drafting(title: &str) -> Self {
        let mut draft = Draft::new(Kind::Issue, None);
        draft.title = title.into();
        Self {
            dialog: Some(Box::new(Dialog::new(draft))),
            ..Default::default()
        }
    }

    #[cfg(test)]
    pub(super) fn draft_title(&self) -> Option<&str> {
        self.issue.as_ref().map(|draft| draft.title.as_str())
    }

    fn saved(&mut self, kind: Kind) -> &mut Option<Draft> {
        match kind {
            Kind::Issue => &mut self.issue,
            Kind::Project => &mut self.project,
        }
    }

    fn open(&mut self, kind: Kind, team: Option<&str>) {
        if self.dialog.is_none() {
            let draft = self
                .saved(kind)
                .take()
                .unwrap_or_else(|| Draft::new(kind, team));
            self.dialog = Some(Box::new(Dialog::new(draft)));
        }
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui, team: Option<&str>) {
        let add = controls::small_icon_button(ui, Icon::Plus, "New Linear item");
        egui::Popup::menu(&add).show(|ui| {
            for kind in [Kind::Issue, Kind::Project] {
                if ui.button(kind.heading()).clicked() {
                    self.open(kind, team);
                    ui.close();
                }
            }
        });
    }

    fn close(&mut self, discard: bool) {
        if self.dialog.as_ref().is_some_and(|d| d.pending.is_some()) {
            return;
        }
        if let Some(dialog) = self.dialog.take()
            && !discard
            && dialog.created.is_none()
            && dialog.draft.has_input()
        {
            let kind = dialog.draft.kind;
            *self.saved(kind) = Some(dialog.draft);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
    ) -> (Option<Kind>, Option<String>) {
        self.render(ctx, path, |request| {
            let root = path.to_owned();
            Job::start(ctx, move || request.submit(&root))
        })
    }

    fn render(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        dispatch: impl FnOnce(Draft) -> Job<Receipt>,
    ) -> (Option<Kind>, Option<String>) {
        let Some(dialog) = &mut self.dialog else {
            return (None, None);
        };
        let created = dialog.poll().then_some(dialog.draft.kind);
        if dialog.directory.is_none() && dialog.loading.is_none() && dialog.read_error.is_none() {
            dialog.load(ctx, path);
        }
        let busy = dialog.pending.is_some();
        let mut open = None;
        let mut discard = false;
        let mut close = false;
        let mut create = false;
        let modal = egui::Modal::new(egui::Id::new(("linear-create", path, dialog.draft.id)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 70.0).clamp(240.0, 480.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                if let Some(receipt) = &dialog.created {
                    let what = if dialog.draft.kind == Kind::Issue {
                        "Issue created"
                    } else {
                        "Project created"
                    };
                    ui.heading(what);
                    ui.strong(&receipt.label);
                    if let Some(directory) = &dialog.directory {
                        ui.weak(&directory.label);
                        if let Some(team) = directory
                            .teams
                            .iter()
                            .find(|t| dialog.draft.team.as_ref() == Some(&t.id))
                        {
                            ui.weak(&team.name);
                        }
                    }
                    ui.horizontal(|ui| {
                        if let Some(url) = &receipt.url
                            && ui.link("Open in Linear").clicked()
                        {
                            open = Some(url.clone());
                            close = true;
                        }
                        close |= controls::primary_button(ui, true, "Done").clicked();
                    });
                    return;
                }
                ui.heading(dialog.draft.kind.heading());
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() - 182.0).max(128.0))
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!busy, |ui| dialog.fields(ui, path));
                    });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if busy {
                        crate::motion::spinner(ui);
                        ui.label("Creating in Linear…");
                        return;
                    }
                    let has_text = dialog.draft.has_input();
                    if has_text {
                        discard = controls::ghost_button(ui, true, "Discard draft").clicked();
                    }
                    close = if has_text {
                        controls::ghost_button(ui, true, "Keep draft")
                            .on_hover_text("Keep this draft until you quit Ruca.")
                            .clicked()
                    } else {
                        controls::ghost_button(ui, true, "Cancel").clicked()
                    };
                    create = controls::primary_button(
                        ui,
                        dialog.can_submit(),
                        dialog.draft.kind.action(),
                    )
                    .clicked();
                });
            });
        if create {
            dialog.start(dispatch);
        } else if !busy && (discard || close || modal.should_close()) {
            self.close(discard);
        }
        (created, open)
    }
}

impl Dialog {
    fn fields(&mut self, ui: &mut Ui, path: &Path) {
        let p = theme::palette(ui.ctx());
        let mut more = false;
        if let Some(directory) = &self.directory {
            ui.label(
                RichText::new(&directory.label)
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            let current = directory
                .teams
                .iter()
                .find(|t| Some(&t.id) == self.draft.team.as_ref())
                .map_or("Select team", |team| team.name.as_str());
            ui.horizontal_wrapped(|ui| {
                ui.label("Team");
                egui::ComboBox::from_id_salt("creation-team")
                    .width(230.0)
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for team in &directory.teams {
                            ui.selectable_value(
                                &mut self.draft.team,
                                Some(team.id.clone()),
                                &team.name,
                            );
                        }
                    })
                    .response
                    .widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::ComboBox,
                            ui.is_enabled(),
                            current,
                        )
                    });
                if directory.next.is_some() && self.loading.is_none() && self.read_error.is_none() {
                    more = ui.button("More teams").clicked();
                }
            });
            if directory.teams.is_empty() && directory.next.is_none() {
                ui.weak("This account has no accessible teams.");
                more = ui.button("Refresh teams").clicked();
            }
        }
        if self.loading.is_some() {
            ui.horizontal(|ui| {
                crate::motion::spinner(ui);
                ui.weak("Checking account and teams…");
            });
        }
        if let Some(error) = &self.read_error {
            ui.colored_label(p.destructive, error);
            more = ui.button("Check account again").clicked();
        }
        if more {
            self.load(ui.ctx(), path);
        }
        let name = ui.label(self.draft.kind.title());
        let title = ui
            .add(egui::TextEdit::singleline(&mut self.draft.title).desired_width(f32::INFINITY))
            .labelled_by(name.id);
        if std::mem::take(&mut self.focus) {
            title.request_focus();
        }
        let description = ui.label("Description");
        ui.add(
            egui::TextEdit::multiline(&mut self.draft.description)
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(description.id);
        if self.draft.kind == Kind::Issue {
            let options = [
                (None, "Team default"),
                (Some(0), "No priority"),
                (Some(1), "Urgent"),
                (Some(2), "High"),
                (Some(3), "Medium"),
                (Some(4), "Low"),
            ];
            ui.horizontal_wrapped(|ui| {
                ui.label("Priority");
                let selected = options
                    .iter()
                    .find(|(value, _)| *value == self.draft.priority)
                    .unwrap()
                    .1;
                egui::ComboBox::from_id_salt("creation-priority")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (priority, label) in options {
                            ui.selectable_value(&mut self.draft.priority, priority, label);
                        }
                    })
                    .response
                    .widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::ComboBox,
                            ui.is_enabled(),
                            format!("Priority: {selected}"),
                        )
                    });
                ui.checkbox(&mut self.draft.assign_me, "Assign to me");
            });
            ui.horizontal(|ui| {
                let label = ui.label("Due date");
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.due)
                        .hint_text("YYYY-MM-DD")
                        .desired_width(128.0),
                )
                .labelled_by(label.id);
            });
        }
        if let Some(reason) = self.draft.problem() {
            ui.colored_label(p.destructive, reason);
        }
        if let Some(error) = &self.draft.error {
            ui.colored_label(p.destructive, error);
            ui.weak("Check Linear before resubmitting. This draft will reuse its request ID.");
            ui.monospace(self.draft.id.to_string());
        }
    }
}
