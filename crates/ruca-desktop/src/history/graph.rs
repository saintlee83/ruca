//! Dedicated Git Graph tab. The ordinary History list keeps its direct-open
//! behavior. Here the list remains mounted while details load independently.
mod details;
pub(super) mod rows;
use super::{
    Job, LIMIT,
    asking::{self, Answer, Asking, GraphAction},
};
use crate::{controls, icons::Icon, review::file, theme};
use eframe::egui::{self, Align, Ui};
use ruca_workspace::comparison::history::{self, Details, MOST, Page, Scope};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) use details::CommitDiff;

pub(crate) enum Open {
    Commit(String),
    File(file::Request),
    Explain(String),
    Workspace(PathBuf),
    Changed,
}

/// The pause after a look for changes is this many times as long as the look took: in a large
/// repository Git goes through all commits for one.
const REST: u32 = 4;

/// What the text says that is shown while the last look for changes failed.
const LOST: &str = "Could not follow the branches.";
/// The same while older commits could not be read.
const STUCK: &str = "Could not load more commits.";

/// What a reading of the list found, None where nothing moved, and when the next look can begin.
/// The worker tells that: nobody collects what it found while the tab is away.
type Read = (io::Result<Option<Page>>, Instant);

/// Ends the Git of a reading that nobody waits for any more.
#[derive(Default)]
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

enum Request {
    Select(String),
    Filter(String),
    Parent(String),
    Retry(String),
    CopyMessage(String),
    /// An action, and the subject of the commit it is about.
    Mutation(GraphAction, String),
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
    /// How many commits the page was read with.
    limit: usize,
    page: Page,
    listed: rows::Listed,
    listing: Option<Job<Read>>,
    /// A look for branches or a checkout that moved since the list was read, which nothing shows,
    /// or a reading that goes further down. With how many commits it reads.
    following: Option<(Job<Read>, usize)>,
    /// Of the reading begun last: there is one at a time.
    stop: Stop,
    /// How wide the column of the lanes is. Older commits can have more lanes, and it stays then:
    /// what is read must not move while the list is scrolled.
    lanes: Option<f32>,
    /// Something changed since the last look.
    stale: bool,
    /// When the next look can begin.
    rested: Instant,
    /// The end of the list is near, older commits could not be read last time, and what stands
    /// at the end was in view while they were read.
    near: bool,
    stuck: bool,
    end_seen: bool,
    /// The frame this was last drawn in, and the state of the worktree it was drawn for.
    drawn: Option<(u64, u64)>,
    error: Option<String>,
    selected: Option<String>,
    reading: Option<Job<Details>>,
    details: Option<io::Result<Details>>,
    copy_message: bool,
    requested_parent: Option<String>,
    offset: egui::Vec2,
    /// How high the list was drawn last.
    height: f32,
    reveal: bool,
    focus: bool,
    last_active: Option<u64>,
    confirm: Option<Asking>,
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
            listed: Default::default(),
            listing: None,
            following: None,
            stop: Default::default(),
            lanes: None,
            stale: false,
            rested: Instant::now(),
            near: false,
            stuck: false,
            end_seen: false,
            drawn: None,
            error: None,
            selected: None,
            reading: None,
            details: None,
            copy_message: false,
            requested_parent: None,
            offset: egui::Vec2::ZERO,
            height: 0.0,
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
        self.following = None;
        self.stale = false;
        self.stuck = false;
        self.listing = Some(self.look(ctx, self.limit, None));
    }

    /// Reads the list anew, or only if something is not as it was `seen`. Always from the top:
    /// Git draws the lanes, and where one goes on depends on all commits above.
    fn look(&mut self, ctx: &egui::Context, limit: usize, seen: Option<u64>) -> Job<Read> {
        let (path, scope) = (self.path.clone(), self.scope.clone());
        self.stop = Stop::default();
        let stop = self.stop.0.clone();
        Job::on(ctx, &self.path, move || {
            let began = Instant::now();
            let page = history::list_changed(&path, &scope, limit, seen, Some(&stop));
            Ok((page, Instant::now() + REST * began.elapsed()))
        })
    }

    /// Whether older commits can still be loaded.
    fn goes_on(&self) -> bool {
        self.page.more && self.limit < MOST
    }

    /// Looks for what a commit, a pull, a fetch or a checkout moved, or loads more where the end
    /// of the list is near: one reading at a time.
    fn follow(&mut self, ctx: &egui::Context, state: u64) {
        let frame = ctx.cumulative_frame_nr();
        let current = |(at, of): (u64, u64)| frame.saturating_sub(at) <= 1 && of == state;
        // It was read as it was opened.
        self.stale |= !self.drawn.is_none_or(current);
        self.drawn = Some((frame, state));
        let busy = self.listing.is_some() || self.following.is_some() || self.mutation.is_some();
        let wanted = self.near || self.requested_parent.is_some();
        let further = wanted && self.goes_on() && !self.stuck;
        if busy || !(self.stale || further) {
            return;
        }
        let rest = self.rested.saturating_duration_since(Instant::now());
        // Who scrolls down waits for no pause. Each time twice as many are read, so that all of
        // it takes no longer than reading the last ones twice.
        if !further && rest > Duration::ZERO {
            ctx.request_repaint_after(rest);
            return;
        }
        self.stale = false;
        let (limit, seen) = if further {
            ((self.limit * 2).min(MOST), None)
        } else {
            (self.limit, self.page.seen)
        };
        self.following = Some((self.look(ctx, limit, seen), limit));
    }

    fn select(&mut self, ctx: &egui::Context, id: Option<String>) {
        // Dropping the previous receiver makes late replies harmless, even
        // when the user selects A, B and A again before the first read ends.
        self.selected = id;
        self.copy_message = false;
        self.confirm = None;
        self.details = None;
        self.read(ctx);
        ctx.request_repaint();
    }

    fn read(&mut self, ctx: &egui::Context) {
        self.reading = self.selected.clone().map(|id| {
            let path = self.path.clone();
            Job::on(ctx, &self.path, move || history::details(&path, &id))
        });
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
        } else if self.goes_on() {
            self.requested_parent = Some(id);
            self.stuck = false;
            ctx.request_repaint();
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
            let page = result.and_then(|(page, rested)| {
                self.rested = rested;
                page
            });
            match page.map(Option::unwrap_or_default) {
                Ok(page) => {
                    self.reveal |= self.take(page);
                    if let Some(parent) = self.requested_parent.take() {
                        self.parent(ctx, parent);
                    } else {
                        self.reconcile(ctx, true);
                    }
                }
                Err(error) => {
                    self.requested_parent = None;
                    self.error = Some(error.to_string());
                    self.clear();
                    self.select(ctx, None);
                }
            }
        }
        if let Some((job, limit)) = &self.following
            && let Some(result) = job.poll()
        {
            let limit = *limit;
            self.following = None;
            if matches!(&self.notice, Some(Err(text)) if text.starts_with(LOST) || text.starts_with(STUCK))
            {
                self.notice = None;
            }
            let page = result.and_then(|(page, rested)| {
                self.rested = rested;
                page
            });
            match page {
                Ok(Some(page)) => {
                    self.error = None;
                    let (selected, seen) = (self.selected.clone(), self.page.seen);
                    self.take(page);
                    self.limit = limit;
                    self.reconcile(ctx, false);
                    if self.selected == selected && self.page.seen != seen {
                        // Its branches can be others now. What is shown stays until then.
                        self.read(ctx);
                    }
                    if let Some(parent) = self.requested_parent.take() {
                        self.parent(ctx, parent);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    // The end of the list offers another try then.
                    let further = limit > self.limit;
                    self.stuck |= further;
                    self.requested_parent = None;
                    let what = if further { STUCK } else { LOST };
                    self.notice = Some(Err(format!("{what} {error}")));
                }
            }
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.details = Some(result);
        }
        changed
    }

    /// Puts another page in the place of this one, with the rows in view where they were. Tells
    /// whether the commit that is selected is gone.
    fn take(&mut self, page: Page) -> bool {
        let wanted = self.filter.trim().to_lowercase();
        self.offset.y = rows::moved(&self.page.rows, &page.rows, self.offset.y, &wanted);
        // The place to go back to once the filter is cleared.
        if let Some((_, offset)) = &mut self.before_search {
            offset.y = rows::moved(&self.page.rows, &page.rows, offset.y, "");
        }
        let has = |page: &Page| {
            page.rows
                .iter()
                .any(|row| Some(&row.id) == self.selected.as_ref())
        };
        let gone = has(&self.page) && !has(&page);
        if gone {
            self.notice = Some(Err("The selected commit is no longer in this graph.".into()));
        }
        if page.scope != self.scope {
            let all = page.scope == Scope::All;
            self.scope = page.scope.clone();
            self.notice = Some(Err(if all {
                "What the graph was filtered by is gone. It shows all branches again.".into()
            } else {
                "A branch or tag that the graph was filtered by is gone.".into()
            }));
        }
        self.clear();
        self.page = page;
        gone
    }

    fn clear(&mut self) {
        self.page.rows.clear();
        self.listed = Default::default();
        self.near = false;
    }

    fn change_scope(&mut self, scope: Scope, ctx: &egui::Context) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.clear();
        self.limit = LIMIT;
        self.lanes = None;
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
            if self.listing.is_some() || self.mutation.is_some() || self.requested_parent.is_some()
            {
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
        state: u64,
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
        self.follow(&ctx, state);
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
        let details = |ui: &mut Ui| {
            // Else they get as small as the spinner, and stay so.
            ui.set_min_size(ui.available_size());
            request = self.details(ui, workspaces);
        };
        if ui.available_width() >= 570.0 {
            let max = (ui.available_width() * 0.54).min(460.0);
            egui::SidePanel::right(pane)
                .default_width(320.0)
                .width_range(240.0..=max)
                .show_inside(ui, details);
        } else {
            // Its own ID: egui would take the height of the panel beside the list for this one, and
            // that is all there is.
            let tall = ui.available_height();
            egui::TopBottomPanel::bottom(pane.with("below"))
                .default_height(tall * 0.45)
                .height_range(20.0..=(tall * 0.6).max(20.0))
                .resizable(true)
                .show_inside(ui, details);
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
            Some(Request::Mutation(action, subject)) => {
                self.confirm = Some(Asking::new(&ctx, &self.path, action, &subject));
            }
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
