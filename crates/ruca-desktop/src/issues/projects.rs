//! GitHub Projects in Tasks. The workspace owns the picker, view selection and
//! every pending read and write, alongside the Issues and PRs lists.

mod board;
mod cells;
mod data;
pub(crate) mod grid;
mod item;
mod render;
mod roadmap;
#[cfg(test)]
mod tests;

use super::{Job, Start, controls, theme, workspaces::Links};
use data::{Catalog, Choice, ProjectViews, Table};
use eframe::egui::{self, RichText, Ui};
use egui_commonmark::CommonMarkCache;
use std::{collections::BTreeMap, io, path::Path};

#[derive(Default)]
enum Read<T> {
    #[default]
    Idle,
    Pending(Job<T>),
    Ready(T),
    Failed(io::Error),
}

impl<T: Send + 'static> Read<T> {
    fn start(
        ctx: &egui::Context,
        path: &Path,
        work: impl FnOnce(&Path) -> io::Result<T> + Send + 'static,
    ) -> Self {
        let root = path.to_owned();
        Self::Pending(Job::start(ctx, move || work(&root)))
    }

    fn poll(&mut self) -> bool {
        if let Self::Pending(job) = self
            && let Some(result) = job.poll()
        {
            *self = match result {
                Ok(data) => Self::Ready(data),
                Err(error) => Self::Failed(error),
            };
            return true;
        }
        false
    }

    fn pending(&self) -> bool {
        matches!(self, Self::Pending(_))
    }

    fn feedback(&self, ui: &mut Ui, message: &str) -> bool {
        match self {
            Self::Pending(_) => {
                ui.horizontal(|ui| {
                    ui.add(crate::motion::Spinner::new().size(14.0));
                    ui.weak(message);
                });
            }
            Self::Failed(error) => {
                ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string());
                if error.kind() == io::ErrorKind::PermissionDenied {
                    crate::settings::github_way(ui);
                }
                return controls::ghost_button(ui, true, "Retry").clicked();
            }
            _ => {}
        }
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    Table,
    Board,
    Roadmap,
}

#[derive(Default)]
pub(super) struct Projects {
    input: String,
    catalog: Read<Catalog>,
    selection: Option<Box<Selection>>,
    refresh: bool,
    cells: cells::Cells,
}

/// What the page uses of Tasks and the window.
pub(super) struct Shared<'a> {
    pub markdown: &'a mut CommonMarkCache,
    pub links: &'a mut Links,
    pub columns: &'a mut grid::Layouts,
    pub add_project: &'a mut bool,
}

struct Selection {
    choice: Choice,
    views: Read<ProjectViews>,
    active: Option<usize>,
    table: Read<Table>,
    /// A missing override uses the saved GitHub filter. An empty override
    /// explicitly clears it for the current session.
    filters: BTreeMap<String, String>,
    draft: String,
    layout: Layout,
    timeline: roadmap::State,
    grid: grid::State,
    /// The item whose values are shown, a draft or one of an Enterprise server.
    detail: Option<usize>,
    /// The issue or pull request whose page is shown in place of the view.
    item: Option<Box<item::Open>>,
    /// The table may not hold what a saved change made of it: it is read again.
    stale: bool,
}

impl Projects {
    /// Keeps only a cell being edited, the unsent text of an item, or a change GitHub has not
    /// confirmed, while another workspace is shown.
    pub(super) fn park(mut self) -> Option<Self> {
        let mut unfinished = self.cells.unfinished();
        if let Some(state) = &mut self.selection {
            state.stale = true;
            state.item = state.item.take().and_then(|item| item.park()).map(Box::new);
            unfinished |= state.item.is_some();
        }
        unfinished.then_some(self)
    }

    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        let item = self
            .selection
            .as_ref()
            .and_then(|state| state.item.as_ref());
        if let Some(item) = item {
            item.unsent(places);
        }
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui) {
        let busy = match &self.selection {
            Some(s) => match &s.item {
                Some(item) => item.busy(),
                None => s.views.pending() || s.table.pending(),
            },
            None => self.catalog.pending(),
        };
        self.refresh = super::refresh(ui, !busy);
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        mut shared: Shared<'_>,
    ) -> (Option<Start>, Option<String>) {
        let refresh = std::mem::take(&mut self.refresh);
        ui.push_id(("github-projects", path), |ui| {
            for write in self.cells.finished() {
                if let Some(state) = &mut self.selection {
                    state.saved(&write);
                }
            }
            self.cells.notices(ui);
            if let Some(state) = &mut self.selection {
                if let Some(item) = &mut state.item {
                    let table = match &state.table {
                        Read::Ready(table) => Some(table),
                        _ => None,
                    };
                    let shown = item.show(ui, path, table, refresh, &mut shared);
                    if shown.back {
                        state.stale |= item.changed(ui.ctx());
                        state.item = None;
                        ui.ctx().request_repaint();
                    }
                    return (shown.start, shown.url);
                }
                let mut back = false;
                let cells = &mut self.cells;
                let url = state.show(ui, path, refresh, &mut back, cells, &mut shared);
                if back {
                    self.selection = None;
                }
                return (None, url);
            }
            if let Some(choice) = self.picker(ui, path, refresh) {
                self.selection = Some(Box::new(Selection::new(choice)));
                ui.ctx().request_repaint();
            }
            (None, None)
        })
        .inner
    }

    fn picker(&mut self, ui: &mut Ui, path: &Path, refresh: bool) -> Option<Choice> {
        if refresh || matches!(self.catalog, Read::Idle) {
            self.catalog = Read::start(ui.ctx(), path, data::discover);
        }
        self.catalog.poll();
        let mut picked = None;
        controls::column(ui, 740.0, |ui| {
            ui.add_space(18.0);
            ui.heading("Choose a GitHub project");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.input)
                        .hint_text("Filter projects, paste a URL or enter owner/number")
                        .desired_width((ui.available_width() - 84.0).max(110.0)),
                );
                crate::find::page_field(&field, &self.input);
                let reference = self.input.trim();
                let valid = reference.contains('/');
                let submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if controls::primary_button(ui, valid, "Open").clicked() || valid && submit {
                    picked = Some(Choice::Reference(reference.to_owned()));
                }
            });
            ui.add_space(8.0);
            if self.catalog.feedback(ui, "Loading projects…") {
                self.catalog = Read::Idle;
                ui.ctx().request_repaint();
            }
            let Read::Ready(catalog) = &self.catalog else {
                return;
            };
            for warning in &catalog.partial_failures {
                ui.colored_label(
                    theme::palette(ui.ctx()).status_warning,
                    format!("Some projects may be unavailable. {}", warning.message),
                );
            }
            let filter = self.input.trim().to_lowercase();
            let mut any = false;
            egui::ScrollArea::vertical()
                .id_salt("picker")
                .show(ui, |ui| {
                    for project in &catalog.projects {
                        let label = project.label();
                        if !label.to_lowercase().contains(&filter) {
                            continue;
                        }
                        any = true;
                        ui.push_id((&project.host, &project.owner, project.number), |ui| {
                            let p = theme::palette(ui.ctx());
                            let fill = controls::RowFill {
                                hover: p.hover(p.background),
                                current: p.accent,
                            };
                            let (rect, row) = controls::row(ui, 48.0, false, true, fill, &label);
                            let left = rect.left() + 10.0;
                            let title = if project.title.is_empty() {
                                project.key()
                            } else {
                                project.title.clone()
                            };
                            controls::text(
                                ui,
                                egui::pos2(left, rect.top() + 14.0),
                                rect.width() - 20.0,
                                &title,
                                theme::sans(13.0),
                                p.foreground,
                            );
                            controls::text(
                                ui,
                                egui::pos2(left, rect.top() + 33.0),
                                rect.width() - 20.0,
                                &format!(
                                    "{}  ·  {}  ·  {}",
                                    project.key(),
                                    project.owner_type,
                                    project.host
                                ),
                                theme::sans(11.5),
                                p.muted_foreground,
                            );
                            if row.on_hover_text(label).clicked() {
                                picked = Some(Choice::Card(project.clone()));
                            }
                        });
                    }
                });
            if !any {
                ui.weak(if catalog.projects.is_empty() {
                    "No accessible projects. Try a project URL or check the selected account."
                } else {
                    "No matching projects."
                });
            }
        });
        picked
    }
}

impl Selection {
    fn new(choice: Choice) -> Self {
        Self {
            choice,
            views: Read::Idle,
            active: None,
            table: Read::Idle,
            filters: BTreeMap::new(),
            draft: String::new(),
            layout: Layout::Table,
            timeline: Default::default(),
            grid: Default::default(),
            detail: None,
            item: None,
            stale: false,
        }
    }

    fn select(&mut self, index: usize) {
        self.active = Some(index);
        self.table = Read::Idle;
        self.detail = None;
        if let Read::Ready(list) = &self.views {
            let view = &list.views[index];
            self.draft = self.filters.get(&view.id).cloned().unwrap_or_default();
            self.timeline = Default::default();
            self.grid = Default::default();
            self.layout = match view.layout.as_str() {
                "BOARD_LAYOUT" => Layout::Board,
                "ROADMAP_LAYOUT" => Layout::Roadmap,
                _ => Layout::Table,
            };
        }
    }

    /// Shows a saved cell. The view is read again only when GitHub's filter may now
    /// leave the item out, or when the table was read after the change was sent and may
    /// or may not contain it.
    fn saved(&mut self, write: &cells::Write) {
        let (Read::Ready(list), Some(at)) = (&self.views, self.active) else {
            return;
        };
        if !write.belongs_to(&list.project) {
            return;
        }
        let view = &list.views[at];
        let next = match &self.table {
            // A table read after the change was sent may not have it yet. It shows what
            // GitHub confirmed until it is read again.
            Read::Ready(table) => {
                let (item, field) = (&write.edit.item, &write.edit.field);
                let cell = write.cell.as_ref();
                let filter = self.filters.get(&view.id).unwrap_or(&table.filter);
                self.stale |= !write.current || !filter.trim().is_empty();
                table.with_cell(&list.project, view, item, field, cell)
            }
            Read::Pending(_) => {
                self.stale = true;
                return;
            }
            Read::Idle | Read::Failed(_) => return,
        };
        let Ok(next) = next else {
            self.stale = true;
            return;
        };
        // Sorting can move the item whose details are open.
        if let (Some(open), Read::Ready(old)) = (self.detail, &self.table) {
            let id = &old.rows[open].id;
            self.detail = next.rows.iter().position(|row| row.id == *id);
        }
        self.table = Read::Ready(next);
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        refresh: bool,
        back: &mut bool,
        cells: &mut cells::Cells,
        shared: &mut Shared<'_>,
    ) -> Option<String> {
        // Unsupported layouts can still be opened in GitHub. Refresh their
        // view list too, since there is no local table to refresh.
        let has_table = matches!(&self.views, Read::Ready(list) if self.active
            .and_then(|at| list.views.get(at)).is_some_and(data::View::readable));
        if matches!(self.views, Read::Idle) || refresh && !has_table {
            self.active = None;
            self.table = Read::Idle;
            self.detail = None;
            let choice = self.choice.clone();
            self.views = Read::start(ui.ctx(), path, move |root| data::list_views(root, choice));
        }
        if self.views.poll()
            && let Read::Ready(list) = &self.views
        {
            let initial = match list.project.view_number {
                Some(n) => list.views.iter().position(|v| v.number == n),
                None if list.views.len() == 1 => Some(0),
                None => None,
            };
            if let Some(index) = initial {
                self.select(index);
            }
        }
        let mut open = None;
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    *back = controls::ghost_button(ui, true, "Choose project").clicked();
                    if let Read::Ready(list) = &self.views {
                        ui.label(RichText::new(list.project.label()).strong());
                        if let Some(view) = self.active.and_then(|at| list.views.get(at))
                            && let Some(url) = list.project.view_url(view)
                            && ui.link("Open view in GitHub").clicked()
                        {
                            open = Some(url);
                        }
                    }
                });
                if self.views.feedback(ui, "Loading views…") {
                    self.views = Read::Idle;
                    ui.ctx().request_repaint();
                }
            });
        if *back {
            cells.leave(ui.ctx(), path);
            return None;
        }
        let Read::Ready(list) = &self.views else {
            return None;
        };
        if list.views.is_empty() {
            controls::empty_state(ui, "No views found.");
            return None;
        }
        if self.active.is_none() {
            if list.project.view_number.is_some() {
                ui.weak("The requested view was not found. Choose another view.");
            }
            ui.heading("Choose a view");
        }
        let picked = render::tabs(ui, list, self.active);
        if let Some(index) = picked {
            cells.leave(ui.ctx(), path);
            self.select(index);
        }
        let Read::Ready(list) = &self.views else {
            return None;
        };
        let view = self.active.and_then(|at| list.views.get(at))?;
        if !view.readable() {
            controls::empty_state(ui, "Open this view in GitHub to see its layout.");
            return open;
        }
        let changed = self.table.poll();
        if changed && let Read::Ready(table) = &self.table {
            self.draft = self.filters.get(&view.id).unwrap_or(&table.filter).clone();
        }
        // Reading again by itself must not take away what the user has open.
        let free = !cells.editing() && self.detail.is_none() && !egui::Popup::is_any_open(ui.ctx());
        let mut fetch = matches!(self.table, Read::Idle) || refresh || self.stale && free;
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(ui, |ui| {
                let saved = match &self.table {
                    Read::Ready(table) => Some(table.filter.as_str()),
                    _ => None,
                };
                ui.horizontal_wrapped(|ui| {
                    let applied = self
                        .filters
                        .get(&view.id)
                        .map(String::as_str)
                        .or(saved)
                        .unwrap_or_default();
                    let busy = self.table.pending();
                    let field = ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.draft)
                            .id_salt(("project-filter", &view.id))
                            .hint_text("GitHub search, e.g. assignee:@me is:open")
                            .desired_width((ui.available_width() - 230.0).clamp(112.0, 440.0)),
                    );
                    crate::find::page_field(&field, &self.draft);
                    if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.draft = applied.to_owned();
                    }
                    let submit =
                        field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let clear = !self.draft.is_empty()
                        && controls::ghost_button(ui, !busy, "Clear").clicked();
                    if clear {
                        self.draft.clear();
                    }
                    if !busy
                        && (submit
                            || clear
                            || controls::ghost_button(ui, self.draft != applied, "Apply").clicked())
                    {
                        if saved == Some(self.draft.as_str()) {
                            self.filters.remove(&view.id);
                        } else {
                            self.filters.insert(view.id.clone(), self.draft.clone());
                        }
                        fetch = true;
                    }
                    if self.filters.contains_key(&view.id)
                        && controls::ghost_button(ui, !busy, "Reset filter").clicked()
                    {
                        self.filters.remove(&view.id);
                        fetch = true;
                    }
                    if let Read::Ready(table) = &self.table {
                        let mut layouts = vec![
                            (Layout::Table, "Table"),
                            (Layout::Board, "Board"),
                            (Layout::Roadmap, "Roadmap"),
                        ];
                        layouts.retain(|(layout, _)| table.layout(*layout) == *layout);
                        if layouts.len() > 1
                            && let Some(layout) =
                                controls::segmented(ui, table.layout(self.layout), &layouts)
                        {
                            self.layout = layout;
                            self.detail = None;
                        }
                        let count = if table.rows.len() < table.total {
                            format!("{} of {} items", table.rows.len(), table.total)
                        } else if table.total == 1 {
                            "1 item".to_owned()
                        } else {
                            format!("{} items", table.total)
                        };
                        ui.weak(count);
                    }
                });
                if self.table.feedback(ui, "Loading project items…") {
                    fetch = true;
                }
            });
        if fetch {
            let project = list.project.clone();
            let view = view.clone();
            let filter = self.filters.get(&view.id).cloned();
            cells.leave(ui.ctx(), path);
            cells.reread();
            self.stale = false;
            self.table = Read::start(ui.ctx(), path, move |root| {
                Table::read(root, &project, &view, filter)
            });
            self.detail = None;
            ui.ctx().request_repaint();
            return open;
        }
        if let Read::Ready(table) = &self.table {
            let place = cells::Place {
                path,
                project: &list.project,
                table,
            };
            let url = ui
                .push_id((&list.project.host, &view.id), |ui| {
                    render::show(
                        ui,
                        place,
                        view,
                        self.layout,
                        &mut self.timeline,
                        &mut self.grid,
                        &mut self.detail,
                        cells,
                        shared,
                    )
                })
                .inner;
            open = url.or(open);
            let chosen = self.detail.and_then(|at| table.rows.get(at));
            if let Some(item) = chosen.and_then(|row| item::Open::new(ui.ctx(), place, row)) {
                self.item = Some(Box::new(item));
                // The cells are not drawn any more, so an open editor would not see its focus go.
                cells.leave(ui.ctx(), path);
                self.detail = None;
                ui.ctx().request_repaint();
            }
        }
        open
    }
}
