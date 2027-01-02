//! Orca's Review workspaces: every worktree that could go, with why and what holds it back,
//! then one confirmation that names what is lost, then the deletions one after another. They
//! go on when the dialog is closed.
use super::along::Branch;
use super::force_delete::{self, Held};
use super::sections::ReviewGroup;
use super::*;
use crate::status_bar::megabytes;
use ruca_sessions::Uuid;
use ruca_workspace::lineage::cleanup::{Evidence, Landed, Size};
use std::sync::Arc;

mod earlier;
mod old_chats;
mod run;
mod scan;
use run::{Chosen, Confirm, Run, State};
use scan::{Found, Reads};

/// Orca's age of an idle workspace.
const IDLE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const ROW: f32 = 42.0;
/// The notice of a run whose dialog is closed.
const NOTICE: &str = "workspace-cleanup";

#[derive(Clone, Copy, PartialEq)]
enum Preset {
    All,
    Merged,
    Idle,
    Clean,
    Changed,
}

/// The workspaces picked in the sidebar, each with its branch at that time.
type Only = BTreeMap<PathBuf, Option<String>>;

/// Those that are chosen as they are found: picked in the sidebar, or ticked before the list was
/// read again. Each with its branch at that time, and whether nothing in it could be lost.
type Keep = BTreeMap<PathBuf, (Option<String>, bool)>;

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Oldest,
    Newest,
    Largest,
}

const ORDERS: [(Order, &str); 3] = [
    (Order::Oldest, "Oldest first"),
    (Order::Newest, "Newest first"),
    (Order::Largest, "Largest first"),
];

const PRESETS: [(Preset, &str); 5] = [
    (Preset::All, "All"),
    (Preset::Merged, "Merged"),
    (Preset::Idle, "Idle 30d+"),
    (Preset::Clean, "No changes"),
    (Preset::Changed, "Has changes"),
];

struct Row {
    project: Project,
    path: PathBuf,
    title: String,
    branch: Option<String>,
    /// Lowercase name, project and branch.
    search: String,
    /// The last activity Ruca or Git knows of, in milliseconds.
    at: Option<u64>,
    /// The sessions of its open terminal tabs.
    terminals: Vec<Uuid>,
    /// None when the running sessions could not be read.
    running: Option<bool>,
    /// Why it cannot be chosen.
    blocked: Option<String>,
    evidence: Option<Result<Evidence, String>>,
    /// Its card is under Done, and the merged pull request ended with the commit it is at.
    done: bool,
    /// None until it is measured.
    size: Option<Result<Size, String>>,
    /// All of it in one line.
    facts: String,
    chosen: bool,
}

impl Row {
    fn read(&self) -> Option<&Evidence> {
        self.evidence.as_ref()?.as_ref().ok()
    }

    /// No changes, and all of it was read.
    fn clean(&self) -> bool {
        self.read()
            .is_some_and(|e| !e.local_work() && !e.submodules && e.only_here == 0)
    }

    fn changed(&self) -> bool {
        self.read()
            .is_some_and(|e| e.local_work() || e.only_here > 0)
    }

    fn is(&self, preset: Preset, now: u64) -> bool {
        match preset {
            Preset::All => true,
            Preset::Merged => {
                self.done
                    || self
                        .read()
                        .is_some_and(|e| matches!(e.landed, Landed::Merged(_)))
            }
            Preset::Idle => self.at.is_some_and(|at| now.saturating_sub(at) >= IDLE_MS),
            Preset::Clean => self.clean(),
            Preset::Changed => self.changed(),
        }
    }

    /// Whether Select all may take it: nothing in it is lost or stopped, or unknown.
    fn swept(&self) -> bool {
        self.blocked.is_none()
            && self.clean()
            && self.branch.is_some()
            && self.terminals.is_empty()
            && self.running == Some(false)
    }

    fn describe(&mut self) {
        let mut facts = vec![match &self.branch {
            Some(branch) => branch.clone(),
            None => "On no branch".into(),
        }];
        facts.extend(self.blocked.clone());
        match &self.evidence {
            None => facts.push("Checking…".into()),
            Some(Err(e)) => facts.push(format!("Couldn't check for changes: {e}")),
            Some(Ok(e)) => {
                facts.push(match &e.landed {
                    Landed::Merged(base) => format!("Merged into {base}"),
                    // By a squash, for example. Git may not see it.
                    _ if self.done => "Pull request merged".into(),
                    Landed::Unchanged(base) => format!("No commits beyond {base}"),
                    Landed::No(base) => format!("Not merged into {base}"),
                    Landed::Unknown => "Couldn't check whether it is merged".into(),
                });
                if e.changed > 0 {
                    facts.push(plural(e.changed, "uncommitted file", "uncommitted files"));
                }
                if e.untracked {
                    facts.push("Untracked files".into());
                }
                if !e.ignored.is_empty() {
                    let files = force_delete::names(&e.ignored);
                    facts.push(format!("Ignored files: {files}"));
                }
                if e.hidden > 0 {
                    let files = plural(e.hidden, "file", "files");
                    facts.push(format!("{files} Git was told not to check"));
                }
                if let Some(operation) = e.unfinished {
                    facts.push(format!("Unfinished {operation}"));
                }
                if e.submodules {
                    facts.push("Submodules not checked".into());
                } else if !e.local_work() && e.only_here == 0 {
                    facts.push("No changes".into());
                }
                if !e.made.is_empty() {
                    let folders = force_delete::names(&e.made);
                    facts.push(format!("Build output: {folders}"));
                }
                if e.only_here > 0 {
                    let commits = plural(e.only_here as usize, "commit", "commits");
                    facts.push(format!("{commits} found nowhere else"));
                }
            }
        }
        if !self.terminals.is_empty() {
            facts.push(plural(
                self.terminals.len(),
                "open terminal",
                "open terminals",
            ));
        }
        if self.running.is_none() {
            facts.push("Couldn't check for running agents".into());
        }
        self.facts = facts.join(" · ");
    }
}

struct Pick {
    rows: Vec<Row>,
    /// None once everything has been read.
    scan: Option<Reads<Found>>,
    /// The folders of the running sessions, or None when they could not be read.
    live: Option<Vec<(Uuid, PathBuf)>>,
    /// Why they could not.
    unsure: Option<String>,
    /// Projects whose worktrees could not be listed, and why.
    unread: Vec<String>,
    preset: Preset,
    query: String,
    order: Order,
    now: u64,
    /// Lists only these.
    only: Option<Only>,
    keep: Keep,
}

impl Pick {
    /// What stays chosen when the list is read again. A workspace that was not found, or not yet,
    /// can still come.
    fn ticked(&self) -> Keep {
        let mut keep = self.keep.clone();
        for row in &self.rows {
            let before = keep.remove(&row.path);
            if row.chosen {
                let clean = match &row.evidence {
                    Some(_) => row.clean(),
                    None => before.is_some_and(|(_, clean)| clean),
                };
                keep.insert(row.path.clone(), (row.branch.clone(), clean));
            }
        }
        keep
    }
}

#[derive(Default)]
pub(crate) struct Cleanup {
    open: bool,
    earlier: Option<earlier::Output>,
    inventory: Option<old_chats::View>,
    pick: Option<Pick>,
    confirm: Option<Confirm>,
    run: Option<Run>,
}

impl Cleanup {
    /// Whether a worktree is being deleted right now.
    pub(crate) fn deleting(&self) -> bool {
        self.earlier.as_ref().is_some_and(earlier::Output::busy)
            || self
                .run
                .as_ref()
                .is_some_and(|run| run.deleting().is_some())
    }

    /// Whether it goes by the worktrees as it has shown them.
    pub(crate) fn shows(&self) -> bool {
        self.open || self.deleting()
    }

    /// Shows in the list what became of the branch of the worktree that was at `path`. Without
    /// the list it comes back.
    pub(super) fn branch_ended(&mut self, path: PathBuf, branch: Branch) -> Option<Branch> {
        let Some(run) = &mut self.run else {
            return Some(branch);
        };
        run.branches.insert(path, branch);
        None
    }

    pub(super) fn stop_script(&self) {
        if let Some(run) = &self.run {
            run.watch.stop();
        }
    }

    /// Whether it is this one. Its files go one by one.
    pub(crate) fn deletes(&self, path: &Path) -> bool {
        let item = self.run.as_ref().and_then(Run::deleting);
        item.is_some_and(|item| item.path == path)
    }

    pub(super) fn finish(&self) -> Option<PathBuf> {
        self.run.as_ref()?.finish()
    }

    /// Whether the list to choose from is open.
    pub(super) fn picks(&self) -> bool {
        self.pick.is_some()
    }

    /// The saved output of terminals that was confirmed to go with each workspace that goes.
    pub(super) fn records(&self) -> records::Found {
        let run = self.run.as_ref();
        run.map_or_else(Vec::new, |run| run.records.clone())
    }

    /// The titles chosen in the list and how many it has, once all was read.
    #[cfg(test)]
    pub(super) fn reviewed(&self) -> Option<(Vec<String>, usize)> {
        let pick = self.pick.as_ref().filter(|pick| pick.scan.is_none())?;
        let chosen = pick.rows.iter().filter(|row| row.chosen);
        let mut titles: Vec<_> = chosen.map(|row| row.title.clone()).collect();
        titles.sort();
        Some((titles, pick.rows.len()))
    }

    fn close(&mut self) {
        *self = Self {
            run: self.run.take(),
            ..Default::default()
        };
    }
}

/// What a click in the dialog asks for.
enum Asked {
    ShowChats,
    BackChats,
    ShowOutput,
    BackOutput,
    DeleteOutput,
    Close,
    Refresh,
    Confirm,
    Back,
    Delete,
    Stop,
    /// Whether to delete the branch of the worktree that was here, too.
    Branch(PathBuf),
    Done,
}

impl Desktop {
    /// Opens the review, or the run that is going on or was not looked at yet.
    pub(crate) fn open_cleanup(&mut self, ctx: &egui::Context) {
        self.review_cleanup(ctx, None);
    }

    /// The same for the workspaces picked in the sidebar, which are chosen in it.
    pub(super) fn open_cleanup_of(&mut self, ctx: &egui::Context, only: Only) {
        self.review_cleanup(ctx, Some(only));
    }

    fn review_cleanup(&mut self, ctx: &egui::Context, only: Option<Only>) {
        crate::toast::dismiss(ctx, NOTICE);
        self.cleanup.close();
        self.cleanup.open = true;
        if self.cleanup.run.is_none() {
            self.scan_cleanup(ctx, only);
        }
    }

    fn scan_cleanup(&mut self, ctx: &egui::Context, only: Option<Only>) {
        let (preset, query, order, only, keep) = match self.cleanup.pick.take() {
            Some(before) => {
                let keep = before.ticked();
                (before.preset, before.query, before.order, before.only, keep)
            }
            None => {
                let picked = only.iter().flatten();
                let keep = picked.map(|(path, branch)| (path.clone(), (branch.clone(), false)));
                let keep = keep.collect();
                (Preset::All, String::new(), Order::Oldest, only, keep)
            }
        };
        let silent = |p: &Project| self.readings.silent(&p.path).map(|_| p.path.clone());
        let silent = self.projects.iter().filter_map(silent).collect();
        self.cleanup.pick = Some(Pick {
            rows: vec![],
            scan: Some(scan::start(
                ctx,
                self.store.clone(),
                self.sessions.clone(),
                self.projects.clone(),
                silent,
                only.clone(),
            )),
            live: None,
            unsure: None,
            unread: vec![],
            preset,
            query,
            order,
            now: now_ms(),
            only,
            keep,
        });
    }

    pub(crate) fn cleanup_frame(&mut self, ctx: &egui::Context) {
        if crate::toast::acted(ctx, NOTICE) {
            self.open_cleanup(ctx);
        }
        if self.step_cleanup(ctx) && !self.cleanup.open {
            self.cleanup_notice(ctx, false);
        }
        if !self.cleanup.open {
            return;
        }
        self.take_scan();
        if let Some(confirm) = &mut self.cleanup.confirm {
            confirm.poll();
        }
        match self.cleanup_dialog(ctx) {
            None => (),
            Some(Asked::Close) => {
                self.cleanup.close();
                self.cleanup_notice(ctx, true);
            }
            Some(Asked::Done) => self.cleanup = Cleanup::default(),
            Some(Asked::Branch(path)) => self.ask_about_branch(path),
            Some(Asked::Refresh) => self.scan_cleanup(ctx, None),
            Some(Asked::ShowChats) => {
                self.cleanup.inventory = Some(old_chats::View::read(ctx, self));
            }
            Some(Asked::BackChats) => self.cleanup.inventory = None,
            Some(Asked::ShowOutput) => {
                self.cleanup.earlier = Some(earlier::Output::read(ctx, self))
            }
            Some(Asked::BackOutput)
                if self
                    .cleanup
                    .earlier
                    .as_mut()
                    .is_some_and(earlier::Output::back) =>
            {
                self.cleanup.earlier = None;
            }
            Some(Asked::BackOutput) => (),
            Some(Asked::DeleteOutput) => {
                let owners = self.terminal_owners();
                if let Some(output) = &mut self.cleanup.earlier {
                    output.delete(ctx, self.sessions.clone(), owners);
                }
            }
            Some(Asked::Confirm) => {
                let rows = self.cleanup.pick.iter().flat_map(|pick| &pick.rows);
                let chosen = rows.filter(|row| row.chosen).map(|row| Chosen {
                    project: row.project.clone(),
                    path: row.path.clone(),
                    title: row.title.clone(),
                    terminals: self.held_in(&row.path).terminals,
                    state: (),
                });
                let chosen = chosen.collect();
                self.cleanup.confirm = Some(Confirm::start(ctx, self, chosen));
            }
            Some(Asked::Back) => self.cleanup.confirm = None,
            Some(Asked::Delete) => {
                self.cleanup.pick = None;
                let scripts = self.cleanup.confirm.iter().flat_map(|c| &c.scripts);
                for (project, script) in scripts {
                    if let Ok(script) = script {
                        script.remember(&mut self.settings, project);
                    }
                }
                self.cleanup.run = self.cleanup.confirm.take().map(Run::new);
                ctx.request_repaint();
            }
            Some(Asked::Stop) => {
                if let Some(run) = &mut self.cleanup.run {
                    run.stop();
                }
            }
        }
    }

    /// Says how a run goes on, or ended, while its dialog is closed. Only `first` brings back
    /// a notice that was closed, and so does the end.
    fn cleanup_notice(&mut self, ctx: &egui::Context, first: bool) {
        let Some(run) = &self.cleanup.run else {
            return;
        };
        let (counts, total) = (run.counts(), run.items.len());
        let (title, detail, action) = if !run.finished() {
            if !first && !crate::toast::showing(ctx, NOTICE) {
                return;
            }
            let done = counts.deleted + counts.kept + counts.partly;
            let title = format!("Deleting workspaces ({done}/{total})");
            (title, String::new(), "Show")
        } else {
            (finished(run), remarks(run).join(" "), "Review")
        };
        crate::toast::action(ctx, title, detail, action, NOTICE, f64::INFINITY);
    }

    fn take_scan(&mut self) {
        let Some(mut pick) = self.cleanup.pick.take() else {
            return;
        };
        let (found, ended) = match &pick.scan {
            Some(scan) => scan.take(),
            None => (vec![], false),
        };
        for found in found {
            match found {
                Found::Sessions(Ok(live)) => pick.live = Some(live),
                Found::Sessions(Err(why)) => pick.unsure = Some(why),
                Found::Project(project, Err(e)) => {
                    pick.unread.push(format!("{}: {e}", project.name));
                }
                Found::Project(project, Ok(listed)) => {
                    for listed in listed {
                        let row = self.cleanup_row(&pick, &project, listed);
                        pick.rows.push(row);
                    }
                    // Oldest first. What is not known goes last.
                    pick.rows.sort_by_key(|row| row.at.unwrap_or(u64::MAX));
                }
                Found::Evidence(path, evidence, inside) => {
                    let Some(row) = pick.rows.iter_mut().find(|row| row.path == path) else {
                        continue;
                    };
                    if let Ok(evidence) = &evidence {
                        // Another branch there now is not what was chosen.
                        row.chosen &= row.branch == evidence.branch;
                        row.branch.clone_from(&evidence.branch);
                        if evidence.locked {
                            row.blocked.get_or_insert("Locked".into());
                        }
                    }
                    if let Some(inside) = inside {
                        let name = inside.file_name().unwrap_or_default().display();
                        row.blocked
                            .get_or_insert(format!("Contains another checkout, {name}"));
                    }
                    row.chosen &= row.blocked.is_none();
                    row.evidence = Some(evidence.map_err(|e| e.to_string()));
                    // Nor is one that could be let go then, and holds something now.
                    let clean = pick.keep.get(&path).is_some_and(|(_, clean)| *clean);
                    row.chosen &= !clean || row.clean();
                    row.describe();
                }
                Found::Size(path, size) => {
                    if let Some(row) = pick.rows.iter_mut().find(|row| row.path == path) {
                        row.size = Some(size.map_err(|e| e.to_string()));
                    }
                }
            }
        }
        if ended {
            pick.scan = None;
            for row in &mut pick.rows {
                row.size
                    .get_or_insert_with(|| Err("the check stopped unexpectedly".into()));
            }
            for row in pick.rows.iter_mut().filter(|row| row.evidence.is_none()) {
                row.evidence = Some(Err("the check stopped unexpectedly".into()));
                row.describe();
            }
        }
        // GitHub can answer after the checks, and for this commit only.
        for row in &mut pick.rows {
            let Some(Ok(evidence)) = &row.evidence else {
                continue;
            };
            let link = self.listed(&row.project).1.get(&row.path);
            let listing = self.listings.get(&row.project.path);
            let done = ReviewGroup::of(
                (evidence.branch.as_deref(), Some(&evidence.head)),
                listing,
                link.and_then(|meta| meta.pull.as_ref()),
            ) == ReviewGroup::Done
                // A linked one puts the card there whatever was committed after it.
                && listing.is_some_and(|row| row.pulls.merged(&evidence.head));
            if std::mem::replace(&mut row.done, done) != done {
                row.describe();
            }
        }
        self.cleanup.pick = Some(pick);
    }

    fn cleanup_row(&self, pick: &Pick, project: &Project, listed: scan::Listed) -> Row {
        let scan::Listed {
            workspace,
            metadata,
            moved,
        } = listed;
        let title = card_title(&workspace, Some(&metadata)).to_owned();
        let terminals = self.held_in(&workspace.path).terminals;
        let running = pick.live.as_ref().map(|live| {
            live.iter()
                .any(|(id, cwd)| cwd.starts_with(&workspace.path) && !terminals.contains(id))
        });
        let blocked = if self.workspace.as_ref() == Some(&workspace.path) {
            Some("Open now")
        } else if metadata.pinned {
            Some("Pinned")
        } else if running == Some(true) {
            Some("An agent or terminal is running in it")
        } else if self.unsaved_files.left_in(&workspace.path).next().is_some() {
            Some("It has unsaved edits")
        } else {
            None
        };
        let kept = pick.keep.get(&workspace.path);
        let picked = kept.is_some_and(|(branch, _)| *branch == workspace.branch);
        let branch = workspace.branch;
        let names = [&title, &project.name, branch.as_ref().unwrap_or(&title)];
        let mut row = Row {
            search: names.map(|name| name.to_lowercase()).join("\n"),
            at: self.last_activity(&workspace.path).max(moved),
            project: project.clone(),
            path: workspace.path,
            title,
            branch,
            terminals,
            running,
            chosen: picked && blocked.is_none(),
            blocked: blocked.map(str::to_owned),
            evidence: None,
            done: false,
            size: None,
            facts: String::new(),
        };
        row.describe();
        row
    }

    fn cleanup_dialog(&mut self, ctx: &egui::Context) -> Option<Asked> {
        let screen = ctx.screen_rect();
        let mut asked = None;
        let modal = egui::Modal::new("review-workspaces".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((screen.width() - 88.0).clamp(280.0, 640.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                // What the fixed parts leave of Orca's 720 points.
                let height = (screen.height() * 0.9).min(720.0) - 40.0;
                asked = if let Some(view) = &mut self.cleanup.inventory {
                    view.show(ui, height)
                } else if let Some(output) = &mut self.cleanup.earlier {
                    output.show(ui, height)
                } else if let Some(run) = &self.cleanup.run {
                    run_step(ui, run, height)
                } else if let Some(confirm) = &mut self.cleanup.confirm {
                    confirm_step(ui, confirm, height)
                } else if let Some(pick) = &mut self.cleanup.pick {
                    pick_step(ui, pick, height)
                } else {
                    Some(Asked::Close)
                };
            });
        if asked.is_none() && modal.should_close() {
            if self.cleanup.inventory.is_some() {
                return Some(Asked::BackChats);
            }
            if self.cleanup.earlier.is_some() {
                return Some(Asked::BackOutput);
            }
            asked = Some(match (&self.cleanup.run, &self.cleanup.confirm) {
                (Some(run), _) if run.finished() => Asked::Done,
                (None, Some(_)) => Asked::Back,
                _ => Asked::Close,
            });
        }
        asked
    }
}

fn quiet(ui: &mut Ui, text: impl Into<String>) {
    let p = theme::palette(ui.ctx());
    ui.label(RichText::new(text).size(12.0).color(p.muted_foreground));
}

fn footer(ui: &mut Ui, left: String, buttons: impl FnOnce(&mut Ui)) {
    egui::Sides::new()
        .shrink_left()
        .truncate()
        .show(ui, |ui| quiet(ui, left), buttons);
}

fn age(at: Option<u64>, now: u64) -> String {
    at.map_or_else(
        || "Activity unknown".into(),
        |at| crate::blame::ago((now.saturating_sub(at) / 1000) as i64),
    )
}

/// Rounded up, for a size that is said to be the most there is.
fn amount(bytes: u64) -> String {
    megabytes(bytes.next_multiple_of(1 << 20))
}

/// What deleting the chosen ones gives back, as far as it is known.
fn reclaimable<'a>(chosen: impl Iterator<Item = &'a Row>) -> String {
    let (mut bytes, mut waiting, mut unknown) = (0, false, false);
    for row in chosen {
        match &row.size {
            Some(Ok(size)) => {
                bytes += size.bytes;
                unknown |= size.partial;
            }
            Some(Err(_)) => unknown = true,
            None => waiting = true,
        }
    }
    if waiting && bytes == 0 {
        return "size pending".into();
    }
    let bytes = amount(bytes);
    if waiting {
        format!("{bytes} reclaimable so far")
    } else if unknown {
        format!("{bytes} reclaimable, not all could be measured")
    } else {
        format!("up to {bytes} reclaimable")
    }
}

fn pick_step(ui: &mut Ui, pick: &mut Pick, height: f32) -> Option<Asked> {
    let top = ui.cursor().top();
    let p = theme::palette(ui.ctx());
    let mut asked = None;
    egui::Sides::new().show(
        ui,
        |ui| ui.heading("Review workspaces"),
        |ui| {
            if controls::small_icon_button(ui, Icon::Close, "Close").clicked() {
                asked = Some(Asked::Close);
            }
            if controls::small_icon_button(ui, Icon::Refresh, "Refresh").clicked() {
                asked = Some(Asked::Refresh);
            }
        },
    );
    if pick.only.is_none() && ui.link("Check saved personal chats…").clicked() {
        asked = Some(Asked::ShowChats);
    }
    if pick.only.is_none()
        && ui
            .link("Review saved output from missing workspaces…")
            .clicked()
    {
        asked = Some(Asked::ShowOutput);
    }
    let query = pick.query.trim().to_lowercase();
    let found: Vec<usize> = (0..pick.rows.len())
        .filter(|at| pick.rows[*at].search.contains(&query))
        .collect();
    let now = pick.now;
    let labels = PRESETS.map(|(preset, label)| {
        let rows = found.iter().filter(|at| pick.rows[**at].is(preset, now));
        (preset, format!("{label} {}", rows.count()))
    });
    let options = labels.each_ref().map(|(preset, label)| (*preset, &**label));
    if let Some(preset) = controls::segmented(ui, pick.preset, &options) {
        pick.preset = preset;
    }
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let chooser = egui::ComboBox::from_id_salt("cleanup-sort")
                .selected_text(
                    ORDERS
                        .iter()
                        .find(|(order, _)| *order == pick.order)
                        .map_or("", |(_, label)| label),
                )
                .show_ui(ui, |ui| {
                    for (order, label) in ORDERS {
                        ui.selectable_value(&mut pick.order, order, label);
                    }
                });
            controls::name(&chooser.response, "Sort by");
            ui.add(
                egui::TextEdit::singleline(&mut pick.query)
                    .hint_text("Search workspaces")
                    .desired_width(f32::INFINITY),
            );
        });
    });
    let mut shown: Vec<usize> = found
        .into_iter()
        .filter(|at| pick.rows[*at].is(pick.preset, now))
        .collect();
    match pick.order {
        Order::Oldest => (),
        // What is not known goes last.
        Order::Newest => shown.sort_by_key(|at| std::cmp::Reverse(pick.rows[*at].at)),
        Order::Largest => shown.sort_by_key(|at| {
            let size = pick.rows[*at].size.as_ref().and_then(|s| s.as_ref().ok());
            std::cmp::Reverse(size.map(|size| size.bytes))
        }),
    }
    let swept: Vec<usize> = shown
        .iter()
        .copied()
        .filter(|at| pick.rows[*at].swept())
        .collect();
    let any = shown.iter().any(|at| pick.rows[*at].chosen);
    let mut all = !swept.is_empty() && swept.iter().all(|at| pick.rows[*at].chosen);
    ui.horizontal(|ui| {
        let label = format!("Select all {} with nothing to lose", swept.len());
        let some = any && !all;
        let select = egui::Checkbox::new(&mut all, label).indeterminate(some);
        if ui
            .add_enabled(any || !swept.is_empty(), select)
            .on_hover_text(
                "Workspaces with changes, files of yours that Git ignores, open terminals or something unknown are only selected one by one. Build output, such as node_modules, counts as nothing to lose with every file in it.",
            )
            .changed()
        {
            // With nothing left to add, it clears what is shown.
            let add = swept.iter().any(|at| !pick.rows[*at].chosen);
            for at in if add { &swept } else { &shown } {
                pick.rows[*at].chosen = add;
            }
        }
        if pick.scan.is_some() {
            let total = pick.rows.len();
            let read = pick.rows.iter().filter(|r| r.evidence.is_some()).count();
            ui.add(crate::motion::Spinner::new().size(12.0));
            quiet(
                ui,
                if read == total && total > 0 {
                    let read = pick.rows.iter().filter(|r| r.size.is_some()).count();
                    format!("Measuring sizes ({read}/{total})")
                } else {
                    format!("Checking workspaces ({read}/{total})")
                },
            );
        }
    });
    if let Some(first) = pick.unread.first() {
        let more = match pick.unread.len() - 1 {
            0 => String::new(),
            n => format!(" (+{n} more)"),
        };
        ui.colored_label(
            p.status_warning,
            format!("Could not check {first}{more}. Some workspaces may be missing. Refresh to try again."),
        );
    }
    if let Some(why) = &pick.unsure {
        ui.colored_label(
            p.status_warning,
            format!("No workspace can be deleted now: {why}."),
        );
    }
    let left = (height - (ui.cursor().top() - top) - 62.0).max(ROW);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .max_height(left)
        .min_scrolled_height(left)
        .show_rows(ui, ROW, shown.len().max(1), |ui, range| {
            if shown.is_empty() {
                let text = match (&pick.scan, pick.rows.is_empty()) {
                    (Some(_), true) => "Scanning workspaces…",
                    (None, true) => "No workspaces found.",
                    _ => "No workspaces match these filters.",
                };
                controls::empty_state(ui, text);
                return;
            }
            for at in &shown[range.start..range.end.min(shown.len())] {
                pick_row(ui, &mut pick.rows[*at], now);
            }
        });
    let blocked = pick.rows.iter().filter(|r| r.blocked.is_some()).count();
    let mut note = format!("{blocked} can't be deleted");
    let listed = pick.scan.is_none() || pick.rows.iter().any(|row| row.evidence.is_some());
    if let Some(only) = pick.only.as_ref().filter(|_| listed)
        && only.len() > pick.rows.len()
    {
        note += &format!(" · {} not found any more", only.len() - pick.rows.len());
    }
    quiet(ui, note);
    let chosen = pick.rows.iter().filter(|row| row.chosen);
    let freed = reclaimable(chosen.clone());
    let changed = chosen.clone().filter(|row| row.changed()).count();
    let count = chosen.count();
    let mut left = format!("{count} selected");
    if changed > 0 {
        left += &format!(" · {changed} with changes");
    }
    if count > 0 {
        left += &format!(" · {freed}");
    }
    footer(ui, left, |ui| {
        if controls::destructive_button(ui, count > 0, &format!("Delete {count}…")).clicked() {
            asked = Some(Asked::Confirm);
        }
        if controls::ghost_button(ui, true, "Cancel").clicked() {
            asked = Some(Asked::Close);
        }
    });
    asked
}

fn pick_row(ui: &mut Ui, row: &mut Row, now: u64) {
    let p = theme::palette(ui.ctx());
    let size = vec2(ui.available_width(), ROW);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let (top, bottom) = rect.split_top_bottom_at_y(rect.top() + 23.0);
    let line = |rect| egui::UiBuilder::new().id_salt(&row.path).max_rect(rect);
    let (top, bottom) = (
        line(top),
        line(bottom).layout(Layout::left_to_right(Align::Min)),
    );
    let ui = &mut ui.new_child(egui::UiBuilder::new().id_salt(&row.path).max_rect(rect));
    let mut head = ui.new_child(top);
    egui::Sides::new().shrink_left().truncate().show(
        &mut head,
        |ui| {
            let name = RichText::new(&row.title).size(13.0);
            let tick = egui::Checkbox::new(&mut row.chosen, name);
            ui.add_enabled(row.blocked.is_none(), tick);
            quiet(ui, &row.project.name);
        },
        |ui| {
            quiet(ui, age(row.at, now));
            let (text, why) = match &row.size {
                None => ("Size pending".into(), "It is measured after the checks."),
                Some(Ok(size)) if size.partial => (
                    format!("at least {}", megabytes(size.bytes)),
                    "Some of it could not be read.",
                ),
                Some(Ok(size)) => (
                    amount(size.bytes),
                    "Deleting it frees up to this. Storage shared with files elsewhere stays in use.",
                ),
                Some(Err(why)) => ("Size unknown".into(), &**why),
            };
            let text = RichText::new(format!("{text} ·")).size(12.0);
            ui.label(text.color(p.muted_foreground)).on_hover_text(why);
        },
    );
    let ink = if row.blocked.is_none() && (row.changed() || matches!(row.evidence, Some(Err(_)))) {
        p.status_warning
    } else {
        p.muted_foreground
    };
    ui.scope_builder(bottom, |ui| {
        ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
        ui.add(Label::new(RichText::new(&row.facts).size(11.5).color(ink)).truncate())
            .on_hover_text(format!("{}\n{}", row.path.display(), row.facts));
    });
}

/// One worktree of the confirmation or the run, with its lines under it.
fn entry<S>(ui: &mut Ui, item: &Chosen<S>, status: &str, lines: impl FnOnce(&mut Ui)) {
    ui.push_id(&item.path, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::Sides::new().shrink_left().truncate().show(
            ui,
            |ui| {
                ui.label(RichText::new(&item.title).size(13.0))
                    .on_hover_text(item.path.display().to_string());
                quiet(ui, &item.project.name);
            },
            |ui| quiet(ui, status),
        );
        lines(ui);
        ui.add_space(6.0);
    });
}

fn confirm_step(ui: &mut Ui, confirm: &mut Confirm, height: f32) -> Option<Asked> {
    let p = theme::palette(ui.ctx());
    let mut asked = None;
    let count = confirm.count();
    let total = confirm.items.len();
    if confirm.ready() {
        let what = plural(count, "workspace", "workspaces");
        match confirm.branches() {
            0 => ui.heading(format!("Delete {what}?")),
            n => ui.heading(format!(
                "Delete {what} and {}?",
                plural(n, "branch", "branches")
            )),
        };
    } else {
        ui.horizontal(|ui| {
            ui.add(crate::motion::Spinner::new().size(14.0));
            ui.heading("Checking what would be lost…");
        });
        let read = confirm.items.iter().filter(|i| i.state.is_some()).count();
        quiet(ui, format!("{read} of {total} checked"));
    }
    let left = (height - 100.0).max(ROW * 2.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .max_height(left)
        .min_scrolled_height(left)
        .show(ui, |ui| {
            let ready = confirm.ready();
            let goes = |project: &Project| {
                let of = |item: &&Chosen<_>| item.project.path == project.path;
                let mut items = confirm.items.iter().filter(of);
                items.any(|item| matches!(item.state, Some(Ok(_))))
            };
            let scripts = confirm.scripts.iter_mut();
            for (project, script) in scripts.filter(|(p, _)| ready && goes(p)) {
                let title = format!("Archive script of {}", project.name);
                ui.push_id(&project.path, |ui| match script {
                    Ok(script) => script.show(ui, &title),
                    Err(why) => quiet(ui, format!("{title}: {why}")),
                });
                ui.add_space(6.0);
            }
            let part = |of: fn(&run::Planned) -> bool| {
                confirm.items.iter().filter(move |item| of(&item.state))
            };
            let losing = part(|s| matches!(s, Some(Ok(plan)) if !plan.lost.is_empty()));
            let output = part(
                |s| matches!(s, Some(Ok(plan)) if plan.lost.is_empty() && plan.loses_output()),
            );
            let safe = part(
                |s| matches!(s, Some(Ok(plan)) if plan.lost.is_empty() && !plan.loses_output()),
            );
            let refused = part(|s| matches!(s, Some(Err(_))));
            for (title, items) in [
                ("Removed for good", losing.collect::<Vec<_>>()),
                ("Only build or terminal output", output.collect()),
                ("Nothing local", safe.collect()),
                ("Can't be deleted", refused.collect()),
            ] {
                if items.is_empty() {
                    continue;
                }
                ui.strong(format!("{title} ({})", items.len()));
                for item in items {
                    entry(ui, item, "", |ui| match &item.state {
                        Some(Ok(plan)) => {
                            for line in &plan.lost {
                                let line = RichText::new(format!("•  {line}")).size(12.0);
                                ui.label(line.color(p.destructive));
                            }
                            if let Some(line) = &plan.made {
                                quiet(ui, line);
                            }
                            let own = std::iter::once(&plan.records);
                            if let Some(line) = records::named("its", own) {
                                quiet(ui, line);
                            }
                            let mut also = plan.also.get();
                            for line in &plan.stays[usize::from(also)..] {
                                quiet(ui, line);
                            }
                            if let Some(branch) = &plan.branch {
                                branch.show(ui, &mut also);
                                plan.also.set(also);
                            }
                        }
                        Some(Err(why)) => quiet(ui, why),
                        None => (),
                    });
                }
            }
        });
    footer(ui, String::new(), |ui| {
        let ready = confirm.ready() && count > 0;
        // Enter on the focused button is not a confirmation.
        if controls::destructive_button(ui, ready, "Delete permanently").clicked()
            && !ui.input(|i| i.key_pressed(Key::Enter))
        {
            asked = Some(Asked::Delete);
        }
        let back = controls::ghost_button(ui, true, "Back");
        // The keyboard comes from the button that opened this step.
        if !confirm.focused.replace(true) {
            back.request_focus();
        }
        if back.clicked() {
            asked = Some(Asked::Back);
        }
    });
    asked
}

fn to_run(ui: &mut Ui, command: &str) {
    ui.add(Label::new(RichText::new(command).monospace().size(12.0)).wrap());
    if ui.small_button("Copy command").clicked() {
        crate::toast::copy(ui.ctx(), command, "command");
    }
}

fn finished(run: &Run) -> String {
    let (deleted, total) = (run.counts().deleted, run.items.len());
    if deleted == total {
        plural(total, "workspace removed", "workspaces removed")
    } else {
        format!(
            "Deleted {deleted} of {}",
            plural(total, "workspace", "workspaces")
        )
    }
}

/// What the title of a finished run leaves out.
fn remarks(run: &Run) -> Vec<String> {
    let counts = run.counts();
    let mut lines = vec![];
    if counts.kept > 0 {
        lines.push(format!("{} kept.", counts.kept));
    }
    if counts.partly > 0 {
        lines.push(format!("{} partly deleted.", counts.partly));
    }
    if counts.loose > 0 {
        lines.push(format!(
            "{} had commits on no branch. The list says how to keep them.",
            counts.loose
        ));
    }
    lines
}

fn run_step(ui: &mut Ui, run: &Run, height: f32) -> Option<Asked> {
    let p = theme::palette(ui.ctx());
    let mut asked = None;
    let done = run.finished();
    let counts = run.counts();
    if done {
        ui.heading(finished(run));
        for line in remarks(run) {
            quiet(ui, line);
        }
    } else {
        let total = run.items.len();
        let settled = counts.deleted + counts.kept + counts.partly;
        let what = plural(total, "workspace", "workspaces");
        ui.heading(format!("Deleting {what}"));
        quiet(ui, format!("{} of {total} deleted", counts.deleted));
        ui.add(egui::ProgressBar::new(settled as f32 / total.max(1) as f32).desired_height(6.0));
    }
    // What needs a look comes first once it is over.
    let mut items: Vec<_> = run.items.iter().collect();
    if done {
        items.sort_by_key(|item| match &item.state {
            State::Partly(_) => 0,
            State::Kept(_) => 1,
            State::Deleted(Some(_)) => 2,
            _ => 3,
        });
    }
    let left = (height - 130.0).max(ROW * 2.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .max_height(left)
        .min_scrolled_height(left)
        .show(ui, |ui| {
            for item in items {
                let status = match &item.state {
                    State::Waiting(_) => "Waiting",
                    State::Deleting(..) => "Deleting…",
                    State::Deleted(_) => "Deleted",
                    State::Kept(_) => "Kept",
                    State::Partly(_) => "Partly deleted",
                };
                entry(ui, item, status, |ui| match &item.state {
                    State::Deleting(..) => {
                        run.watch.show(ui);
                    }
                    State::Kept(why) => quiet(ui, why),
                    State::Partly(why) => {
                        ui.label(RichText::new(why).size(12.0).color(p.destructive));
                    }
                    State::Deleted(Some(command)) => {
                        quiet(ui, "To keep its commits, run this in the repository:");
                        to_run(ui, command);
                    }
                    State::Deleted(None) => match run.branches.get(&item.path) {
                        Some(Branch::Kept(branch)) => {
                            let name = branch.name();
                            quiet(ui, format!("The branch {name} stays. {}", branch.why()));
                            if ui.small_button(format!("Delete branch {name}…")).clicked() {
                                asked = Some(Asked::Branch(item.path.clone()));
                            }
                        }
                        Some(Branch::Deleted(branch)) => {
                            let name = branch.name();
                            quiet(ui, format!("The branch {name} is deleted too."));
                            quiet(ui, "To get it back, run this in the repository:");
                            to_run(ui, &branch.back());
                        }
                        Some(Branch::Refused(why)) => quiet(ui, why),
                        None => (),
                    },
                    _ => (),
                });
            }
        });
    footer(ui, String::new(), |ui| {
        if done {
            if controls::primary_button(ui, true, "Done").clicked() {
                asked = Some(Asked::Done);
            }
            return;
        }
        if ui.button("Run in background").clicked() {
            asked = Some(Asked::Close);
        }
        let waiting = run
            .items
            .iter()
            .any(|item| matches!(item.state, State::Waiting(_)));
        if controls::ghost_button(ui, waiting, "Stop after this one").clicked() {
            asked = Some(Asked::Stop);
        }
    });
    asked
}

#[cfg(test)]
mod tests;
