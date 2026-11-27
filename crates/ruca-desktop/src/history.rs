//! The commits of the checked-out branch, newest first, and the diff of one of them.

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

#[derive(Debug, PartialEq)]
struct Commit {
    id: String,
    /// The author's day, as `2026-01-31`.
    day: String,
    /// The author's name followed by the subject: the log line does not mark where one ends.
    summary: String,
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
            })
        })
        .collect()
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
    rows: Vec<Commit>,
    patch: Option<Patch>,
    pending: Option<Job<Reply>>,
    error: Option<String>,
}

impl History {
    pub fn open(path: &Path, ctx: &egui::Context) -> Self {
        let mut pane = Self {
            path: path.to_owned(),
            rows: vec![],
            patch: None,
            pending: None,
            error: None,
        };
        pane.load(None, ctx);
        pane
    }

    fn load(&mut self, commit: Option<String>, ctx: &egui::Context) {
        self.error = None;
        let path = self.path.clone();
        self.pending = Some(Job::start(ctx, move || match commit {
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
                return;
            }
            if patch.truncated {
                crate::review::notice(ui, "Showing the first 256 KiB.");
            }
            patch.view.split = split;
            patch.view.show(ui);
            return;
        }
        if self.rows.is_empty() && self.error.is_none() {
            controls::empty_state(ui, "No commits yet.");
        }
        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        };
        let mut selection = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for row in &self.rows {
                            let short = &row.id[..row.id.len().min(8)];
                            let label = format!("{short} {}", row.summary);
                            let (rect, response) =
                                controls::row(ui, 28.0, false, true, fill, &label);
                            let middle = rect.center().y;
                            let mut x = rect.left() + 10.0;
                            for (text, font, color) in [
                                (short, theme::mono(12.0), p.link),
                                (row.day.as_str(), theme::mono(12.0), p.muted_foreground),
                                (row.summary.as_str(), theme::sans(13.0), p.foreground),
                            ] {
                                let width = rect.right() - x - 10.0;
                                x += controls::text(ui, pos2(x, middle), width, text, font, color)
                                    + 12.0;
                            }
                            if response.clicked() {
                                selection = Some(row.id.clone());
                            }
                        }
                        if self.rows.len() == usize::from(LIMIT) {
                            crate::review::notice(ui, "The last 200 commits.");
                        }
                    });
            });
        if selection.is_some() {
            self.load(selection, ui.ctx());
        }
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
            }]
        );
    }
}
