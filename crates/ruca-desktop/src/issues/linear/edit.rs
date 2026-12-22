//! Edits of the Linear issue open in Tasks. Drafts and the change being sent live in the
//! window's memory by issue, so a refresh or navigation neither loses text nor sends a change
//! again, and a late answer cannot reach another issue.
use super::{create::Owner, cursor, nodes, text};
use crate::{
    controls,
    icons::Icon,
    issues::{board::field, details},
    job::Job,
    theme, toast,
};
use eframe::egui::{self, Ui};
use egui_commonmark::CommonMarkCache;
use ruca_sessions::Uuid;
use ruca_workspace::linear::{IssueFields, Linear, TeamView};
use serde_json::Value;
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
};

#[cfg(test)]
mod tests;

const PRIORITIES: [&str; 5] = ["No priority", "Urgent", "High", "Medium", "Low"];

/// The issue as it was read, and the account that read it. Every write is checked against it.
#[derive(Clone)]
pub(crate) struct Shown {
    owner: Owner,
    viewer: String,
    id: String,
    key: String,
    issue: Value,
}

impl Shown {
    pub fn new(identity: &Value, issue: &Value) -> io::Result<Self> {
        let owner = Owner::read(identity)?;
        let viewer = match text(&identity["displayName"]) {
            "" => field(&identity["id"])?,
            name => name.to_owned(),
        };
        Ok(Self {
            owner,
            viewer,
            id: field(&issue["id"])?,
            key: field(&issue["identifier"])?,
            issue: issue.clone(),
        })
    }

    fn client(&self, path: &Path) -> io::Result<Linear> {
        let (client, identity) = Linear::for_creation(path)?;
        self.owner.verify(&Owner::read(&identity)?)?;
        Ok(client)
    }

    fn text(&self, field: &str) -> &str {
        self.issue[field].as_str().unwrap_or_default()
    }

    fn estimate(&self) -> Option<String> {
        self.issue["estimate"].as_f64().map(|n| n.to_string())
    }

    fn has_label(&self, id: &str) -> bool {
        self.issue["labelIds"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|label| label == id))
    }

    /// Keep the destination beside each write action.
    fn destination(&self, ui: &mut Ui) {
        ui.weak(format!("Linear · {} · {}", self.key, self.viewer));
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Change {
    Title(String),
    Description(String),
    Priority(u8),
    Estimate(Option<i32>),
    Due(Option<String>),
    Assignee(Option<String>),
    Project(Option<String>),
    Label { id: String, add: bool },
    Comment { id: Uuid, body: String },
}

impl Change {
    fn name(&self) -> &'static str {
        match self {
            Self::Title(_) => "Title",
            Self::Description(_) => "Description",
            Self::Priority(_) => "Priority",
            Self::Estimate(_) => "Estimate",
            Self::Due(_) => "Due date",
            Self::Assignee(_) => "Assignee",
            Self::Project(_) => "Project",
            Self::Label { .. } => "Labels",
            Self::Comment { .. } => "Comment",
        }
    }

    fn fields(&self) -> IssueFields {
        let mut fields = IssueFields::default();
        match self.clone() {
            Self::Title(title) => fields.title = Some(title),
            Self::Description(body) => fields.description = Some(body),
            Self::Priority(priority) => fields.priority = Some(priority),
            Self::Estimate(estimate) => fields.estimate = Some(estimate),
            Self::Due(date) => fields.due_date = Some(date),
            Self::Assignee(id) => fields.assignee = Some(id),
            Self::Project(id) => fields.project = Some(id),
            Self::Label { id, add: true } => fields.added_labels.push(id),
            Self::Label { id, add: false } => fields.removed_labels.push(id),
            Self::Comment { .. } => {}
        }
        fields
    }

    /// Only the field being written has to be as shown: the others are not touched. Labels are
    /// added and removed one by one, so they need no check.
    fn check(&self, shown: &Value, now: &Value) -> io::Result<()> {
        let part = match self {
            Self::Title(_) => Some("/title"),
            Self::Description(_) => Some("/description"),
            Self::Priority(_) => Some("/priority"),
            Self::Estimate(_) => Some("/estimate"),
            Self::Due(_) => Some("/dueDate"),
            Self::Assignee(_) => Some("/assignee/id"),
            Self::Project(_) => Some("/project/id"),
            Self::Label { .. } | Self::Comment { .. } => None,
        };
        let same = |pointer: &str| shown.pointer(pointer) == now.pointer(pointer);
        if ["/id", "/team/id"].into_iter().chain(part).all(same) {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "{} was not saved: the issue changed in Linear after this page was read. Check what it has now, then save again.",
            self.name()
        )))
    }

    fn apply(&self, path: &Path, shown: &Shown) -> io::Result<()> {
        let client = shown.client(path)?;
        if let Self::Comment { id, body } = self {
            client
                .add_comment(&shown.id, body, None, Some(&id.to_string()))
                .map_err(|e| {
                    io::Error::other(format!("{e} · Check the comments before posting again."))
                })?;
        } else {
            client.update_checked_issue(&shown.id, &self.fields(), |now| {
                self.check(&shown.issue, now)
            })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Priority,
    Assignee,
    Estimate,
    Due,
    Project,
    Labels,
}

#[derive(Default)]
struct Choices {
    /// ID and name.
    items: Vec<(String, String)>,
    cut: bool,
}

impl Choices {
    fn read(path: &Path, shown: &Shown, menu: Menu) -> io::Result<Self> {
        let client = shown.client(path)?;
        let team = field(&shown.issue["team"]["id"])?;
        let mut choices = Self::default();
        let mut after: Option<String> = None;
        // shortcut: lists the first 1,000 names, search in Linear itself once a team has more
        for _ in 0..10 {
            let page = match menu {
                Menu::Project => client.projects(None, Some(&team), 100, after.as_deref()),
                Menu::Labels => client.team_view(&team, TeamView::Labels, 100, after.as_deref()),
                _ => client.team_view(&team, TeamView::Members, 100, after.as_deref()),
            }?;
            choices.add(&page)?;
            let next = cursor(&page)?;
            if next.is_none() {
                return Ok(choices);
            }
            if next == after {
                return Err(io::Error::other("Linear repeated a page of names."));
            }
            after = next;
        }
        choices.cut = true;
        Ok(choices)
    }

    fn add(&mut self, page: &Value) -> io::Result<()> {
        for item in nodes(page)? {
            // A label group only holds labels. Linear does not put it on an issue.
            if item["isGroup"] != true {
                self.items
                    .push((field(&item["id"])?, field(&item["name"])?));
            }
        }
        Ok(())
    }
}

struct Draft {
    original: String,
    editor: details::Editor,
}

impl Draft {
    fn new(original: &str) -> Self {
        let mut editor = details::Editor::default();
        editor.text = original.to_owned();
        Self {
            original: original.to_owned(),
            editor,
        }
    }

    /// Returns whether to save and whether to cancel.
    fn actions(
        &self,
        ui: &mut Ui,
        shown: &Shown,
        name: &str,
        latest: &str,
        ready: bool,
    ) -> (bool, bool) {
        let differs = self.editor.text.trim_end() != latest.trim_end();
        let moved = differs && self.original != latest;
        if moved {
            ui.colored_label(
                theme::palette(ui.ctx()).status_warning,
                format!("Linear has a different {name} than when you began. Your text is kept."),
            );
            ui.collapsing(format!("Latest {name}"), |ui| ui.label(latest));
        }
        let label = if moved {
            format!("Replace the latest {name}")
        } else {
            format!("Save {name}")
        };
        ui.horizontal_wrapped(|ui| {
            let save = controls::primary_button(ui, ready && differs, &label).clicked();
            let cancel = controls::ghost_button(ui, true, "Cancel edit").clicked();
            shown.destination(ui);
            (save, cancel)
        })
        .inner
    }
}

#[cfg(test)]
type Fake = Arc<dyn Fn(&Change) -> io::Result<()> + Send + Sync>;

#[derive(Default)]
pub(crate) struct Editor {
    title: Option<Draft>,
    description: Option<Draft>,
    comment: details::Editor,
    /// The last comment sent and its ID. Sending the same text again cannot post it twice.
    posted: Option<(String, Uuid)>,
    /// The menu on screen, with its text field and names.
    open: Option<Menu>,
    query: String,
    loading: Option<Job<Choices>>,
    choices: Option<io::Result<Choices>>,
    sending: Option<(Change, Job<()>)>,
    problem: Option<(Change, String)>,
    #[cfg(test)]
    fake: Option<Fake>,
}

pub(crate) type Shared = Arc<Mutex<Editor>>;

pub(crate) fn shared(ctx: &egui::Context, path: &Path, issue: &str) -> Shared {
    let id = egui::Id::new(("linear-edit", path, issue));
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Shared>(id).clone())
}

impl Editor {
    pub fn sending(&self) -> bool {
        self.sending.is_some()
    }

    /// Takes a finished answer. True when the issue has to be read again.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let Some(result) = self.sending.as_ref().and_then(|(_, job)| job.poll()) else {
            return false;
        };
        let Some((change, _)) = self.sending.take() else {
            return false;
        };
        ctx.request_repaint();
        match result {
            Ok(()) => {
                match change {
                    Change::Title(_) => self.title = None,
                    Change::Description(_) => self.description = None,
                    Change::Comment { .. } => {
                        self.comment = Default::default();
                        self.posted = None;
                    }
                    _ => {}
                }
                true
            }
            Err(error) => {
                // Another account must not take over this page by itself.
                let read = error.kind() != io::ErrorKind::PermissionDenied;
                self.problem = Some((change, error.to_string()));
                read
            }
        }
    }

    fn send(&mut self, ctx: &egui::Context, path: &Path, shown: &Shown, change: Change) {
        if self.sending() {
            return;
        }
        self.problem = None;
        let (path, shown, sent, worker) =
            (path.to_owned(), shown.clone(), change.clone(), ctx.clone());
        #[cfg(test)]
        let fake = self.fake.clone();
        let job = Job::start(ctx, move || {
            #[cfg(not(test))]
            let result = sent.apply(&path, &shown);
            #[cfg(test)]
            let result = match fake {
                Some(fake) => fake(&sent),
                None => sent.apply(&path, &shown),
            };
            // Reported from here because the user may have left this page.
            let (name, key) = (sent.name(), &shown.key);
            toast::info(
                &worker,
                match &result {
                    Ok(()) => format!("{name} saved · {key}"),
                    Err(_) => format!("{name} not confirmed · {key}"),
                },
            );
            result
        });
        self.sending = Some((change, job));
    }

    fn problem(&self, ui: &mut Ui, here: impl Fn(&Change) -> bool) {
        if let Some((change, problem)) = &self.problem
            && here(change)
        {
            ui.colored_label(theme::palette(ui.ctx()).destructive, problem);
        }
    }

    pub fn title(&mut self, ui: &mut Ui, path: &Path, shown: &Shown, busy: bool) {
        let latest = shown.text("title");
        let ready = !busy && !self.sending();
        let writing = matches!(self.sending, Some((Change::Title(_), _)));
        let Some(draft) = &mut self.title else {
            ui.horizontal_wrapped(|ui| {
                ui.heading(latest);
                if controls::small_icon_button(ui, Icon::Pencil, "Edit title").clicked() {
                    self.title = Some(Draft::new(latest));
                }
            });
            return;
        };
        let input = egui::TextEdit::singleline(&mut draft.editor.text)
            .id_salt("linear-title")
            .hint_text("Issue title")
            .desired_width(f32::INFINITY);
        let input = ui.add_enabled(!writing, input);
        let title = draft.editor.text.trim().to_owned();
        let valid =
            !title.is_empty() && title.len() <= 1024 && !title.chars().any(char::is_control);
        if !valid {
            ui.colored_label(
                theme::palette(ui.ctx()).destructive,
                "Use a single-line title of 1 to 1,024 bytes.",
            );
        }
        let ready = ready && valid;
        let (save, cancel) = ui
            .add_enabled_ui(!writing, |ui| {
                draft.actions(ui, shown, "title", latest, ready)
            })
            .inner;
        let entered = input.lost_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && ready
            && draft.original == latest
            && title != latest;
        if cancel {
            self.title = None;
        } else if save || entered {
            self.send(ui.ctx(), path, shown, Change::Title(title));
        }
        self.problem(ui, |change| matches!(change, Change::Title(_)));
    }

    /// Returns whether the editor is shown in place of the description.
    pub fn description(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        shown: &Shown,
        markdown: &mut CommonMarkCache,
        busy: bool,
    ) -> bool {
        let latest = shown.text("description");
        let ready = !busy && !self.sending();
        let writing = matches!(self.sending, Some((Change::Description(_), _)));
        let Some(draft) = &mut self.description else {
            ui.horizontal(|ui| {
                ui.strong("Description");
                if controls::ghost_button(ui, true, "Edit description").clicked() {
                    self.description = Some(Draft::new(latest));
                }
            });
            return false;
        };
        ui.strong("Description");
        ui.push_id("linear-description", |ui| {
            draft
                .editor
                .show(ui, markdown, writing, "Issue description")
        });
        let ready = ready && draft.editor.valid(true);
        let (save, cancel) = ui
            .add_enabled_ui(!writing, |ui| {
                draft.actions(ui, shown, "description", latest, ready)
            })
            .inner;
        let body = draft.editor.text.trim_end().to_owned();
        if cancel {
            self.description = None;
        } else if save {
            self.send(ui.ctx(), path, shown, Change::Description(body));
        }
        self.problem(ui, |change| matches!(change, Change::Description(_)));
        true
    }

    pub fn comment(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        shown: &Shown,
        markdown: &mut CommonMarkCache,
        busy: bool,
    ) {
        let writing = matches!(self.sending, Some((Change::Comment { .. }, _)));
        ui.separator();
        ui.strong("Add a comment");
        ui.push_id("linear-comment", |ui| {
            self.comment
                .show(ui, markdown, writing, "Leave a comment...")
        });
        let ready = !busy && !self.sending() && self.comment.valid(false);
        let post = ui
            .horizontal_wrapped(|ui| {
                let post = controls::primary_button(ui, ready, "Post comment").clicked();
                if writing {
                    ui.spinner();
                }
                shown.destination(ui);
                post
            })
            .inner;
        if post {
            let body = self.comment.text.clone();
            let id = match &self.posted {
                Some((sent, id)) if *sent == body => *id,
                _ => Uuid::new_v4(),
            };
            self.posted = Some((body.clone(), id));
            self.send(ui.ctx(), path, shown, Change::Comment { id, body });
        }
        self.problem(ui, |change| matches!(change, Change::Comment { .. }));
    }

    pub fn properties(&mut self, ui: &mut Ui, path: &Path, shown: &Shown, busy: bool) {
        let or = |name: &str, none: &str| {
            let name = name.trim();
            if name.is_empty() { none } else { name }.to_owned()
        };
        let issue = &shown.issue;
        let priority = issue["priority"].as_f64().unwrap_or_default() as usize;
        let labels = nodes(&issue["labels"])
            .unwrap_or_default()
            .iter()
            .map(|label| text(&label["name"]))
            .collect::<Vec<_>>()
            .join(", ");
        let ready = !busy && !self.sending();
        let mut change = None;
        ui.horizontal_wrapped(|ui| {
            for (menu, name, value) in [
                (
                    Menu::Priority,
                    "Priority",
                    PRIORITIES.get(priority).unwrap_or(&"Unknown").to_string(),
                ),
                (
                    Menu::Assignee,
                    "Assignee",
                    or(text(&issue["assignee"]["name"]), "Unassigned"),
                ),
                (
                    Menu::Estimate,
                    "Estimate",
                    or(&shown.estimate().unwrap_or_default(), "None"),
                ),
                (Menu::Due, "Due date", or(shown.text("dueDate"), "None")),
                (
                    Menu::Project,
                    "Project",
                    or(text(&issue["project"]["name"]), "None"),
                ),
                (Menu::Labels, "Labels", or(&labels, "None")),
            ] {
                let button = ui.button(format!("{name}: {value}"));
                let popup = egui::Popup::menu(&button)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_width(240.0);
                        let opened = self.open != Some(menu);
                        if opened {
                            self.start(ui.ctx(), path, shown, menu);
                        }
                        if let Some(chosen) = self.menu(ui, path, shown, menu, opened, ready) {
                            change = Some(chosen);
                        }
                    });
                if popup.is_none() && self.open == Some(menu) {
                    self.open = None;
                    self.loading = None;
                    self.choices = None;
                }
            }
            let text = matches!(
                self.sending,
                None | Some((
                    Change::Title(_) | Change::Description(_) | Change::Comment { .. },
                    _
                ))
            );
            if !text {
                ui.spinner();
            }
        });
        if let Some(change) = change {
            self.send(ui.ctx(), path, shown, change);
        }
        self.problem(ui, |change| {
            !matches!(
                change,
                Change::Title(_) | Change::Description(_) | Change::Comment { .. }
            )
        });
    }

    fn start(&mut self, ctx: &egui::Context, path: &Path, shown: &Shown, menu: Menu) {
        self.open = Some(menu);
        self.choices = None;
        self.loading = None;
        self.query = match menu {
            Menu::Estimate => shown.estimate().unwrap_or_default(),
            Menu::Due => shown.text("dueDate").to_owned(),
            _ => String::new(),
        };
        if matches!(menu, Menu::Assignee | Menu::Project | Menu::Labels) {
            self.load(ctx, path, shown, menu);
        }
    }

    fn load(&mut self, ctx: &egui::Context, path: &Path, shown: &Shown, menu: Menu) {
        #[cfg(test)]
        if self.fake.is_some() {
            return;
        }
        let (path, shown) = (path.to_owned(), shown.clone());
        self.loading = Some(Job::start(ctx, move || Choices::read(&path, &shown, menu)));
    }

    /// The change chosen in the open menu.
    fn menu(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        shown: &Shown,
        menu: Menu,
        opened: bool,
        ready: bool,
    ) -> Option<Change> {
        match menu {
            Menu::Priority => {
                let now = shown.issue["priority"].as_f64();
                for (value, name) in (0u8..).zip(PRIORITIES) {
                    let current = now == Some(f64::from(value));
                    let row = egui::Button::selectable(current, name);
                    if ui.add_enabled(ready, row).clicked() {
                        ui.close();
                        return (!current).then_some(Change::Priority(value));
                    }
                }
                None
            }
            Menu::Estimate => self.estimate(ui, shown, opened, ready),
            Menu::Due => self.due(ui, shown, opened, ready),
            Menu::Assignee | Menu::Project | Menu::Labels => {
                self.names(ui, path, shown, menu, opened, ready)
            }
        }
    }

    /// The text field of a menu with its Save and Clear. Returns whether to save, or to clear.
    fn value(
        &mut self,
        ui: &mut Ui,
        hint: &str,
        opened: bool,
        ready: bool,
        problem: Option<&str>,
    ) -> (bool, bool) {
        let input = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        );
        if opened {
            input.request_focus();
        }
        if let Some(problem) = problem {
            ui.colored_label(theme::palette(ui.ctx()).destructive, problem);
        }
        let ready = ready && problem.is_none();
        let entered = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            let clear = controls::ghost_button(ui, ready, "Clear").clicked();
            let save = controls::primary_button(ui, ready, "Save").clicked();
            (save || entered && ready, clear)
        })
        .inner
    }

    fn estimate(
        &mut self,
        ui: &mut Ui,
        shown: &Shown,
        opened: bool,
        ready: bool,
    ) -> Option<Change> {
        let now = shown.estimate();
        let mut chosen = None;
        ui.horizontal(|ui| {
            for value in [1, 2, 3, 5, 8] {
                let current = now == Some(value.to_string());
                let button = egui::Button::selectable(current, value.to_string());
                if ui.add_enabled(ready, button).clicked() {
                    chosen = Some(Some(value));
                }
            }
        });
        let typed = self.query.trim().to_owned();
        let value = typed.parse::<i32>().ok().filter(|n| *n >= 0);
        let problem = (!typed.is_empty() && value.is_none())
            .then_some("Estimate must be a non-negative integer.");
        let (save, clear) = self.value(ui, "Custom estimate", opened, ready, problem);
        if clear {
            chosen = Some(None);
        } else if save {
            chosen = Some(value);
        }
        let chosen = chosen?;
        ui.close();
        (chosen.map(|n| n.to_string()) != now).then_some(Change::Estimate(chosen))
    }

    fn due(&mut self, ui: &mut Ui, shown: &Shown, opened: bool, ready: bool) -> Option<Change> {
        let typed = self.query.trim().to_owned();
        let valid = typed
            .parse::<jiff::civil::Date>()
            .is_ok_and(|date| date.to_string() == typed);
        let problem =
            (!typed.is_empty() && !valid).then_some("Use a valid due date in YYYY-MM-DD format.");
        let (save, clear) = self.value(ui, "YYYY-MM-DD", opened, ready, problem);
        if !save && !clear {
            return None;
        }
        ui.close();
        let chosen = if clear { String::new() } else { typed };
        (chosen != shown.text("dueDate"))
            .then(|| Change::Due((!chosen.is_empty()).then_some(chosen)))
    }

    fn names(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        shown: &Shown,
        menu: Menu,
        opened: bool,
        ready: bool,
    ) -> Option<Change> {
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            self.choices = Some(result);
        }
        let (hint, none, current) = match menu {
            Menu::Labels => ("Find labels", None, ""),
            Menu::Project => (
                "Search projects",
                Some("No project"),
                text(&shown.issue["project"]["id"]),
            ),
            _ => (
                "Find members",
                Some("Unassigned"),
                text(&shown.issue["assignee"]["id"]),
            ),
        };
        let input = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        );
        if opened {
            input.request_focus();
        }
        let choices = match &self.choices {
            None => {
                ui.weak("Loading...");
                return None;
            }
            Some(Err(error)) => {
                ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string());
                if controls::ghost_button(ui, true, "Retry").clicked() {
                    self.choices = None;
                    self.load(ui.ctx(), path, shown, menu);
                }
                return None;
            }
            Some(Ok(choices)) => choices,
        };
        let wanted = self.query.trim().to_lowercase();
        // A label the issue already has can be missing from the team's list.
        let kept = nodes(&shown.issue["labels"])
            .unwrap_or_default()
            .iter()
            .map(|label| (text(&label["id"]), text(&label["name"])))
            .filter(|(id, _)| {
                menu == Menu::Labels && !choices.items.iter().any(|(listed, _)| listed == id)
            });
        let rows = none
            .map(|name| ("", name))
            .into_iter()
            .chain(kept)
            .chain(choices.items.iter().map(|(id, name)| (&**id, &**name)))
            .filter(|(_, name)| name.to_lowercase().contains(&wanted))
            .collect::<Vec<_>>();
        if rows.is_empty() {
            ui.weak("No matches.");
        }
        let mut change = None;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .min_scrolled_height(240.0)
            .show_rows(ui, height, rows.len(), |ui, range| {
                ui.set_min_width(ui.available_width());
                for (id, name) in &rows[range] {
                    if menu == Menu::Labels {
                        let mut on = shown.has_label(id);
                        if ui
                            .add_enabled(ready, egui::Checkbox::new(&mut on, *name))
                            .changed()
                        {
                            change = Some(Change::Label {
                                id: id.to_string(),
                                add: on,
                            });
                        }
                        continue;
                    }
                    let row = egui::Button::selectable(*id == current, *name);
                    if ui.add_enabled(ready, row).clicked() {
                        ui.close();
                        let id = (!id.is_empty()).then(|| id.to_string());
                        if id.as_deref().unwrap_or_default() != current {
                            change = Some(if menu == Menu::Project {
                                Change::Project(id)
                            } else {
                                Change::Assignee(id)
                            });
                        }
                    }
                }
            });
        if choices.cut {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.weak("Only the first 1,000 names are listed. Choose the others in Linear.");
        }
        change
    }
}
