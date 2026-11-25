use crate::controls::{self, RowFill};
use crate::diff::DiffView;
use crate::icons::{self, Icon};
use crate::pulls::Pulls;
use crate::theme::{self, Palette};
use eframe::egui::{self, Align, Color32, Layout, Margin, Rect, Ui, pos2, vec2};
use ruca_workspace::{ChangeView, Changes, read_changes};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

/// Rows painted per section; a larger change set is summarized instead of laid out every frame.
const MAX_ROWS: usize = 400;

#[derive(Default)]
struct Load {
    requested: Option<(PathBuf, ChangeView)>,
    pending: Option<mpsc::Receiver<io::Result<Changes>>>,
    result: Option<io::Result<Changes>>,
    /// Counts finished reads, so a view built from a result knows when it was replaced.
    generation: u64,
    stale: bool,
}

impl Load {
    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn poll(&mut self, ctx: &egui::Context, worktree: &Path, view: ChangeView) {
        if let Some(receiver) = &self.pending {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(io::Error::other("Git reader stopped"))
                }
                Err(mpsc::TryRecvError::Empty) => return,
            };
            self.result = Some(result);
            self.pending = None;
            self.generation += 1;
        }
        let current = (worktree.to_owned(), view);
        let moved = self.requested.as_ref() != Some(&current);
        if std::mem::take(&mut self.stale) || moved {
            // A refresh keeps the last result on screen; another worktree's result must go.
            if moved {
                self.result = None;
            }
            self.requested = Some(current.clone());
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let ctx = ctx.clone();
            thread::spawn(move || {
                let _ = tx.send(read_changes(&current.0, current.1));
                ctx.request_repaint();
            });
        }
    }
}

#[derive(Debug, PartialEq)]
struct Entry {
    code: char,
    path: String,
    /// A regular file that still exists, so the editor can open it.
    openable: bool,
}

#[derive(Debug, Default, PartialEq)]
struct Status {
    branch: String,
    tracking: String,
    staged: Vec<Entry>,
    unstaged: Vec<Entry>,
}

/// Reads `git status --short --branch`.
fn parse_status(text: &str) -> Status {
    let mut status = Status::default();
    for line in text.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            let (branch, tracking) = head.split_once("...").unwrap_or((head, ""));
            status.branch = branch.to_owned();
            status.tracking = tracking.to_owned();
            continue;
        }
        let bytes = line.as_bytes();
        if bytes.len() < 4 || !bytes[..2].is_ascii() || bytes[2] != b' ' {
            continue;
        }
        let (index, tree) = (bytes[0] as char, bytes[1] as char);
        let path = &line[3..];
        let entry = |code: char| Entry {
            code,
            path: path.to_owned(),
            // Quoted, renamed and directory entries do not name one file to open.
            openable: index != 'D'
                && tree != 'D'
                && !path.starts_with('"')
                && !path.contains(" -> ")
                && !path.ends_with('/'),
        };
        let conflict = index == 'U' || tree == 'U' || (index == tree && matches!(index, 'A' | 'D'));
        if index == '?' {
            status.unstaged.push(entry('U'));
        } else if conflict {
            status.unstaged.push(entry('!'));
        } else {
            if index != ' ' {
                status.staged.push(entry(index));
            }
            if tree != ' ' {
                status.unstaged.push(entry(tree));
            }
        }
    }
    status
}

fn code_color(p: &Palette, code: char) -> Color32 {
    match code {
        'A' => p.git_added,
        'D' => p.git_deleted,
        'U' | 'R' | 'C' => p.git_untracked,
        '!' => p.destructive,
        _ => p.git_modified,
    }
}

/// What a click in the source control panel asks the workbench to show.
pub enum Activation {
    Changes,
    File(PathBuf),
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Unstaged,
    Staged,
    Pulls,
}

pub struct Review {
    github: Option<Pulls>,
    view: ChangeView,
    status: Load,
    parsed: Option<(u64, Status)>,
    diff: Load,
    patch: Option<(u64, DiffView)>,
}

impl Default for Review {
    fn default() -> Self {
        Self {
            github: None,
            view: ChangeView::Unstaged,
            status: Load::default(),
            parsed: None,
            diff: Load::default(),
            patch: None,
        }
    }
}

impl Review {
    /// Marks both reads out of date, for a change this app made to the worktree.
    pub fn invalidate(&mut self) {
        self.status.stale = true;
        self.diff.stale = true;
    }

    /// The right sidebar panel: branch, pull requests and the changed files.
    pub fn panel(&mut self, ui: &mut Ui, worktree: &Path) -> Option<Activation> {
        let p = theme::palette(ui.ctx());
        let busy = self.status.busy();
        let refresh = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            controls::category(ui, "Source control");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    controls::small_icon_button(ui, Icon::Refresh, "Refresh changes").clicked()
                })
                .inner
            })
            .inner
        });
        if refresh {
            self.status.stale = true;
        }
        self.status.poll(ui.ctx(), worktree, ChangeView::Summary);
        if self.parsed.as_ref().map(|(at, _)| *at) != Some(self.status.generation) {
            self.parsed = match &self.status.result {
                Some(Ok(data)) => Some((self.status.generation, parse_status(&data.text))),
                _ => None,
            };
        }

        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let mut activation = None;
        let mut open_pulls = false;
        let mut open_view = None;
        egui::ScrollArea::vertical()
            .id_salt("source-control")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let status = match (&self.status.result, &self.parsed) {
                            (Some(Ok(data)), Some((_, status))) => {
                                if data.truncated {
                                    ui.label(
                                        egui::RichText::new("Showing the first 256 KiB.")
                                            .size(12.0)
                                            .weak(),
                                    );
                                }
                                status
                            }
                            (Some(Err(error)), _) => {
                                ui.colored_label(p.destructive, error.to_string());
                                return;
                            }
                            _ => {
                                ui.add_space(8.0);
                                ui.vertical_centered(|ui| ui.spinner());
                                return;
                            }
                        };

                        let (rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 26.0),
                            egui::Sense::hover(),
                        );
                        let mut x = rect.left() + 8.0;
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(
                                pos2(x + 7.0, rect.center().y),
                                vec2(14.0, 14.0),
                            ),
                            Icon::GitBranch,
                            p.muted_foreground,
                        );
                        x += 22.0;
                        x += controls::text(
                            ui,
                            pos2(x, rect.center().y),
                            rect.right() - x,
                            &status.branch,
                            theme::sans(13.0),
                            p.foreground,
                        ) + 8.0;
                        controls::text(
                            ui,
                            pos2(x, rect.center().y),
                            rect.right() - x,
                            &status.tracking,
                            theme::sans(12.0),
                            p.muted_foreground,
                        );

                        let (rect, response) =
                            controls::row(ui, 26.0, false, true, fill, "Pull requests");
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(
                                pos2(rect.left() + 15.0, rect.center().y),
                                vec2(14.0, 14.0),
                            ),
                            Icon::GitPullRequest,
                            p.muted_foreground,
                        );
                        controls::text(
                            ui,
                            pos2(rect.left() + 30.0, rect.center().y),
                            rect.width() - 38.0,
                            "Pull requests",
                            theme::sans(13.0),
                            p.foreground,
                        );
                        open_pulls = response.clicked();

                        if status.staged.is_empty() && status.unstaged.is_empty() {
                            controls::empty_state(ui, "No changes.");
                            return;
                        }
                        for (title, view, entries) in [
                            ("Staged changes", ChangeView::Staged, &status.staged),
                            ("Changes", ChangeView::Unstaged, &status.unstaged),
                        ] {
                            if entries.is_empty() {
                                continue;
                            }
                            ui.add_space(8.0);
                            let label = format!("{title}, {} files, view diff", entries.len());
                            let (rect, response) =
                                controls::row(ui, 26.0, false, true, fill, &label);
                            let mut header = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink2(vec2(8.0, 0.0)))
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            controls::category(&mut header, title);
                            header.label(
                                egui::RichText::new(entries.len().to_string())
                                    .size(11.0)
                                    .weak(),
                            );
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(
                                    pos2(rect.right() - 15.0, rect.center().y),
                                    vec2(14.0, 14.0),
                                ),
                                Icon::Diff,
                                if response.hovered() {
                                    p.foreground
                                } else {
                                    p.muted_foreground
                                },
                            );
                            if response.on_hover_text("View diff").clicked() {
                                open_view = Some(view);
                            }
                            for entry in entries.iter().take(MAX_ROWS) {
                                let (rect, response) = controls::row(
                                    ui,
                                    24.0,
                                    false,
                                    entry.openable,
                                    fill,
                                    &entry.path,
                                );
                                let middle = rect.center().y;
                                ui.painter().text(
                                    pos2(rect.right() - 14.0, middle),
                                    egui::Align2::CENTER_CENTER,
                                    entry.code,
                                    theme::mono(12.0),
                                    code_color(&p, entry.code),
                                );
                                let (directory, name) = match entry.path.rsplit_once('/') {
                                    Some((directory, name)) if !name.is_empty() => {
                                        (directory, name)
                                    }
                                    _ => ("", entry.path.as_str()),
                                };
                                let left = rect.left() + 8.0;
                                let limit = rect.right() - 28.0;
                                let used = controls::text(
                                    ui,
                                    pos2(left, middle),
                                    limit - left,
                                    name,
                                    theme::sans(13.0),
                                    code_color(&p, entry.code),
                                );
                                controls::text(
                                    ui,
                                    pos2(left + used + 8.0, middle),
                                    limit - left - used - 8.0,
                                    directory,
                                    theme::sans(12.0),
                                    p.muted_foreground,
                                );
                                if response.on_hover_text(&entry.path).clicked() {
                                    activation = Some(Activation::File(PathBuf::from(&entry.path)));
                                }
                            }
                            if entries.len() > MAX_ROWS {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} more files. View the diff for the full list.",
                                        entries.len() - MAX_ROWS
                                    ))
                                    .size(12.0)
                                    .weak(),
                                );
                            }
                        }
                    });
            });
        if open_pulls {
            self.github = Some(Pulls::open(worktree, ui.ctx()));
            activation = Some(Activation::Changes);
        }
        if let Some(view) = open_view {
            self.github = None;
            self.view = view;
            activation = Some(Activation::Changes);
        }
        activation
    }

    /// The workbench tab: one diff at a time, or the pull requests of the origin.
    pub fn show(&mut self, ui: &mut Ui, worktree: &Path) {
        let p = theme::palette(ui.ctx());
        if self
            .github
            .as_ref()
            .is_some_and(|pulls| pulls.path != worktree)
        {
            self.github = None;
        }
        let current = match (&self.github, self.view) {
            (Some(_), _) => Tab::Pulls,
            (None, ChangeView::Staged) => Tab::Staged,
            (None, _) => Tab::Unstaged,
        };
        let busy = match &self.github {
            Some(pulls) => pulls.busy(),
            None => self.diff.busy(),
        };
        let (chosen, refresh) = controls::toolbar(ui, p.card, |ui| {
            let chosen = controls::segmented(
                ui,
                current,
                &[
                    (Tab::Unstaged, "Unstaged"),
                    (Tab::Staged, "Staged"),
                    (Tab::Pulls, "Pull requests"),
                ],
            );
            let refresh = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        controls::icon_button(ui, Icon::Refresh, "Refresh").clicked()
                    })
                    .inner
                })
                .inner;
            (chosen, refresh)
        });
        match chosen {
            Some(Tab::Pulls) => self.github = Some(Pulls::open(worktree, ui.ctx())),
            Some(Tab::Staged) => (self.github, self.view) = (None, ChangeView::Staged),
            Some(Tab::Unstaged) => (self.github, self.view) = (None, ChangeView::Unstaged),
            None => {}
        }
        if let Some(pulls) = &mut self.github {
            if refresh {
                pulls.reload(ui.ctx());
            }
            pulls.show(ui);
            return;
        }
        if refresh {
            self.diff.stale = true;
        }
        self.diff.poll(ui.ctx(), worktree, self.view);
        match &self.diff.result {
            Some(Ok(data)) => {
                if self.patch.as_ref().map(|(at, _)| *at) != Some(self.diff.generation) {
                    self.patch = Some((self.diff.generation, DiffView::new(data.text.clone())));
                }
                if data.truncated {
                    notice(ui, "Showing the first 256 KiB.");
                }
                if data.text.is_empty() {
                    controls::empty_state(
                        ui,
                        if self.view == ChangeView::Staged {
                            "No staged changes."
                        } else {
                            "No unstaged changes."
                        },
                    );
                } else if let Some((_, patch)) = &mut self.patch {
                    patch.show(ui);
                }
            }
            Some(Err(error)) => {
                egui::Frame::new().inner_margin(12).show(ui, |ui| {
                    ui.colored_label(p.destructive, error.to_string());
                });
            }
            None => {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.spinner());
            }
        }
    }
}

/// A one-line note above a pane's content.
pub(crate) fn notice(ui: &mut Ui, message: &str) {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(message).size(12.0).weak());
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_status_splits_index_and_worktree_changes() {
        // Joined line by line: a `\` continuation would eat the leading space of " M".
        let status = parse_status(
            &[
                "## feature/x...origin/feature/x [ahead 2]",
                "M  staged.rs",
                " M src/tree.rs",
                "MM both.rs",
                "D  gone.rs",
                "R  old.rs -> new.rs",
                "UU conflict.rs",
                "?? notes/",
                "?? \"sp ace.txt\"",
                "?? 한글.md",
                "",
            ]
            .join("\n"),
        );
        assert_eq!(status.branch, "feature/x");
        assert_eq!(status.tracking, "origin/feature/x [ahead 2]");
        let staged: Vec<_> = status
            .staged
            .iter()
            .map(|e| (e.code, e.path.as_str(), e.openable))
            .collect();
        assert_eq!(
            staged,
            [
                ('M', "staged.rs", true),
                ('M', "both.rs", true),
                ('D', "gone.rs", false),
                ('R', "old.rs -> new.rs", false),
            ]
        );
        let unstaged: Vec<_> = status
            .unstaged
            .iter()
            .map(|e| (e.code, e.path.as_str(), e.openable))
            .collect();
        assert_eq!(
            unstaged,
            [
                ('M', "src/tree.rs", true),
                ('M', "both.rs", true),
                ('!', "conflict.rs", true),
                ('U', "notes/", false),
                ('U', "\"sp ace.txt\"", false),
                ('U', "한글.md", true),
            ]
        );
        assert_eq!(
            parse_status("## No commits yet on main\n").branch,
            "No commits yet on main"
        );
    }
}
