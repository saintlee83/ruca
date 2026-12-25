//! The commits of the checked-out branch, newest first, and the diff of one of them.

mod graph;
pub(crate) use graph::{CommitDiff, Graph, Open};

use crate::controls::{self, RowFill};
use crate::diff::DiffView;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Margin, pos2};
use ruca_workspace::Changes;
use ruca_workspace::index::{GitInspect, inspect_git};
use std::path::{Path, PathBuf};

/// The commits listed; older ones are a terminal's `git log` away.
const LIMIT: u16 = 200;

#[derive(Debug, Default, PartialEq)]
struct Commit {
    /// Empty on a line of the graph that only joins lanes.
    id: String,
    /// The author's day, as `2026-01-31`.
    day: String,
    /// The author's name followed by the subject: the log line does not mark where one ends.
    summary: String,
    /// The lanes `git log --graph` draws before the commit. The plain list has none.
    graph: String,
    /// The branches and tags that point at the commit, as the graph names them.
    refs: String,
}

/// The width of one character of the graph's drawing: a lane takes two.
const LANE: f32 = 7.0;
/// The widest drawing given room: lanes beyond it run under the text.
const LANES: usize = 40;

/// The commits of a plain log as the Commits section lists them: id, day and the rest.
pub(crate) fn log_lines(text: &str) -> Vec<(String, String, String)> {
    parse(text)
        .into_iter()
        .map(|c| (c.id, c.day, c.summary))
        .collect()
}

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
                    BranchAction::Create {
                        name: &name,
                        start: &commit,
                    },
                )?;
                // The branch is there now: said, or a second try would only find it taken.
                change_branch(&path, BranchAction::Switch { name: &name }).map_err(|e| {
                    std::io::Error::other(format!("Created {name}, but did not switch to it. {e}"))
                })?;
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

/// Reads the log lines `inspect_git` prints: commit, author date, author and subject.
fn parse(text: &str) -> Vec<Commit> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            let (id, date) = (parts.next()?, parts.next()?);
            Some(Commit {
                id: id.to_owned(),
                day: date.get(..10)?.to_owned(),
                summary: parts.next().unwrap_or_default().to_owned(),
                ..Default::default()
            })
        })
        .collect()
}

/// Reads the lines of `GitInspect::Graph`: the drawing, then the commit when the line has one.
fn parse_graph(text: &str) -> Vec<Commit> {
    text.lines()
        .map(|line| {
            let mut parts = line.splitn(4, '\t');
            let lead = parts.next().unwrap_or_default();
            let mut part = || parts.next().unwrap_or_default();
            let (date, refs, summary) = (part(), part(), part());
            // The commit is the last word before the first tab.
            let cut = match date {
                "" => lead.len(),
                _ => lead.rfind(' ').map_or(0, |space| space + 1),
            };
            Commit {
                id: lead[cut..].to_owned(),
                day: date.get(..10).unwrap_or_default().to_owned(),
                summary: summary.to_owned(),
                graph: lead[..cut].to_owned(),
                refs: refs.to_owned(),
            }
        })
        .collect()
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
    id: String,
    truncated: bool,
    view: DiffView,
}

enum Reply {
    List(Vec<Commit>),
    Diff(String, Changes),
}

pub(super) struct History {
    pub path: PathBuf,
    /// Every branch as a graph, instead of the checked-out one as a list.
    // shortcut: the choice lasts as long as the view, keep it in the settings if that annoys.
    graph: bool,
    rows: Vec<Commit>,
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
                let log = GitInspect::Graph { limit: LIMIT };
                inspect_git(&path, log).map(|log| Reply::List(parse_graph(&log.text)))
            }
            None => {
                let log = GitInspect::History {
                    limit: LIMIT,
                    skip: 0,
                    path: None,
                };
                inspect_git(&path, log).map(|log| Reply::List(parse(&log.text)))
            }
            Some(id) => {
                let show = GitInspect::CommitDiff {
                    commit: &id,
                    path: None,
                };
                inspect_git(&path, show).map(|diff| Reply::Diff(id.clone(), diff))
            }
        }));
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Reads the open commit again, or the list when none is open.
    pub fn reload(&mut self, ctx: &egui::Context) {
        self.load(self.patch.as_ref().map(|patch| patch.id.clone()), ctx);
    }

    pub fn show(&mut self, ui: &mut egui::Ui, split: bool) {
        let p = theme::palette(ui.ctx());
        if let Some(job) = &self.pending {
            let Some(reply) = job.poll() else {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.spinner());
                return;
            };
            self.pending = None;
            match reply {
                Ok(Reply::List(rows)) => self.rows = rows,
                Ok(Reply::Diff(id, patch)) => {
                    self.patch = Some(Patch {
                        id,
                        truncated: patch.truncated,
                        view: DiffView::new(patch.text),
                    });
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(error) = &self.error {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        if let Some(patch) = &mut self.patch {
            let back = controls::toolbar(ui, p.card, |ui| {
                let back = controls::ghost_button(ui, true, "History").clicked();
                ui.label(egui::RichText::new(&patch.id[..patch.id.len().min(10)]).monospace());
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
            if patch.truncated {
                crate::review::notice(ui, "Showing the first 256 KiB.");
            }
            patch.view.split = split;
            patch.view.show(ui);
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
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter commits")
                    .desired_width(200.0),
            );
            if self.action.is_some() {
                ui.spinner();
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
        let drawn = self.rows.iter().map(|row| row.graph.len()).max();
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
                        let line = |index: usize| self.rows.get(index).map_or("", |row| &row.graph);
                        for (index, row) in self.rows.iter().enumerate() {
                            // Filtered, only the commits that match are listed, lanes left out.
                            if !wanted.is_empty()
                                && (row.id.is_empty()
                                    || !(row.summary.to_lowercase().contains(&wanted)
                                        || row.id.starts_with(&wanted)
                                        || row.refs.to_lowercase().contains(&wanted)))
                            {
                                continue;
                            }
                            let around = [line(index.wrapping_sub(1)), &row.graph, line(index + 1)];
                            if row.id.is_empty() {
                                // A line that only joins lanes needs half the room.
                                let size = egui::vec2(ui.available_width(), height / 2.0);
                                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                lanes(ui.painter(), rect.left() + 10.0, rect, around);
                                continue;
                            }
                            let short = &row.id[..row.id.len().min(8)];
                            let label = format!("{short} {}", row.summary);
                            let (rect, response) =
                                controls::row(ui, height, false, true, fill, &label);
                            lanes(ui.painter(), rect.left() + 10.0, rect, around);
                            let middle = rect.center().y;
                            let mut x = rect.left() + 10.0 + drawn;
                            for (text, font, color) in [
                                (short, theme::mono(12.0), p.link),
                                (row.day.as_str(), theme::mono(12.0), p.muted_foreground),
                                (row.refs.as_str(), theme::sans(12.0), p.git_added),
                                (row.summary.as_str(), theme::sans(13.0), p.foreground),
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
                                if ui.button("Copy commit hash").clicked() {
                                    ui.ctx().copy_text(row.id.clone());
                                    ui.close();
                                }
                                if ui.button("Copy commit message").clicked() {
                                    ui.ctx().copy_text(row.summary.clone());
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
                                        Some(crate::recipes::explain_commit(&row.id, &row.summary));
                                    ui.close();
                                }
                            });
                        }
                        let commits = self.rows.iter().filter(|row| !row.id.is_empty());
                        if commits.count() == usize::from(LIMIT) {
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
mod tests {
    use super::*;

    #[test]
    fn a_log_line_gives_the_commit_its_day_and_the_rest() {
        let log = "0123456789abcdef 2026-01-31T09:30:00+09:00 Jay Lee Add the thing\nbroken\n";
        assert_eq!(
            parse(log),
            [Commit {
                id: "0123456789abcdef".into(),
                day: "2026-01-31".into(),
                summary: "Jay Lee Add the thing".into(),
                ..Default::default()
            }]
        );
    }

    #[test]
    fn a_graph_line_gives_the_lanes_and_the_commit_when_it_has_one() {
        let log = "* | ab12\t2026-01-31T09:30:00Z\tHEAD -> main, tag: v1\tAn Author Fix\ta tab\n|/  \n* cd34\t2026-01-30T09:30:00Z\t\tAn Author Start\n";
        let rows = parse_graph(log);
        let commit = |id: &str, day: &str, summary: &str, graph: &str, refs: &str| Commit {
            id: id.into(),
            day: day.into(),
            summary: summary.into(),
            graph: graph.into(),
            refs: refs.into(),
        };
        assert_eq!(
            rows,
            [
                commit(
                    "ab12",
                    "2026-01-31",
                    "An Author Fix\ta tab",
                    "* | ",
                    "HEAD -> main, tag: v1"
                ),
                commit("", "", "", "|/  ", ""),
                commit("cd34", "2026-01-30", "An Author Start", "* ", ""),
            ]
        );
    }
}
