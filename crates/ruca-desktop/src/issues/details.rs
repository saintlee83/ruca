//! GitHub issue conversation, which an item of a GitHub project that is a pull request has too.
//! Only the submit buttons can queue a write.
//! Reading another page or refreshing an issue leaves unsent text alone.

use super::{
    Issue, Job, Start,
    comments::{self, Edits, Notes},
    controls,
    images::Images,
    people, start, theme,
    timeline::Between,
};
use crate::{icons::Icon, pulls::edit, toast};
use eframe::egui::{self, RichText, Ui};
use egui_commonmark::CommonMarkCache;
use ruca_workspace::{
    accounts::Access,
    github::{
        MAX_REVIEW_BODY,
        issues::{COMMENTS_PER_PAGE, Operation, Remote, Target},
        people::{Change, Kind},
        pull_details::Collection,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::Path,
};

#[derive(Default)]
pub(super) struct Outcome {
    pub back: bool,
    pub start: Option<Start>,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Read(u32),
    Save,
    Post,
}

/// What GitHub said, and to which account.
type Reply = (Value, Access);

#[derive(Default)]
pub(crate) struct Editor {
    pub text: String,
    preview: bool,
    id: Option<ruca_sessions::Uuid>,
    pub images: Images,
}

/// A text that replaces the one GitHub or Linear has.
pub(crate) struct Draft {
    /// What it replaces, as it was when the user began.
    pub original: String,
    pub editor: Editor,
}

impl Draft {
    pub fn new(original: &str) -> Self {
        Self {
            original: original.to_owned(),
            editor: Editor {
                text: original.to_owned(),
                ..Default::default()
            },
        }
    }

    pub fn changed(&self) -> bool {
        self.editor.text != self.original || self.editor.images.sending()
    }

    /// Returns whether to save and whether to cancel. `service` has the `latest` text, and
    /// `more` is shown after the buttons.
    pub fn actions(
        &mut self,
        ui: &mut Ui,
        (service, name): (&str, &str),
        latest: &str,
        ready: bool,
        more: impl FnOnce(&mut Ui, &mut Editor),
    ) -> (bool, bool) {
        let differs = self.editor.text.trim_end() != latest.trim_end();
        let moved = differs && self.original != latest;
        if moved {
            ui.colored_label(
                theme::palette(ui.ctx()).status_warning,
                format!("{service} has a different {name} than when you began. Your text is kept."),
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
            more(ui, &mut self.editor);
            (save, cancel)
        })
        .inner
    }
}

struct Edit {
    original: String,
    editor: Editor,
}

pub(super) struct Details {
    pub at: usize,
    remote: Remote,
    /// The name and value of what the item has besides, as a GitHub project does.
    pub fields: Vec<(String, String)>,
    page: u32,
    next: Option<u32>,
    comments: Vec<Value>,
    /// When the last comment of each page read so far was written.
    ends: BTreeMap<u32, String>,
    /// A new comment can land after several unread pages. Show the confirmed response
    /// immediately and remove its copy once that page is read.
    posted: Vec<Value>,
    edit: Option<Edit>,
    comment: Editor,
    /// Those of your own comments.
    edits: Edits,
    notes: Notes,
    /// The comments hidden on GitHub whose text is shown.
    opened: HashSet<String>,
    leaving: bool,
    refresh_on_resume: bool,
    pending: Option<(Action, Job<Reply>)>,
    error: Option<(Action, io::Error)>,
}

impl Details {
    pub fn open(
        at: usize,
        issue: &Issue,
        path: &Path,
        ctx: &egui::Context,
        remote: Remote,
    ) -> Self {
        let mut detail = Self {
            remote,
            ..Self::new(at)
        };
        detail.refresh(issue, path, ctx);
        detail
    }

    pub(super) fn new(at: usize) -> Self {
        Self {
            at,
            remote: Remote::Origin,
            fields: vec![],
            page: 1,
            next: None,
            comments: vec![],
            posted: vec![],
            edit: None,
            comment: Editor::default(),
            edits: Edits::default(),
            notes: Notes::default(),
            ends: BTreeMap::new(),
            opened: HashSet::new(),
            leaving: false,
            refresh_on_resume: false,
            pending: None,
            error: None,
        }
    }

    fn submitting(&self) -> bool {
        matches!(self.pending, Some((Action::Save | Action::Post, _)))
    }

    pub(super) fn writing(&self) -> bool {
        self.submitting() || self.edits.sending()
    }

    /// Retain edits and the acknowledgement of any explicit submission.
    /// The list and conversation can always be read again when opened.
    pub(super) fn park(mut self) -> Option<Self> {
        if !self.dirty() && !self.writing() {
            return None;
        }
        if !self.submitting() {
            self.pending = None;
        }
        if matches!(self.error, Some((Action::Read(_), _))) {
            self.error = None;
        }
        self.comments = Vec::new();
        self.posted = Vec::new();
        self.next = None;
        self.at = 0;
        self.leaving = false;
        self.refresh_on_resume = true;
        Some(self)
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn can_refresh_automatically(&self) -> bool {
        !self.busy()
            && self.edit.is_none()
            && !self.dirty()
            && !self.leaving
            && self.error.is_none()
    }

    pub fn refresh(&mut self, issue: &Issue, path: &Path, ctx: &egui::Context) {
        self.submit(Action::Read(self.page), issue, path, ctx);
    }

    fn submit(&mut self, action: Action, issue: &Issue, path: &Path, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let Some(target) = issue.target.clone() else {
            return;
        };
        let path = path.to_owned();
        let remote = self.remote;
        let access = issue.access.clone();
        let run = move |operation: Operation<'_>| {
            target.run_from(&path, remote, access.as_deref(), operation)
        };
        let job = match action {
            Action::Read(page) => Job::start(ctx, move || run(Operation::Conversation(page))),
            Action::Save => {
                let Some(edit) = &self.edit else { return };
                if !edit.can_save(issue) {
                    return;
                }
                let before = edit.original.clone();
                let body = edit.editor.text.clone();
                Job::start(ctx, move || {
                    run(Operation::EditDescription {
                        before: &before,
                        body: &body,
                    })
                })
            }
            Action::Post => {
                if !self.comment.valid(false) {
                    return;
                }
                let body = self.comment.text.clone();
                Job::start(ctx, move || run(Operation::Comment(&body)))
            }
        };
        self.error = None;
        self.pending = Some((action, job));
    }

    fn accept(&mut self, action: Action, mut value: Value, issue: &mut Issue) -> io::Result<()> {
        match action {
            Action::Read(page) => {
                let refreshed = answered(&value["issue"])?;
                let items = value["items"]
                    .as_array_mut()
                    .ok_or_else(|| io::Error::other("Missing issue comments."))?;
                self.comments = std::mem::take(items);
                self.posted
                    .retain(|new| !self.comments.iter().any(|c| c["id"] == new["id"]));
                self.page = page;
                if let Some(last) = self.comments.last() {
                    let at = comments::written(last).to_owned();
                    self.ends.insert(page, at);
                }
                self.next = value["nextPage"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok());
                self.notes.again();
                *issue = refreshed;
            }
            Action::Save => {
                *issue = answered(&value)?;
                self.edit = None;
            }
            Action::Post => {
                if self.next.is_none() && self.comments.len() < usize::from(COMMENTS_PER_PAGE) {
                    self.comments.push(value);
                } else {
                    self.next = self.page.checked_add(1);
                    self.posted.push(value);
                }
                issue.comments = issue.comments.saturating_add(1);
                self.comment = Editor::default();
            }
        }
        Ok(())
    }

    /// What a read would bring.
    #[cfg(test)]
    pub(super) fn answer(&mut self, issue: &mut Issue, item: Value, comments: Value) {
        (self.pending, self.error) = (None, None);
        let page = json!({"issue":item,"items":comments,"nextPage":null});
        self.accept(Action::Read(1), page, issue).unwrap();
    }

    #[cfg(test)]
    pub(super) fn write_comment(&mut self, text: &str) {
        self.comment.text = text.into();
    }

    fn poll(&mut self, issue: &mut Issue, ctx: &egui::Context) {
        let Some((action, job)) = &self.pending else {
            return;
        };
        let Some(result) = job.poll() else { return };
        let action = *action;
        self.pending = None;
        let accepted = result.and_then(|(value, access)| {
            self.accept(action, value, issue)?;
            issue.access = Some(Box::new(access));
            Ok(())
        });
        match accepted {
            Ok(()) => match action {
                Action::Save => toast::info(ctx, "Description saved"),
                Action::Post => toast::info(ctx, "Comment posted"),
                Action::Read(_) => {}
            },
            Err(error) => self.error = Some((action, error)),
        }
        ctx.request_repaint();
    }

    /// Adds the page of `issue` if it holds text that was not sent.
    pub(super) fn unsent(&self, issue: &Issue, places: &mut Vec<String>) {
        if self.dirty() {
            let item = issue.item(self.remote);
            places.push(item.map_or_else(|| format!("Issue #{}", issue.number), |item| item.url()));
        }
    }

    fn dirty(&self) -> bool {
        !self.comment.text.is_empty()
            || self.comment.images.sending()
            || self.edit.as_ref().is_some_and(|edit| {
                edit.original != edit.editor.text || edit.editor.images.sending()
            })
            || self.edits.unsent().next().is_some()
    }

    /// A removed repository is no longer a valid destination. Allow the
    /// user to recover their text without performing another request.
    pub(super) fn detached(&mut self, ui: &mut Ui, issue: &mut Issue) -> bool {
        self.edits.poll(ui.ctx());
        if self.writing() {
            self.poll(issue, ui.ctx());
        } else {
            self.pending = None;
        }
        if !self.dirty() && !self.writing() {
            return true;
        }
        let mut discard = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Project removed");
            destination(ui, issue);
            if self.writing() {
                crate::motion::spinner(ui);
                ui.label("Waiting for GitHub to confirm the submitted change…");
                return;
            }
            ui.label("Copy your unsent text before discarding these drafts.");
            if let Some((_, error)) = &self.error {
                ui.weak(error.to_string());
            }
            let mut show = |label: &str, text: &str| {
                ui.separator();
                if ui.button(format!("Copy {label}")).clicked() {
                    toast::copy(ui.ctx(), text, label);
                }
                ui.label(text);
            };
            if let Some(edit) = &self.edit
                && edit.original != edit.editor.text
            {
                show("description", &edit.editor.text);
            }
            if !self.comment.text.is_empty() {
                show("comment", &self.comment.text);
            }
            for text in self.edits.unsent() {
                show("edited comment", text);
            }
            ui.separator();
            discard = controls::destructive_button(ui, true, "Discard drafts").clicked();
        });
        discard
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        issue: &mut Issue,
        markdown: &mut CommonMarkCache,
        links: &mut super::workspaces::Links,
    ) -> Outcome {
        self.poll(issue, ui.ctx());
        self.edits.poll(ui.ctx());
        let updated = issue.updated.clone();
        issue.apply_people(self.remote, ui.ctx());
        if issue.updated != updated {
            // What was just changed here has happened too.
            self.notes.again();
        }
        if self.refresh_on_resume && !self.busy() {
            self.refresh_on_resume = false;
            if self.error.is_none() {
                self.refresh(issue, path, ui.ctx());
            }
        }
        let p = theme::palette(ui.ctx());
        let mut outcome = Outcome::default();
        let writing = self.writing();
        let item = issue.item(self.remote);
        let editor = item.as_ref().map(|item| people::editor(ui.ctx(), item));
        // The table behind an item of a project does not follow a change that is on its way.
        let waiting = self.remote == Remote::Project
            && (editor.as_ref()).is_some_and(|editor| editor.lock().unwrap().sending());
        let target = issue.target.as_ref();
        let (kind, number) = if target.is_some_and(Target::is_pull) {
            ("pull request", "Pull request")
        } else {
            ("issue", "Issue")
        };
        let known = target.is_none_or(Target::known);
        controls::toolbar_rows(ui, p.card, |ui| {
            if controls::ghost_button(ui, !writing && !waiting, "Back").clicked() {
                self.leaving = self.dirty();
                outcome.back = !self.leaving;
            }
            if let Some(target) = &issue.target {
                let repo = target.repository();
                let width = (ui.available_size_before_wrap().x - 340.0).clamp(60.0, 360.0);
                ui.add_sized(
                    [
                        width.min(ui.fonts(|fonts| {
                            fonts
                                .layout_no_wrap(repo.to_owned(), theme::sans(13.0), p.foreground)
                                .size()
                                .x
                        })),
                        22.0,
                    ],
                    egui::Label::new(RichText::new(repo).size(13.0)).truncate(),
                )
                .on_hover_text(repo);
            }
            let number = RichText::new(format!("{number} #{}", issue.number)).monospace();
            ui.add(egui::Label::new(number.size(12.0)).extend());
            let url = issue.target.as_ref().map(Target::url);
            links.row_for(ui, url.as_deref(), 2);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if links.button(ui, url.as_deref(), !writing && known) {
                    outcome.start = Some(start(issue));
                }
                if let Some(target) = &issue.target {
                    if controls::icon_button(ui, Icon::ExternalLink, "Open on GitHub").clicked() {
                        outcome.url = Some(target.url());
                    }
                    if controls::icon_button(ui, Icon::Copy, "Copy GitHub link").clicked() {
                        toast::copy(ui.ctx(), target.url(), "GitHub link");
                    }
                }
            });
        });
        if self.leaving {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Discard unsent changes to this {kind}?"));
                if controls::ghost_button(ui, true, "Keep editing").clicked() {
                    self.leaving = false;
                }
                outcome.back =
                    controls::destructive_button(ui, !writing, "Discard drafts").clicked();
            });
            return outcome;
        }

        let mut action = None;
        if let Some((failed, error)) = &self.error {
            if let Action::Read(_) = failed {
                if super::read_error(ui, error) {
                    action = Some(*failed);
                }
            } else {
                egui::Frame::new().inner_margin(12).show(ui, |ui| {
                    ui.colored_label(p.destructive, error.to_string());
                    ui.weak("Your draft is still here. Check GitHub before submitting again.");
                });
            }
        }
        let repo = issue.target.as_ref().map(|t| t.repository());
        ui.push_id(("github-issue", path, repo, issue.number), |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    controls::column(ui, 820.0, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.add_space(12.0);
                        if !known {
                            ui.heading(&issue.title);
                            facts(ui, &self.fields);
                            if self.busy() {
                                ui.horizontal(|ui| {
                                    crate::motion::spinner(ui);
                                    ui.weak(format!("Loading {kind}…"));
                                });
                            }
                            return;
                        }
                        match item.clone() {
                            Some(item) => {
                                let shown = json!({"title": issue.title});
                                let subject = edit::Subject {
                                    item,
                                    shown: &shown,
                                    may_edit: true,
                                };
                                edit::title(ui, path, &subject);
                            }
                            None => drop(ui.heading(&issue.title)),
                        }
                        let mut editing = item
                            .as_ref()
                            .zip(editor.as_ref().map(|editor| editor.lock().unwrap()));
                        ui.horizontal_wrapped(|ui| {
                            let color = if issue.state == "Open" {
                                p.status_success
                            } else {
                                p.muted_foreground
                            };
                            if let Some((item, editor)) =
                                editing.as_mut().filter(|_| kind == "issue")
                            {
                                editor.state(ui, path, item, issue.state, color);
                            } else {
                                ui.label(RichText::new(issue.state).color(color).size(12.0));
                            }
                            if !issue.author.is_empty() {
                                ui.label(format!("@{} opened this {kind}", issue.author));
                            }
                            if !issue.updated.is_empty() {
                                ui.weak(format!("Updated {}", timestamp(&issue.updated)));
                            }
                        });
                        if let Some((item, editor)) = &mut editing {
                            editor.field(ui, path, item, Kind::Label, &issue.labels);
                            editor.field(ui, path, item, Kind::Assignee, &issue.assignees);
                            // One about the title stands beside its text.
                            editor.problem(ui, |change| !matches!(change, Change::Edit { .. }));
                        } else {
                            for names in [&issue.labels, &issue.assignees] {
                                if !names.is_empty() {
                                    ui.label(names.join(" · "));
                                }
                            }
                        }
                        facts(ui, &self.fields);
                        ui.separator();
                        if self.description(ui, path, issue, markdown) {
                            action = Some(Action::Save);
                        }
                        if issue.target.is_some() {
                            ui.separator();
                            if let Some(choice) = self.discussion(ui, path, issue, markdown) {
                                action = Some(choice);
                            }
                        }
                        ui.add_space(12.0);
                    });
                });
        });
        if let Some(action) = action {
            self.submit(action, issue, path, ui.ctx());
        }
        outcome
    }

    fn description(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        issue: &Issue,
        markdown: &mut CommonMarkCache,
    ) -> bool {
        let busy = self.busy();
        ui.horizontal(|ui| {
            ui.strong("Description");
            if issue.target.is_some()
                && self.edit.is_none()
                && controls::ghost_button(ui, !busy, "Edit description").clicked()
            {
                self.edit = Some(Edit {
                    original: issue.body.clone(),
                    editor: Editor {
                        text: issue.body.clone(),
                        ..Default::default()
                    },
                });
            }
        });
        let Some(edit) = &mut self.edit else {
            if issue.body.trim().is_empty() {
                ui.weak("No description.");
            } else {
                render(ui, markdown, &issue.body);
            }
            return false;
        };
        if edit.original != issue.body {
            ui.colored_label(
                theme::palette(ui.ctx()).status_warning,
                "GitHub has a different description. Copy your draft before cancelling to edit the latest version.",
            );
            ui.collapsing("Latest description", |ui| render(ui, markdown, &issue.body));
        }
        let label = if issue.target.as_ref().is_some_and(Target::is_pull) {
            "Pull request description"
        } else {
            "Issue description"
        };
        let field = ui.push_id("description", |ui| {
            edit.editor.show(ui, markdown, busy, label)
        });
        let (save, cancel) = ui
            .horizontal_wrapped(|ui| {
                let save =
                    controls::primary_button(ui, !busy && edit.can_save(issue), "Save description")
                        .clicked();
                let cancel = controls::ghost_button(ui, !busy, "Cancel edit").clicked();
                if let Some(target) = &issue.target {
                    let repo = target.repository();
                    edit.editor.images.account = uploader(self.remote, issue);
                    edit.editor.attach(ui, path, repo, field.inner, !busy);
                }
                destination(ui, issue);
                (save, cancel)
            })
            .inner;
        if cancel {
            self.edit = None;
            if matches!(self.error, Some((Action::Save, _))) {
                self.error = None;
            }
        }
        save
    }

    fn discussion(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        issue: &Issue,
        markdown: &mut CommonMarkCache,
    ) -> Option<Action> {
        let mut action = None;
        let busy = self.busy();
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("Comments ({})", issue.comments));
            if self.page > 1 || self.next.is_some() {
                if controls::ghost_button(ui, !busy && self.page > 1, "Previous comments").clicked()
                {
                    action = Some(Action::Read(self.page - 1));
                }
                ui.weak(format!("Page {}", self.page));
                if controls::ghost_button(ui, !busy && self.next.is_some(), "Next comments")
                    .clicked()
                {
                    action = self.next.map(Action::Read);
                }
            }
            if let Some((intent, _)) = &self.pending {
                crate::motion::spinner(ui);
                ui.weak(match intent {
                    Action::Read(_) => "Loading conversation…",
                    Action::Save => "Saving description…",
                    Action::Post => "Posting comment…",
                });
            }
        });
        if self.comments.is_empty() && !busy && self.error.is_none() {
            ui.weak(if self.page == 1 {
                "No comments yet."
            } else {
                "No comments on this page."
            });
        }
        if let Some(item) = issue.item(self.remote) {
            for rows in [&mut self.comments, &mut self.posted] {
                self.edits.apply(Collection::Comments, rows);
                self.notes.poll(ui.ctx(), path, &item, rows);
            }
            self.notes.problem(ui);
            // What happened after the last comment of a page stands on the next one.
            let end = |page: u32| self.ends.get(&page).map(String::as_str);
            let first = self.comments.first().map(comments::written);
            let from = self.page.checked_sub(1).filter(|page| *page > 0);
            let from = from
                .and_then(|page| end(page).or(first))
                .unwrap_or_default();
            let to = self.next.and(end(self.page));
            let mut between = Between::new(&self.notes.timeline, from, to);
            for (at, comment) in self.comments.iter().chain(&self.posted).enumerate() {
                if at == self.comments.len() {
                    ui.weak("Posted on a later page");
                }
                between.until(ui, comments::written(comment), |_| true);
                let (edits, notes, opened) = (&mut self.edits, &self.notes, &mut self.opened);
                comment_card(ui, markdown, path, &item, comment, (edits, notes, opened));
            }
            between.finish(ui, |_| true);
            if !busy {
                let rows = self.comments.iter().chain(&self.posted);
                let here = |id| rows.clone().any(|row| row["id"] == id);
                (self.edits).others(ui, Collection::Comments, here);
            }
        }
        ui.separator();
        ui.strong("Add a comment");
        // A read updates only the conversation. Keep the local draft
        // editable, but gate Post until that request has settled.
        let writing = self.submitting();
        let field = ui.push_id("comment", |ui| {
            self.comment.show(ui, markdown, writing, "Comment body")
        });
        ui.horizontal_wrapped(|ui| {
            if controls::primary_button(ui, !busy && self.comment.valid(false), "Post comment")
                .clicked()
            {
                action = Some(Action::Post);
            }
            let users = std::iter::once(issue.author.as_str())
                .chain(issue.assignees.iter().map(String::as_str))
                .chain(
                    self.comments
                        .iter()
                        .filter_map(|c| c["user"]["login"].as_str()),
                );
            self.comment.mention(ui, !busy, users);
            if let Some(target) = &issue.target {
                let repo = target.repository();
                self.comment.images.account = uploader(self.remote, issue);
                self.comment.attach(ui, path, repo, field.inner, !writing);
            }
            destination(ui, issue);
        });
        action
    }
}

/// GitHub's answer about the item on the page, which can be a pull request.
fn answered(item: &Value) -> io::Result<Issue> {
    let issue = Issue::from_item(item);
    let issue = issue.ok_or_else(|| io::Error::other("Missing issue."))?;
    Ok(Issue {
        target: Target::read(item),
        ..issue
    })
}

/// An item of a project takes nothing from another account than the one that read the project.
fn uploader(remote: Remote, issue: &Issue) -> Option<Box<Access>> {
    issue.access.clone().filter(|_| remote == Remote::Project)
}

fn facts(ui: &mut Ui, fields: &[(String, String)]) {
    for (name, value) in fields {
        ui.horizontal_wrapped(|ui| {
            ui.weak(name);
            ui.label(value);
        });
    }
}

/// Keep the destination visible beside each write action, even on long threads.
fn destination(ui: &mut Ui, issue: &Issue) {
    if let Some(target) = &issue.target {
        ui.weak(format!("GitHub · {}#{}", target.repository(), issue.number));
    }
}

impl Edit {
    fn can_save(&self, issue: &Issue) -> bool {
        self.original == issue.body && self.editor.text != self.original && self.editor.valid(true)
    }
}

impl Editor {
    fn fits(&self) -> bool {
        self.text.len() <= MAX_REVIEW_BODY && !self.text.contains('\0')
    }

    /// Whether the text can be sent. A picture on its way is not in it yet.
    pub fn valid(&self, allow_empty: bool) -> bool {
        (allow_empty || !self.text.trim().is_empty()) && self.fits() && !self.images.sending()
    }

    /// Returns the text field unless the preview is showing.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        markdown: &mut CommonMarkCache,
        busy: bool,
        label: &str,
    ) -> Option<egui::Response> {
        self.id.get_or_insert_with(ruca_sessions::Uuid::new_v4);
        let mut field = None;
        if let Some(mode) =
            controls::segmented(ui, self.preview, &[(false, "Write"), (true, "Preview")])
        {
            self.preview = mode;
        }
        if self.preview {
            if self.text.trim().is_empty() {
                ui.weak("Nothing to preview.");
            } else {
                render(ui, markdown, &self.text);
            }
        } else {
            field = Some(
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::multiline(&mut self.text)
                        .id_salt((label, self.id))
                        .hint_text(label)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                ),
            );
        }
        if !self.fits() {
            ui.colored_label(
                theme::palette(ui.ctx()).destructive,
                "Use up to 64 KiB of Markdown without null characters.",
            );
        }
        self.images.problem(ui);
        field
    }

    /// Adds a picture to a text for GitHub, from a file or pasted into its `field`.
    pub fn attach(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        repo: &str,
        field: Option<egui::Response>,
        enabled: bool,
    ) {
        let ids = (egui::Id::new(self.id), field.map(|field| field.id));
        self.images
            .show(ui, &mut self.text, path, repo, ids, enabled);
    }

    pub fn mention<'a>(
        &mut self,
        ui: &mut Ui,
        enabled: bool,
        users: impl Iterator<Item = &'a str>,
    ) {
        let users = users
            .filter(|login| !login.is_empty())
            .collect::<std::collections::BTreeSet<_>>();
        if users.is_empty() {
            return;
        }
        ui.add_enabled_ui(enabled, |ui| {
            let button = ui.button("@ Mention");
            // Not the button's own ID, which changes when a refresh adds something above it.
            let menu = ui.id().with(("mention", self.id));
            egui::Popup::menu(&button).id(menu).show(|ui| {
                for login in users {
                    if ui.button(format!("@{login}")).clicked() {
                        if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
                            self.text.push(' ');
                        }
                        self.text.push_str(&format!("@{login} "));
                        self.preview = false;
                        ui.close();
                    }
                }
            });
        });
    }
}

fn timestamp(value: &str) -> String {
    value.strip_suffix('Z').map_or_else(
        || value.to_owned(),
        |s| format!("{} UTC", s.replace('T', " ")),
    )
}

fn comment_card(
    ui: &mut Ui,
    markdown: &mut CommonMarkCache,
    path: &Path,
    item: &people::Item,
    comment: &Value,
    (edits, notes, opened): (&mut Edits, &Notes, &mut HashSet<String>),
) {
    let p = theme::palette(ui.ctx());
    controls::card(p.card, p.border)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let key = (
                Collection::Comments,
                comment["id"].as_u64().unwrap_or_default(),
            );
            let node = comment["node_id"].as_str().unwrap_or_default();
            let note = notes.known.get(node);
            let own = note.is_some_and(|note| note.own);
            if comments::heading(ui, comment, "", (&item.url(), key), own) {
                edits.begin(key, comment, ui.id());
            }
            if !edits.show(ui, markdown, path, item, (key, comment))
                && comments::unfolded(ui, note, node, opened)
            {
                render(ui, markdown, comment["body"].as_str().unwrap_or_default());
            }
        });
}

fn render(ui: &mut Ui, markdown: &mut CommonMarkCache, body: &str) {
    crate::markdown::text(ui, markdown, body);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    fn item(body: &str) -> Value {
        json!({
            "id":84,"number":7,"title":"File picker","body":body,"state":"open",
            "user":{"login":"ada"},"assignees":[{"login":"lin"}],"labels":[{"name":"bug"}],
            "repository_url":"https://api.github.com/repos/owner/repo",
            "comments":1,"updated_at":"2026-01-01T08:30:00Z"
        })
    }

    fn comment(id: u64) -> Value {
        json!({"id":id,"body":"A reply","user":{"login":"bob"},"created_at":"2026-01-01T09:00:00Z"})
    }

    #[test]
    fn parking_an_edit_drops_reads_but_retains_the_original_body_and_pending_writes() {
        let ctx = egui::Context::default();
        let mut clean = Details::new(0);
        clean.comments = vec![comment(2)];
        assert!(clean.park().is_none());
        let mut draft = Details::new(2);
        draft.comments = vec![comment(4)];
        draft.posted = vec![comment(6)];
        draft.edit = Some(Edit {
            original: "Original".into(),
            editor: Editor {
                text: "My edit".into(),
                ..Default::default()
            },
        });
        draft.comment.text = "My reply".into();
        draft.pending = Some((Action::Read(1), Job::start(&ctx, || Ok(Default::default()))));
        let mut draft = draft.park().unwrap();
        assert_eq!(draft.at, 0);
        assert!(draft.comments.is_empty() && draft.posted.is_empty() && !draft.busy());
        let edit = draft.edit.as_ref().unwrap();
        assert!(edit.can_save(&Issue::from_item(&item("Original")).unwrap()));
        assert!(!edit.can_save(&Issue::from_item(&item("Updated elsewhere")).unwrap()));
        assert_eq!(draft.comment.text, "My reply");
        draft.pending = Some((
            Action::Post,
            Job::start(&ctx, || Ok((comment(8), Access::default()))),
        ));
        let mut draft = draft.park().unwrap();
        assert!(draft.writing());
        let mut issue = Issue::from_item(&item("Original")).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while draft.writing() {
            draft.poll(&mut issue, &ctx);
            assert!(std::time::Instant::now() < until);
            std::thread::yield_now();
        }
        assert!(draft.comment.text.is_empty());
        assert_eq!(draft.comments.len(), 1);
        assert_eq!(draft.edit.unwrap().editor.text, "My edit");
    }

    #[test]
    fn returning_to_an_issue_never_replaces_an_edit_or_a_pending_comment() {
        let mut detail = Details::new(0);
        assert!(detail.can_refresh_automatically());
        detail.edit = Some(Edit {
            original: String::new(),
            editor: Editor::default(),
        });
        assert!(!detail.can_refresh_automatically());
        detail.edit = None;
        detail.comment.text = "draft".into();
        assert!(!detail.can_refresh_automatically());
        detail.comment.text.clear();
        detail.error = Some((Action::Post, io::Error::other("check before posting again")));
        assert!(!detail.can_refresh_automatically());
        detail.error = None;
        detail.leaving = true;
        assert!(!detail.can_refresh_automatically());
    }

    #[test]
    fn a_picture_on_its_way_holds_the_comment_back_and_is_not_left_behind() {
        let mut ui = fixture();
        let (images, answer) = crate::issues::images::tests::uploading(&ui.ctx);
        ui.state_mut().detail.comment = Editor {
            text: "Look".into(),
            images,
            ..Default::default()
        };
        ui.run_steps(2);
        ui.get_by_label("Uploading image…");
        ui.get_by_label("Post comment").click();
        ui.run_steps(2);
        assert!(!ui.state().detail.busy());
        ui.state_mut().detail.comment.text.clear();
        assert!(ui.state().detail.dirty());
        answer.send(Ok("![a.png](x)".into())).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while ui.query_by_label("Uploading image…").is_some() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(5));
            ui.run_steps(1);
        }
        assert_eq!(ui.state().detail.comment.text, "![a.png](x)\n");
    }

    struct Fixture {
        issue: Issue,
        detail: Details,
        outcome: Outcome,
    }

    fn fixture() -> Harness<'static, Fixture> {
        let issue = Issue::from_item(&item("Original")).unwrap();
        let mut detail = Details::new(0);
        detail.comments.push(comment(1));
        let mut markdown = CommonMarkCache::default();
        Harness::builder()
            .with_size(egui::vec2(800.0, 900.0))
            .build_ui_state(
                move |ui, data: &mut Fixture| {
                    data.outcome = data.detail.show(
                        ui,
                        Path::new("missing-checkout"),
                        &mut data.issue,
                        &mut markdown,
                        &mut Default::default(),
                    );
                },
                Fixture {
                    issue,
                    detail,
                    outcome: Outcome::default(),
                },
            )
    }

    #[test]
    fn an_issue_is_only_changed_by_the_account_that_read_it() {
        let root = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/owner/repo"],
        ] {
            let mut git = std::process::Command::new("git");
            let done = git.arg("-C").arg(root.path()).args(args).status();
            assert!(done.unwrap().success());
        }
        // This page has no account, so no selection can match it.
        let mut issue = Issue::from_item(&item("Original")).unwrap();
        let ctx = egui::Context::default();
        let mut detail = Details::new(0);
        detail.comment.text = "My reply".into();
        detail.edit = Some(Edit {
            original: "Original".into(),
            editor: Editor {
                text: "My edit".into(),
                ..Default::default()
            },
        });
        let settle = |detail: &mut Details, issue: &mut Issue| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
            while detail.busy() {
                detail.poll(issue, &ctx);
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        for action in [Action::Post, Action::Save] {
            detail.submit(action, &issue, root.path(), &ctx);
            settle(&mut detail, &mut issue);
            let (failed, error) = detail.error.take().unwrap();
            assert_eq!(failed, action);
            assert!(error.to_string().contains("account changed"), "{error}");
        }
        assert_eq!(detail.comment.text, "My reply");
        assert_eq!(detail.edit.as_ref().unwrap().editor.text, "My edit");

        // What is read tells who may change it, also after a change.
        let read = |issue: &Issue| match issue.item(Remote::Origin) {
            Some(people::Item::Issue(.., access)) => access.is_some(),
            _ => false,
        };
        assert!(!read(&issue));
        let page = json!({"issue": item("Original"), "items": []});
        for (action, value) in [
            (Action::Read(1), page),
            (Action::Post, comment(3)),
            (Action::Save, item("My edit")),
        ] {
            let job = Job::start(&ctx, || Ok((value, Access::default())));
            detail.pending = Some((action, job));
            settle(&mut detail, &mut issue);
            assert!(detail.error.is_none() && read(&issue), "{action:?}");
        }
    }

    #[test]
    fn issue_header_and_preview_keep_the_comment_local_until_submission() {
        let mut ui = fixture();
        ui.get_by_label("Issue #7");
        ui.get_by_label("owner/repo");
        ui.get_by_label("@ada opened this issue");
        ui.get_by_label("@bob");
        ui.get_by_label("Comments (1)");
        ui.get_by_label("GitHub · owner/repo#7");
        ui.get_by_label("Copy GitHub link").click();
        ui.run_steps(1);
        let link = "https://github.com/owner/repo/issues/7";
        assert!(
            ui.output()
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(link.into()))
        );
        ui.get_by_label("Open on GitHub").click();
        ui.run_steps(1);
        assert_eq!(ui.state().outcome.url.as_deref(), Some(link));
        ui.get_by_label("Start workspace").click();
        ui.run_steps(1);
        assert_eq!(
            ui.state().outcome.start.as_ref().unwrap().branch,
            "issue-7-file-picker"
        );

        ui.get_by_label("@ Mention").click();
        ui.run_steps(2);
        ui.get_by_label("@lin").click();
        ui.run_steps(2);
        assert_eq!(ui.state().detail.comment.text, "@lin ");
        ui.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        ui.run_steps(2);
        ui.input_mut()
            .events
            .push(egui::Event::Text("**Hello**".to_owned()));
        ui.key_press(egui::Key::Enter);
        ui.run_steps(2);
        ui.get_by_label("Preview").click();
        ui.run_steps(2);
        assert!(ui.state().detail.comment.preview);
        assert!(ui.state().detail.comment.text.contains("**Hello**"));
        assert!(!ui.state().detail.busy());
        ui.get_by_label("Back").click();
        ui.run_steps(2);
        ui.get_by_label("Keep editing").click();
        ui.run_steps(2);
        assert!(ui.state().detail.dirty());
        assert!(!ui.state().detail.busy());
    }

    #[test]
    fn an_issue_is_closed_once_and_an_older_read_does_not_reopen_it() {
        use std::{
            sync::{Arc, Mutex, mpsc},
            time::{Duration, Instant},
        };
        let mut ui = fixture();
        let shared = {
            let data = ui.state();
            people::editor(&ui.ctx, &data.issue.item(data.detail.remote).unwrap())
        };
        let sent = Arc::new(Mutex::new(vec![]));
        let (reply, replies) = mpsc::channel();
        let (log, replies) = (sent.clone(), Mutex::new(replies));
        shared.lock().unwrap().fake = Some(Arc::new(move |change| {
            log.lock().unwrap().push(format!("{change:?}"));
            replies.lock().unwrap().recv().unwrap()
        }));
        ui.get_by_label("bug");
        ui.get_by_label("Open").click();
        ui.run_steps(2);
        ui.get_by_label("Close as completed");
        ui.get_by_label("Close as not planned").click();
        ui.run_steps(3);
        ui.get_by_label("Open").click();
        ui.run_steps(3);
        assert!(ui.query_by_label("Close as completed").is_none());
        let mut closed = item("Original");
        closed["state"] = "closed".into();
        closed["state_reason"] = "not_planned".into();
        closed["labels"] = json!([]);
        closed["updated_at"] = "2026-01-01T08:31:00Z".into();
        reply.send(Ok(closed)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while ui.state().issue.state == "Open" {
            ui.run_steps(1);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let data = ui.state_mut();
        let read = json!({"issue":item("Original"),"items":[]});
        data.detail
            .accept(Action::Read(1), read, &mut data.issue)
            .unwrap();
        assert_eq!(data.issue.state, "Open");
        ui.run_steps(2);
        ui.get_by_label("Not planned");
        ui.get_by_label("None yet");
        assert_eq!(*sent.lock().unwrap(), ["Close(NotPlanned)"]);
        // So does one of the same second that arrives later, and any newer one.
        let mut relabelled = item("Original");
        relabelled["updated_at"] = "2026-01-01T08:31:00Z".into();
        let data = ui.state_mut();
        let read = json!({"issue":relabelled,"items":[]});
        data.detail
            .accept(Action::Read(1), read, &mut data.issue)
            .unwrap();
        ui.run_steps(2);
        ui.get_by_label("bug");
        let mut reopened = item("Original");
        reopened["updated_at"] = "2026-01-01T08:32:00Z".into();
        let data = ui.state_mut();
        let read = json!({"issue":reopened,"items":[]});
        data.detail
            .accept(Action::Read(1), read, &mut data.issue)
            .unwrap();
        ui.run_steps(2);
        ui.get_by_label("Open");
    }

    #[test]
    fn your_own_comment_is_edited_in_its_place_and_survives_leaving_the_page() {
        use ruca_workspace::github::pull_details::marks::Note;
        use std::{
            sync::{Arc, Mutex, mpsc},
            time::{Duration, Instant},
        };
        let mut ui = fixture();
        let (reply, replies) = mpsc::channel();
        let replies = Mutex::new(replies);
        let sent = Arc::new(Mutex::new(vec![]));
        let log = sent.clone();
        let detail = &mut ui.state_mut().detail;
        detail.comments[0]["node_id"] = "N1".into();
        detail.edits.fake = Some(Arc::new(move |shown, after| {
            let text = shown.text.clone();
            log.lock().unwrap().push((shown.id, text, after.to_owned()));
            replies.lock().unwrap().recv().unwrap()
        }));
        let wait = |ui: &mut Harness<Fixture>, done: &dyn Fn(&Harness<Fixture>) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(ui) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
                ui.run_steps(1);
            }
            ui.run_steps(2);
        };
        // The checkout does not exist, so GitHub is not asked. The note about that moves what
        // is below it, which must not happen during a click.
        let noted = |ui: &Harness<Fixture>| ui.query_by_label("Read them again").is_some();
        ui.run_steps(2);
        wait(&mut ui, &noted);
        let menu = "Actions for the comment by @bob";
        ui.get_by_label(menu).click();
        ui.run_steps(3);
        assert!(ui.query_by_label("Edit comment").is_none());
        let note = |own, hidden: Option<&str>| Note {
            own,
            hidden: hidden.map(str::to_owned),
        };
        let hide = note(false, Some("off-topic"));
        let detail = &mut ui.state_mut().detail;
        detail.notes.known.insert("N1".into(), hide);
        ui.run_steps(3);
        ui.get_by_label("Hidden on GitHub as off-topic.");
        assert!(ui.query_by_label("A reply").is_none());
        let detail = &mut ui.state_mut().detail;
        detail.notes.known.insert("N1".into(), note(true, None));
        ui.run_steps(3);
        ui.get_by_label("Edit comment").click();
        ui.run_steps(3);
        assert!(!ui.state().detail.dirty());
        let typed = egui::Event::Text(" of mine".into());
        ui.input_mut().events.push(typed);
        ui.run_steps(3);
        assert!(ui.state().detail.dirty());
        ui.get_by_label("Back").click();
        ui.run_steps(2);
        ui.get_by_label("Discard unsent changes to this issue?");
        ui.get_by_label("Keep editing").click();
        ui.run_steps(2);

        // It stays when the page is left, and while its comment is not there.
        let detail = std::mem::replace(&mut ui.state_mut().detail, Details::new(0));
        let mut detail = detail.park().unwrap();
        detail.refresh_on_resume = false;
        ui.state_mut().detail = detail;
        ui.run_steps(3);
        ui.get_by_label("Unsent edit of comment #1");
        ui.get_by_label("A reply of mine");
        let mut read = comment(1);
        read["node_id"] = "N1".into();
        let data = ui.state_mut();
        let page = json!([read]);
        (data.detail).answer(&mut data.issue, item("Original"), page.clone());
        ui.run_steps(3);
        wait(&mut ui, &noted);
        ui.get_by_label("Save comment").click();
        ui.run_steps(3);
        assert!(ui.state().detail.writing() && !ui.state().detail.submitting());
        reply.send(Ok(json!({"body":"A reply of mine"}))).unwrap();
        wait(&mut ui, &|ui| !ui.state().detail.writing());
        // A read that began before the change does not bring the old text back.
        let data = ui.state_mut();
        (data.detail).answer(&mut data.issue, item("Original"), page);
        ui.run_steps(3);
        ui.get_by_label("A reply of mine");
        assert!(!ui.state().detail.dirty());
        let change = (1, "A reply".to_owned(), "A reply of mine".to_owned());
        assert_eq!(*sent.lock().unwrap(), [change]);
    }

    #[test]
    fn editing_and_refreshing_preserve_unsaved_text_and_surface_remote_changes() {
        let mut ui = fixture();
        ui.get_by_label("Edit description").click();
        ui.run_steps(2);
        let data = ui.state_mut();
        let detail = &mut data.detail;
        let edit = detail.edit.as_mut().unwrap();
        assert!(!edit.can_save(&data.issue));
        edit.editor.text = "My draft".into();
        assert!(edit.can_save(&data.issue));
        detail.comment.text = "Not submitted".into();
        detail
            .accept(
                Action::Read(2),
                json!({"issue":item("Updated elsewhere"),"items":[comment(2)],"nextPage":3}),
                &mut data.issue,
            )
            .unwrap();
        let edit = detail.edit.as_ref().unwrap();
        assert!(!edit.can_save(&data.issue));
        assert_eq!(edit.editor.text, "My draft");
        assert_eq!(detail.comment.text, "Not submitted");
        ui.run_steps(2);
        ui.get_by_label("Latest description");
        ui.get_by_label("Page 2");
        ui.get_by_label("Next comments");
        ui.get_by_label("Previous comments");
        ui.get_by_label("Cancel edit").click();
        ui.run_steps(2);
        assert!(ui.state().detail.edit.is_none());
        assert_eq!(ui.state().issue.body, "Updated elsewhere");
        assert_eq!(ui.state().detail.comment.text, "Not submitted");
    }

    #[test]
    fn failed_writes_keep_the_draft_and_offer_no_retry_and_success_uses_the_returned_comment() {
        let mut ui = fixture();
        ui.state_mut().detail.comment.text = "My draft".into();
        ui.state_mut().detail.error = Some((Action::Post, io::Error::other("Unconfirmed comment")));
        ui.run_steps(2);
        ui.get_by_label("Unconfirmed comment");
        assert!(ui.query_by_label("Retry").is_none());
        assert_eq!(ui.state().detail.comment.text, "My draft");
        let data = ui.state_mut();
        data.detail.error = None;
        data.detail.next = Some(2);
        data.detail
            .accept(Action::Post, comment(2), &mut data.issue)
            .unwrap();
        assert!(data.detail.comment.text.is_empty());
        assert_eq!(data.detail.posted, [comment(2)]);
        assert_eq!(data.issue.comments, 2);
        data.detail
            .accept(
                Action::Read(2),
                json!({"issue":item("Original"),"items":[comment(2)],"nextPage":null}),
                &mut data.issue,
            )
            .unwrap();
        assert!(data.detail.posted.is_empty());
        assert_eq!(data.detail.comments, [comment(2)]);
    }

    #[test]
    fn an_empty_description_is_allowed_but_comments_must_have_text_and_fit_the_byte_limit() {
        let mut editor = Editor::default();
        assert!(editor.valid(true));
        assert!(!editor.valid(false));
        editor.text = "  \n".into();
        assert!(!editor.valid(false));
        editor.text = "é".repeat(MAX_REVIEW_BODY / 2);
        assert!(editor.valid(false));
        editor.text.push('x');
        assert!(!editor.valid(true));
    }
    #[test]
    fn reading_the_conversation_allows_typing_but_does_not_submit_or_clear_the_draft() {
        use std::{
            sync::mpsc,
            time::{Duration, Instant},
        };
        let mut h = fixture();
        let (tx, rx) = mpsc::channel();
        let job = Job::start(&h.ctx, move || {
            let _ = rx.recv_timeout(Duration::from_secs(10));
            let page = json!({"issue":item("Refreshed"),"items":[comment(1),comment(2)]});
            Ok((page, Access::default()))
        });
        h.state_mut().detail.pending = Some((Action::Read(1), job));
        h.run_steps(3);
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Text("Only on this issue".into()));
        h.run_steps(2);
        assert_eq!(h.state().detail.comment.text, "Only on this issue");
        h.get_by_label("Post comment").click();
        h.run_steps(2);
        assert!(matches!(
            h.state().detail.pending,
            Some((Action::Read(_), _))
        ));
        tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while h.state().detail.busy() {
            h.run_steps(2);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(h.state().issue.body, "Refreshed");
        assert_eq!(h.state().detail.comment.text, "Only on this issue");
        assert!(!h.state().detail.can_refresh_automatically());
    }

    #[test]
    fn what_happened_stands_on_the_page_of_the_comments_of_its_time() {
        use ruca_workspace::github::timeline::{Event, Kind as What, Timeline};
        let mut ui = fixture();
        let event = |day: u8, kind| Event {
            at: format!("2026-01-0{day}T08:00:00Z"),
            actor: "ada".into(),
            bot: false,
            kind,
            subject: None,
        };
        let events = vec![
            event(1, What::Closed),
            event(3, What::Reopened),
            event(5, What::NotPlanned),
        ];
        let mut read = |page: u32, day: u8, next: Option<u32>| {
            let mut one = comment(u64::from(page));
            one["created_at"] = format!("2026-01-0{day}T08:00:00Z").into();
            let answer = json!({"issue":item("Original"),"items":[one],"nextPage":next});
            let data = ui.state_mut();
            let detail = &mut data.detail;
            (detail.accept(Action::Read(page), answer, &mut data.issue)).unwrap();
            detail.notes.timeline = Timeline {
                events: events.clone(),
                cut: false,
            };
            ui.run_steps(3);
            [
                "@ada closed this",
                "@ada reopened this",
                "@ada closed this as not planned",
            ]
            .map(|label| ui.query_by_label(label).is_some())
        };
        assert_eq!(read(1, 2, Some(2)), [true, false, false]);
        assert_eq!(read(2, 4, Some(3)), [false, true, false]);
        assert_eq!(read(3, 6, None), [false, false, true]);
        assert_eq!(read(1, 2, None), [true, true, true]);
    }

    #[test]
    fn the_buttons_of_the_bar_never_lie_over_the_number() {
        let mut h = fixture();
        crate::configure_style(&h.ctx);
        for width in (340..800).step_by(20) {
            h.set_size(egui::vec2(width as f32, 900.0));
            h.run_steps(3);
            let number = h.query_all_by_value("Issue #7").next().unwrap().rect();
            let start = h.get_by_label("Start workspace").rect();
            assert!(width < 700 || start.y_range().contains(number.center().y));
            for name in ["Start workspace", "Open on GitHub", "Copy GitHub link"] {
                let button = h.get_by_label(name).rect();
                assert!(h.ctx.screen_rect().contains_rect(button));
                assert!(!number.shrink(1.0).intersects(button), "{name} at {width}");
            }
        }
    }
}
