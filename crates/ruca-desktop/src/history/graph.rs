//! Dedicated Git Graph tab. The ordinary History list keeps its direct-open
//! behavior. Here the list remains mounted while details load independently.
mod details;
pub(super) mod rows;
use super::{GraphAction, Job, LIMIT};
use crate::{controls, icons::Icon, review::file, theme};
use eframe::egui::{self, Align, Ui};
use ruca_workspace::comparison::history::{self, Details, Page, Scope};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

pub(crate) use details::CommitDiff;

pub(crate) enum Open {
    Commit(String),
    File(file::Request),
    Explain(String),
    Workspace(PathBuf),
    Changed,
}

enum Request {
    Select(String),
    Filter(String),
    Parent(String),
    Retry(String),
    CopyMessage(String),
    Mutation(GraphAction),
    Open(Open),
}

#[derive(Default)]
struct Picker {
    query: String,
    checked: BTreeSet<String>,
    changed: bool,
}

pub(crate) struct Graph {
    path: PathBuf,
    scope: Scope,
    picker: Option<Picker>,
    filter: String,
    before_search: Option<(Option<String>, egui::Vec2)>,
    limit: usize,
    page: Page,
    listing: Option<Job<Page>>,
    error: Option<String>,
    selected: Option<String>,
    reading: Option<Job<Details>>,
    details: Option<io::Result<Details>>,
    copy_message: bool,
    requested_parent: Option<String>,
    offset: egui::Vec2,
    reveal: bool,
    focus: bool,
    last_active: Option<u64>,
    confirm: Option<GraphAction>,
    mutation: Option<Job<String>>,
    notice: Option<Result<String, String>>,
}

impl Graph {
    pub fn open(path: &Path, ctx: &egui::Context) -> Self {
        let mut graph = Self {
            path: path.to_owned(),
            scope: Scope::All,
            picker: None,
            filter: String::new(),
            before_search: None,
            limit: LIMIT,
            page: Page::default(),
            listing: None,
            error: None,
            selected: None,
            reading: None,
            details: None,
            copy_message: false,
            requested_parent: None,
            offset: egui::Vec2::ZERO,
            reveal: false,
            focus: false,
            last_active: None,
            confirm: None,
            mutation: None,
            notice: None,
        };
        graph.load(ctx);
        graph
    }

    fn load(&mut self, ctx: &egui::Context) {
        self.error = None;
        let (path, scope, limit) = (self.path.clone(), self.scope.clone(), self.limit);
        self.listing = Some(Job::start(ctx, move || history::list(&path, &scope, limit)));
    }

    fn select(&mut self, ctx: &egui::Context, id: Option<String>) {
        // Dropping the previous receiver makes late replies harmless, even
        // when the user selects A, B and A again before the first read ends.
        self.selected = id.clone();
        self.copy_message = false;
        self.confirm = None;
        self.details = None;
        self.reading = id.map(|id| {
            let path = self.path.clone();
            Job::start(ctx, move || history::details(&path, &id))
        });
        ctx.request_repaint();
    }

    fn reconcile(&mut self, ctx: &egui::Context, force: bool) {
        let wanted = self.filter.trim().to_lowercase();
        let visible = |row: &&history::Row| rows::matches(row, &wanted);
        let selected = self
            .page
            .rows
            .iter()
            .filter(visible)
            .find(|row| Some(&row.id) == self.selected.as_ref())
            .or_else(|| self.page.rows.iter().find(visible))
            .map(|row| row.id.clone());
        if force || selected != self.selected {
            self.select(ctx, selected);
        }
    }

    fn parent(&mut self, ctx: &egui::Context, id: String) {
        self.copy_message = false;
        self.confirm = None;
        if self.page.rows.iter().any(|row| row.id == id) {
            if let Some((_, offset)) = self.before_search.take() {
                self.offset = offset;
            }
            self.filter.clear();
            self.select(ctx, Some(id));
            self.reveal = true;
            self.focus = true;
        } else if self.page.more && self.limit < 1000 {
            self.requested_parent = Some(id);
            self.limit += LIMIT;
            self.load(ctx);
        } else {
            self.notice = Some(Err("Parent commit is outside the available graph. Change the branch filter or refresh.".into()));
        }
    }

    fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut changed = false;
        if let Some(result) = self.mutation.as_ref().and_then(Job::poll) {
            changed = result.is_ok();
            self.notice = Some(result.map_err(|error| error.to_string()));
            self.mutation = None;
            self.load(ctx);
        }
        if let Some(result) = self.listing.as_ref().and_then(Job::poll) {
            self.listing = None;
            match result {
                Ok(page) => {
                    if let Some(id) = &self.selected {
                        let wanted = self.filter.trim().to_lowercase();
                        let previous = rows::top(&self.page.rows, id, &wanted);
                        let next = rows::top(&page.rows, id, &wanted);
                        if let (Some(previous), Some(next)) = (previous, next) {
                            self.offset.y = (self.offset.y + next - previous).max(0.0);
                        }
                    }
                    if let Some(id) = &self.selected
                        && self.page.rows.iter().any(|row| &row.id == id)
                        && !page.rows.iter().any(|row| &row.id == id)
                    {
                        self.notice =
                            Some(Err("The selected commit is no longer in this graph.".into()));
                        self.reveal = true;
                    }
                    self.page = page;
                    if let Some(parent) = self.requested_parent.take() {
                        self.parent(ctx, parent);
                    } else {
                        self.reconcile(ctx, true);
                    }
                }
                Err(error) => {
                    self.requested_parent = None;
                    self.error = Some(error.to_string());
                    self.page.rows.clear();
                    self.select(ctx, None);
                }
            }
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.details = Some(result);
        }
        changed
    }

    fn change_scope(&mut self, scope: Scope, ctx: &egui::Context) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.page.rows.clear();
        self.limit = LIMIT;
        self.offset = egui::Vec2::ZERO;
        self.before_search = None;
        self.requested_parent = None;
        self.details = None;
        self.reading = None;
        self.confirm = None;
        self.copy_message = false;
        self.notice = None;
        self.load(ctx);
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut next_scope = None;
        ui.horizontal_wrapped(|ui| {
            let title = match self.scope {
                Scope::All => "All branches",
                Scope::Current => "Current branch",
                Scope::Chosen(_) => "Chosen branches",
            };
            let button = ui.button(title);
            if button.clicked() && self.picker.is_none() {
                let mut draft = Picker::default();
                if let Scope::Chosen(names) = &self.scope {
                    draft.checked = names.clone();
                }
                self.picker = Some(draft);
            }
            let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let popup = egui::Popup::menu(&button)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    let Some(draft) = &mut self.picker else {
                        return;
                    };
                    ui.set_width(290.0);
                    ui.horizontal(|ui| {
                        for (name, scope) in [
                            ("All branches", Scope::All),
                            ("Current branch", Scope::Current),
                        ] {
                            if ui.selectable_label(scope == self.scope, name).clicked() {
                                next_scope = Some(scope);
                                ui.close();
                            }
                        }
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.query)
                            .hint_text("Search branches and tags")
                            .desired_width(f32::INFINITY),
                    );
                    let query = draft.query.trim().to_lowercase();
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            for name in self
                                .page
                                .refs
                                .iter()
                                .map(|reference| &reference.name)
                                .filter(|s| s.to_lowercase().contains(&query))
                            {
                                let mut selected = draft.checked.contains(name);
                                let label = name.strip_prefix("refs/heads/").unwrap_or(name);
                                if ui
                                    .checkbox(&mut selected, label)
                                    .on_hover_text(name)
                                    .changed()
                                {
                                    draft.changed = true;
                                    if selected {
                                        draft.checked.insert(name.clone());
                                    } else {
                                        draft.checked.remove(name);
                                    }
                                }
                            }
                        });
                    if ui.button("Apply").clicked() {
                        draft.changed = true;
                        ui.close();
                    }
                });
            if cancel {
                self.picker = None;
            }
            if popup.is_none()
                && let Some(draft) = self.picker.take()
                && draft.changed
                && !ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                next_scope = Some(if draft.checked.is_empty() {
                    Scope::All
                } else {
                    Scope::Chosen(draft.checked)
                });
            }
            if next_scope.is_some() {
                self.picker = None;
            }
            let was_empty = self.filter.is_empty();
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter commits")
                    .desired_width(172.0),
            );
            crate::find::page_field(&field, &self.filter);
            // A list arriving after the user started typing must leave the
            // input focused, including while the ref picker is open.
            if field.has_focus() || self.picker.is_some() {
                self.focus = false;
            }
            let clear = !self.filter.is_empty()
                && controls::small_icon_button(ui, Icon::Close, "Clear commit filter").clicked();
            if clear {
                self.filter.clear();
            }
            if field.changed() || clear {
                self.confirm = None;
                self.copy_message = false;
                if was_empty && !self.filter.is_empty() {
                    self.before_search = Some((self.selected.clone(), self.offset));
                }
                self.offset = egui::Vec2::ZERO;
                if self.filter.is_empty()
                    && let Some((id, offset)) = self.before_search.take()
                {
                    self.select(&ctx, id);
                    self.offset = offset;
                }
                self.requested_parent = None;
                self.reconcile(&ctx, false);
            }
            if controls::small_icon_button(ui, Icon::Refresh, "Refresh commits").clicked() {
                self.requested_parent = None;
                self.copy_message = false;
                self.confirm = None;
                self.notice = None;
                self.load(&ctx);
            }
            if self.listing.is_some() || self.mutation.is_some() {
                crate::motion::spinner(ui);
            }
        });
        if let Some(scope) = next_scope {
            self.change_scope(scope, &ctx);
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        active: bool,
        workspaces: &[ruca_workspace::Workspace],
    ) -> Option<Open> {
        let ctx = ui.ctx().clone();
        let frame = ctx.cumulative_frame_nr();
        if self
            .last_active
            .is_none_or(|last| frame.saturating_sub(last) > 1)
        {
            self.copy_message = false;
            self.focus = active && ui.memory(|m| m.focused().is_none());
        }
        self.last_active = active.then_some(frame);
        if !active {
            self.copy_message = false;
        }
        let changed = self.poll(&ctx);
        self.toolbar(ui);
        self.confirmation(ui);
        if let Some(result) = &self.notice {
            match result {
                Ok(text) => {
                    ui.weak(text);
                }
                Err(text) => {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button("Retry").clicked() {
                self.load(&ctx);
            }
            return None;
        }
        let mut request = None;
        let pane = ui.id().with(("graph-details", &self.path));
        if ui.available_width() >= 570.0 {
            let max = (ui.available_width() * 0.54).min(460.0);
            egui::SidePanel::right(pane)
                .default_width(320.0)
                .width_range(240.0..=max)
                .show_inside(ui, |ui| request = self.details(ui, workspaces));
        } else {
            egui::TopBottomPanel::bottom(pane)
                .default_height((ui.available_height() * 0.45).max(100.0))
                .resizable(true)
                .show_inside(ui, |ui| request = self.details(ui, workspaces));
        }
        let clicked = self.rows(ui, active);
        request = clicked.or(request);
        if request.is_some() {
            self.requested_parent = None;
            self.copy_message = false;
        }
        match request {
            Some(Request::Filter(name)) => self.change_scope(Scope::Chosen([name].into()), &ctx),
            Some(Request::Select(id)) => {
                self.confirm = None;
                self.focus = true;
                if self.selected.as_ref() != Some(&id) {
                    self.select(&ctx, Some(id));
                }
            }
            Some(Request::Parent(id)) => self.parent(&ctx, id),
            Some(Request::Retry(id)) => self.select(&ctx, Some(id)),
            Some(Request::CopyMessage(id)) => {
                if self.selected.as_ref() != Some(&id) {
                    self.select(&ctx, Some(id));
                }
                self.copy_message = true;
            }
            Some(Request::Mutation(action)) => self.confirm = Some(action),
            Some(Request::Open(open)) => {
                self.confirm = None;
                if let Open::Commit(id) = &open
                    && self.selected.as_ref() != Some(id)
                {
                    self.select(&ctx, Some(id.clone()));
                }
                return Some(open);
            }
            None => {}
        }
        if self.copy_message
            && let Some(result) = &self.details
        {
            self.copy_message = false;
            if let Ok(details) = result {
                if details.message_truncated {
                    self.notice = Some(Err(
                        "The complete message is too large to copy. Use Copy summary.".into(),
                    ));
                } else {
                    crate::toast::copy(&ctx, details.message.clone(), "commit message");
                }
            }
        }
        changed.then_some(Open::Changed)
    }
}

#[cfg(test)]
mod tests;
