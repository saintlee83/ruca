//! The commits of the checked-out branch, newest first, and the diff of one of them.

mod graph;
pub(crate) mod page;
pub(crate) use graph::{CommitDiff, Graph, Open, rows::matches};

use crate::controls::{self, RowFill};
use crate::diff::Stack;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Margin, pos2};
use ruca_workspace::comparison::history::{self, Details, Row, Scope};
use ruca_workspace::comparison::whole;
use std::path::{Path, PathBuf};

/// The commits listed; older ones are a terminal's `git log` away.
const LIMIT: usize = 200;

/// The width of one character of the graph's drawing: a lane takes two.
const LANE: f32 = 7.0;
/// The widest drawing given room: lanes beyond it run under the text.
const LANES: usize = 40;

/// Orca's commit actions in the Git Graph.
enum GraphAction {
    Checkout(String),
    Branch(String, String),
    CherryPick(String),
    Revert(String),
}

impl GraphAction {
    fn start(self, worktree: &Path, ctx: &egui::Context) -> Job<String> {
        use ruca_workspace::index::{BranchAction, change_branch};
        let path = worktree.to_owned();
        Job::start(ctx, move || match self {
            GraphAction::Checkout(commit) => {
                change_branch(&path, BranchAction::Detach { commit: &commit })
                    .map(|_| format!("Checked out {}.", &commit[..commit.len().min(8)]))
            }
            GraphAction::Branch(name, commit) => {
                change_branch(
                    &path,
                    BranchAction::CreateAndSwitch {
                        name: &name,
                        start: &commit,
                    },
                )?;
                Ok(format!("Created {name}."))
            }
            GraphAction::CherryPick(commit) => {
                change_branch(&path, BranchAction::CherryPick { commit: &commit })
                    .map(|_| format!("Cherry-picked {}.", &commit[..commit.len().min(8)]))
            }
            GraphAction::Revert(commit) => {
                change_branch(&path, BranchAction::Revert { commit: &commit })
                    .map(|_| format!("Reverted {}.", &commit[..commit.len().min(8)]))
            }
        })
    }
}

/// Paints one line of the graph's drawing from `left`, with the lines above and below it to
/// tell whether a lane reaches the commit or leaves it.
fn lanes(painter: &egui::Painter, left: f32, rect: egui::Rect, [above, line, below]: [&str; 3]) {
    let p = theme::palette(painter.ctx());
    let stroke = egui::Stroke::new(1.5_f32, p.muted_foreground);
    let (top, middle, bottom) = (rect.top(), rect.center().y, rect.bottom());
    let sign = |row: &str, column: Option<usize>| {
        let sign = column.and_then(|column| row.as_bytes().get(column));
        sign.copied().unwrap_or(b' ')
    };
    for (column, drawn) in line.bytes().enumerate() {
        let here = left + (column as f32 + 0.5) * LANE;
        let (before, after) = (here - LANE, here + LANE);
        let (left, right) = (column.checked_sub(1), Some(column + 1));
        let join = |from, to| {
            painter.line_segment([from, to], stroke);
        };
        match drawn {
            b'|' => join(pos2(here, top), pos2(here, bottom)),
            // A slanted lane runs between the middles of its two neighbours.
            b'/' => join(pos2(before, bottom), pos2(after, top)),
            b'\\' => join(pos2(before, top), pos2(after, bottom)),
            b'_' => join(pos2(before, bottom), pos2(after, bottom)),
            b'-' | b'.' => join(pos2(before, middle), pos2(after, middle)),
            b'*' => {
                let up = matches!(sign(above, Some(column)), b'|' | b'*')
                    || sign(above, left) == b'\\'
                    || sign(above, right) == b'/';
                let down = matches!(sign(below, Some(column)), b'|' | b'*')
                    || sign(below, left) == b'/'
                    || sign(below, right) == b'\\';
                if up {
                    join(pos2(here, top), pos2(here, middle));
                }
                if down {
                    join(pos2(here, middle), pos2(here, bottom));
                }
                painter.circle_filled(pos2(here, middle), 3.5, p.link);
            }
            _ => {}
        }
    }
}

struct Patch {
    commit: Box<Details>,
    stack: Stack,
}

enum Reply {
    List(Vec<Row>),
    Diff(Box<Details>, whole::List),
}

pub(super) struct History {
    pub path: PathBuf,
    /// Every branch as a graph, instead of the checked-out one as a list.
    // shortcut: the choice lasts as long as the view, keep it in the settings if that annoys.
    graph: bool,
    rows: Vec<Row>,
    patch: Option<Patch>,
    pending: Option<Job<Reply>>,
    error: Option<String>,
    /// Orca's Explain changes, asked from a commit's menu.
    explain: Option<String>,
    /// Orca's Git Graph tab: the commits filtered, a commit action under way, what the last
    /// one said, and the branch being named for Create branch here.
    filter: String,
    action: Option<Job<String>>,
    notice: Option<Result<String, String>>,
    naming: Option<(String, String)>,
}

impl History {
    /// The history open on one commit's changes.
    pub fn open_at(path: &Path, commit: &str, ctx: &egui::Context) -> Self {
        let mut pane = Self::open(path, ctx);
        pane.load(Some(commit.to_owned()), ctx);
        pane
    }

    pub fn open(path: &Path, ctx: &egui::Context) -> Self {
        let mut pane = Self {
            path: path.to_owned(),
            graph: false,
            rows: vec![],
            patch: None,
            pending: None,
            error: None,
            explain: None,
            filter: String::new(),
            action: None,
            notice: None,
            naming: None,
        };
        pane.load(None, ctx);
        pane
    }

    fn act(&mut self, ctx: &egui::Context, action: GraphAction) {
        self.notice = None;
        self.action = Some(action.start(&self.path, ctx));
    }

    fn load(&mut self, commit: Option<String>, ctx: &egui::Context) {
        self.error = None;
        let path = self.path.clone();
        let graph = self.graph;
        self.pending = Some(Job::start(ctx, move || match commit {
            None if graph => {
                history::list(&path, &Scope::All, LIMIT).map(|page| Reply::List(page.rows))
            }
            None => history::recent(&path, LIMIT).map(Reply::List),
            Some(id) => {
                let commit = Box::new(history::metadata(&path, &id)?);
                whole::commit(&path, &id).map(|list| Reply::Diff(commit, list))
            }
        }));
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Reads the open commit again, or the list when none is open.
    pub fn reload(&mut self, ctx: &egui::Context) {
        self.load(self.patch.as_ref().map(|p| p.commit.id.clone()), ctx);
    }

    pub fn show(&mut self, ui: &mut egui::Ui, split: bool) {
        let p = theme::palette(ui.ctx());
        if let Some(job) = &self.pending {
            let Some(reply) = job.poll() else {
                ui.add_space(24.0);
                ui.vertical_centered(crate::motion::spinner);
                return;
            };
            self.pending = None;
            match reply {
                Ok(Reply::List(rows)) => self.rows = rows,
                Ok(Reply::Diff(commit, list)) => {
                    let mut stack = Stack::new(&self.path, list);
                    if let Some(old) = self.patch.take() {
                        stack.follow(old.stack);
                    }
                    self.patch = Some(Patch { commit, stack });
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(error) = &self.error {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        if let Some(Patch { commit, stack }) = &mut self.patch {
            let back = controls::toolbar(ui, p.card, |ui| {
                let back = controls::ghost_button(ui, true, "History").clicked();
                let short = &commit.id[..commit.id.len().min(10)];
                ui.label(egui::RichText::new(short).monospace())
                    .on_hover_text(&commit.id);
                back
            });
            if back {
                self.patch = None;
                // Opened on a commit, the history has yet to read its list.
                if self.rows.is_empty() {
                    self.load(None, ui.ctx());
                }
                return;
            }
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 4))
                .show(ui, |ui| {
                    let date = commit.date.replace('T', " ");
                    ui.weak(format!("{} <{}>  {date}", commit.author, commit.email));
                    egui::ScrollArea::vertical()
                        .id_salt(("message", &commit.id))
                        .max_height(120.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(commit.message.as_str()).wrap())
                        });
                });
            if stack.is_empty() {
                controls::empty_state(ui, "No files changed.");
            }
            stack.split = split;
            let front = crate::find::in_front(ui.ctx());
            ui.push_id(&commit.id, |ui| stack.show(ui, front));
            return;
        }
        if let Some(result) = self.action.as_ref().and_then(Job::poll) {
            self.action = None;
            self.notice = Some(result.map_err(|e| e.to_string()));
            self.load(None, ui.ctx());
        }
        let label = "Graph of every branch";
        let changed = controls::toolbar(ui, p.card, |ui| {
            let changed = ui.checkbox(&mut self.graph, label).changed();
            // Orca's Filter commits.
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter commits")
                    .desired_width(200.0),
            );
            crate::find::page_field(&field, &self.filter);
            if self.action.is_some() {
                crate::motion::spinner(ui);
            }
            changed
        });
        if changed {
            self.load(None, ui.ctx());
            return;
        }
        match &self.notice {
            Some(Ok(said)) => crate::review::notice(ui, said),
            Some(Err(error)) => {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(12, 4))
                    .show(ui, |ui| ui.colored_label(p.destructive, error));
            }
            None => {}
        }
        // Orca's Create branch here: the name, then Create.
        let mut create = None;
        if let Some((commit, name)) = &mut self.naming {
            controls::toolbar(ui, p.card, |ui| {
                ui.label(format!("New branch at {}", &commit[..commit.len().min(8)]));
                ui.add(
                    egui::TextEdit::singleline(name)
                        .hint_text("Branch name")
                        .desired_width(180.0),
                );
                if controls::ghost_button(ui, !name.trim().is_empty(), "Create").clicked() {
                    create = Some(GraphAction::Branch(name.trim().to_owned(), commit.clone()));
                }
                if controls::ghost_button(ui, true, "Cancel").clicked() {
                    create = Some(GraphAction::Checkout(String::new()));
                }
            });
        }
        if let Some(action) = create {
            self.naming = None;
            if !matches!(&action, GraphAction::Checkout(c) if c.is_empty()) {
                self.act(ui.ctx(), action);
            }
        }
        if self.rows.is_empty() && self.error.is_none() {
            controls::empty_state(ui, "No commits yet.");
        }
        let drawn = self.rows.iter().map(|row| row.lanes.len()).max();
        let drawn = drawn.unwrap_or(0).min(LANES) as f32 * LANE;
        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        };
        let mut selection = None;
        let mut explain = None;
        let (mut acted, mut naming) = (None, None);
        let wanted = self.filter.trim().to_lowercase();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        // The graph's lanes run from row to row without a gap.
                        let (gap, height) = if self.graph { (0.0, 24.0) } else { (1.0, 28.0) };
                        ui.spacing_mut().item_spacing.y = gap;
                        let line = |index: usize| self.rows.get(index).map_or("", |row| &row.lanes);
                        for (index, row) in self.rows.iter().enumerate() {
                            // Filtered, only the commits that match are listed, lanes left out.
                            if !wanted.is_empty() && !matches(row, &wanted) {
                                continue;
                            }
                            let around = [line(index.wrapping_sub(1)), &row.lanes, line(index + 1)];
                            if row.id.is_empty() {
                                // A line that only joins lanes needs half the room.
                                let size = egui::vec2(ui.available_width(), height / 2.0);
                                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                lanes(ui.painter(), rect.left() + 10.0, rect, around);
                                continue;
                            }
                            let short = &row.id[..row.id.len().min(8)];
                            let day = row.date.get(..10).unwrap_or(&row.date);
                            let label = format!("{short} {} {}", row.author, row.subject);
                            let (rect, response) =
                                controls::row(ui, height, false, true, fill, &label);
                            lanes(ui.painter(), rect.left() + 10.0, rect, around);
                            let middle = rect.center().y;
                            let mut x = rect.left() + 10.0 + drawn;
                            for (text, font, color) in [
                                (short, theme::mono(12.0), p.link),
                                (day, theme::mono(12.0), p.muted_foreground),
                                (row.refs.as_str(), theme::sans(12.0), p.git_added),
                                (row.author.as_str(), theme::sans(13.0), p.muted_foreground),
                                (row.subject.as_str(), theme::sans(13.0), p.foreground),
                            ] {
                                if text.is_empty() {
                                    continue;
                                }
                                let width = rect.right() - x - 10.0;
                                x += controls::text(ui, pos2(x, middle), width, text, font, color)
                                    + 12.0;
                            }
                            if response.clicked() {
                                selection = Some(row.id.clone());
                            }
                            // Orca's commit menu.
                            response.context_menu(|ui| {
                                page::menu_item(ui, &self.path, &row.id);
                                if ui.button("Copy commit hash").clicked() {
                                    ui.ctx().copy_text(row.id.clone());
                                    ui.close();
                                }
                                if ui.button("Copy commit message").clicked() {
                                    ui.ctx().copy_text(row.subject.clone());
                                    ui.close();
                                }
                                ui.separator();
                                let busy = self.action.is_some();
                                for (label, make) in [
                                    (
                                        "Checkout",
                                        GraphAction::Checkout as fn(String) -> GraphAction,
                                    ),
                                    ("Cherry-pick", GraphAction::CherryPick),
                                    ("Revert", GraphAction::Revert),
                                ] {
                                    if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                                        acted = Some(make(row.id.clone()));
                                        ui.close();
                                    }
                                }
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Create branch here…"))
                                    .clicked()
                                {
                                    naming = Some((row.id.clone(), String::new()));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Explain changes").clicked() {
                                    explain =
                                        Some(crate::recipes::explain_commit(&row.id, &row.subject));
                                    ui.close();
                                }
                            });
                        }
                        let commits = self.rows.iter().filter(|row| !row.id.is_empty());
                        if commits.count() == LIMIT {
                            crate::review::notice(ui, "The last 200 commits.");
                        }
                    });
            });
        if selection.is_some() {
            self.load(selection, ui.ctx());
        }
        if explain.is_some() {
            self.explain = explain;
        }
        if let Some(action) = acted {
            self.act(ui.ctx(), action);
        }
        if naming.is_some() {
            self.naming = naming;
        }
    }

    /// The Explain changes prompt asked for since the last look.
    pub fn take_explain(&mut self) -> Option<String> {
        self.explain.take()
    }
}

#[cfg(test)]
mod picture_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use std::time::{Duration, Instant};

    fn git(path: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(path)
            .args(["-c", "user.name=Ada Lovelace"])
            .args(["-c", "user.email=ada@example.invalid"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    #[test]
    fn a_commit_s_menu_copies_its_message_and_opens_its_page_and_a_new_repository_has_none()
    -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path();
        git(path, &["init", "-q", "-b", "main"]);
        let origin = "git@github.com:ada/engine.git";
        git(path, &["remote", "add", "origin", origin]);
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 600.0))
            .build_ui_state(
                |ui, pane: &mut Option<History>| {
                    if let Some(pane) = pane {
                        pane.show(ui, false);
                    }
                    page::open_asked(ui.ctx());
                },
                None,
            );
        crate::configure_style(&h.ctx);
        for graph in [false, true] {
            read(&mut h, path, graph);
            h.get_by_label("No commits yet.");
        }
        std::fs::write(path.join("file"), "one\n")?;
        git(path, &["add", "."]);
        git(path, &["commit", "-qm", "Count the engine"]);
        for graph in [false, true] {
            read(&mut h, path, graph);
            h.get_by_label_contains("Ada Lovelace Count the engine")
                .click_secondary();
            h.run_steps(3);
            h.get_by_label("Copy commit message").click();
            h.step();
            let copied = h.output().platform_output.commands.iter().any(
                |c| matches!(c, egui::OutputCommand::CopyText(text) if text == "Count the engine"),
            );
            assert!(copied, "{:?}", h.output().platform_output.commands);
            h.run_steps(3);
            git(path, &["update-ref", "refs/remotes/origin/main", "main"]);
            h.get_by_label_contains("Ada Lovelace Count the engine")
                .click_secondary();
            h.run_steps(3);
            h.get_by_label("Open commit in browser").click();
            let id = &history::recent(path, 1)?[0].id;
            let page = format!("https://github.com/ada/engine/commit/{id}");
            page::tests::opens(&mut h, &page);
        }
        Ok(())
    }

    #[test]
    fn an_open_commit_says_who_made_it_and_why() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path();
        git(path, &["init", "-q", "-b", "main"]);
        std::fs::write(path.join("file"), "one\n")?;
        git(path, &["add", "."]);
        git(path, &["commit", "-qm", "Count\n\nIt was slow."]);
        let id = &history::recent(path, 1)?[0].id;
        let pane = History::open_at(path, id, &Default::default());
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 600.0))
            .build_ui_state(|ui, pane: &mut History| pane.show(ui, false), pane);
        crate::configure_style(&h.ctx);
        let until = Instant::now() + Duration::from_secs(30);
        while h.query_by_label_contains("+one").is_none() {
            assert!(Instant::now() < until, "still reading");
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        h.get_by_label("Count\n\nIt was slow.");
        h.get_by_label_contains("Ada Lovelace <ada@example.invalid>");
        Ok(())
    }

    #[test]
    fn the_search_of_a_commit_stays_when_it_is_read_again_and_has_no_keys_beside_the_front()
    -> std::io::Result<()> {
        use crate::find::{Ask, Place, ask, offer};
        let root = tempfile::tempdir()?;
        let path = root.path();
        git(path, &["init", "-q", "-b", "main"]);
        std::fs::write(path.join("file"), "one\n")?;
        git(path, &["add", "."]);
        git(path, &["commit", "-qm", "Count"]);
        let id = &history::recent(path, 1)?[0].id;
        let pane = History::open_at(path, id, &Default::default());
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 600.0))
            .build_ui_state(
                |ui, (pane, front): &mut (History, bool)| {
                    let ctx = ui.ctx().clone();
                    if *front {
                        offer(&ctx, Place::Front, || pane.show(ui, false));
                    } else {
                        pane.show(ui, false);
                    }
                },
                (pane, true),
            );
        crate::configure_style(&h.ctx);
        fn wait(h: &mut egui_kittest::Harness<'_, (History, bool)>, label: &str) {
            let until = Instant::now() + Duration::from_secs(30);
            while h.query_by_label_contains(label).is_none() {
                assert!(Instant::now() < until, "no {label}");
                std::thread::sleep(Duration::from_millis(5));
                h.step();
            }
            h.run_steps(3);
        }
        wait(&mut h, "+one");
        ask(&h.ctx, Place::Front, Ask::Open);
        h.run_steps(2);
        h.input_mut().events.push(egui::Event::Text("one".into()));
        wait(&mut h, "1 found");
        h.state_mut().1 = false;
        h.run_steps(3);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_label("1 found");
        assert_eq!(crate::diff::open_find(&h.ctx), None);

        let ctx = h.ctx.clone();
        h.state_mut().1 = true;
        h.state_mut().0.reload(&ctx);
        h.step();
        wait(&mut h, "1 found");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_label("Close find").is_none());
        Ok(())
    }

    #[test]
    fn a_branch_whose_switch_is_refused_is_not_made() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path();
        git(path, &["init", "-q", "-b", "main"]);
        for text in ["one\n", "two\n"] {
            std::fs::write(path.join("file"), text)?;
            git(path, &["add", "."]);
            git(path, &["commit", "-qm", text.trim()]);
        }
        let older = history::recent(path, 2)?.remove(1).id;
        std::fs::write(path.join("file"), "unsaved work\n")?;
        let make = || {
            let action = GraphAction::Branch("topic".into(), older.clone());
            let job = action.start(path, &Default::default());
            loop {
                if let Some(result) = job.poll() {
                    break result;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        make().unwrap_err();
        assert_eq!(
            std::fs::read_to_string(path.join("file"))?,
            "unsaved work\n"
        );
        // The name is still free for the next try.
        std::fs::write(path.join("file"), "two\n")?;
        assert_eq!(make()?, "Created topic.");
        // Git for Windows ends the lines its own way.
        assert_eq!(
            std::fs::read_to_string(path.join("file"))?.trim_end(),
            "one"
        );
        Ok(())
    }

    fn read(h: &mut egui_kittest::Harness<'_, Option<History>>, path: &Path, graph: bool) {
        let mut pane = History::open(path, &h.ctx);
        pane.graph = graph;
        pane.reload(&h.ctx);
        *h.state_mut() = Some(pane);
        let until = Instant::now() + Duration::from_secs(30);
        while h.state().as_ref().unwrap().busy() {
            assert!(Instant::now() < until, "still reading");
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        h.run_steps(2);
    }
}
