//! One pull request of the list in a dialog: its reviewers and its merge, as its own page has
//! them. It is read when the dialog opens, because a list does not say what can be merged.

use super::{
    Pulls, Row,
    detail::{Detail, Tab},
};
use crate::{controls, job::Job, theme};
use eframe::egui::{self, RichText};
use ruca_workspace::{accounts::Access, github::pull_details::Header};
use std::{io, path::Path};

#[derive(Default)]
pub(super) struct Dialog {
    number: u64,
    title: String,
    repo: Option<String>,
    /// The commit that the list showed the checks of, where it knows one.
    head: Option<String>,
    /// The account that read the list.
    access: Option<Box<Access>>,
    reading: Option<Job<Header>>,
    detail: Option<Detail>,
    error: Option<io::Error>,
}

impl Dialog {
    fn read(&mut self, ctx: &egui::Context, path: &Path) {
        self.error = None;
        let (path, number) = (path.to_owned(), self.number);
        let (repo, access) = (self.repo.clone(), self.access.clone());
        self.reading = Some(Job::start(ctx, move || {
            let header = Header::read(&path, number, repo.as_deref())?;
            if header.access.as_ref() != access.as_deref() {
                return Err(io::Error::other(
                    "Another GitHub account is selected than the one that read this list. Refresh the list.",
                ));
            }
            Ok(header)
        }));
    }

    fn take(&mut self, header: Header) {
        let mut detail = match self.detail.take() {
            Some(before) => before.on_return(header),
            None => Detail::new(header, Tab::default()),
        };
        let now = &detail.revision().head;
        let seen = self.head.replace(now.clone());
        if seen.is_some_and(|seen| !seen.eq_ignore_ascii_case(now)) {
            detail.merge.notice.get_or_insert_with(|| {
                "There are new commits since the list was read. Look at them before you merge."
                    .into()
            });
        }
        self.detail = Some(detail);
    }

    /// Whether the dialog was closed.
    fn show(&mut self, ctx: &egui::Context, path: &Path) -> bool {
        // A pull request that left the merge queue is likely merged.
        let left_queue = |detail: &Detail| detail.lifecycle.left_queue;
        let due = self.error.is_none() && self.detail.as_ref().is_none_or(left_queue);
        match self.reading.as_ref().map(Job::poll) {
            None if due => self.read(ctx, path),
            Some(Some(result)) => {
                self.reading = None;
                match result {
                    Ok(header) => self.take(header),
                    Err(error) => self.error = Some(error),
                }
            }
            _ => {}
        }
        let p = theme::palette(ctx);
        let screen = ctx.screen_rect();
        let mut closed = false;
        let mut again = false;
        let modal = egui::Modal::new("pull-request-of-row".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((screen.width() - 80.0).clamp(280.0, 440.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading(format!("Pull request #{}", self.number));
                ui.add(egui::Label::new(&self.title).wrap());
                let height = (screen.height() - 240.0).max(120.0);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .min_scrolled_height(height)
                    .show(ui, |ui| {
                        if let Some(error) = &self.error {
                            // Why a merge failed is not lost because the read after it did too.
                            let before = self.detail.as_ref();
                            if let Some(why) = before.and_then(|d| d.merge.notice.as_ref()) {
                                ui.colored_label(p.destructive, why);
                            }
                            ui.colored_label(p.destructive, error.to_string());
                            return;
                        }
                        let Some(detail) = &mut self.detail else {
                            ui.horizontal(|ui| {
                                crate::motion::spinner(ui);
                                ui.weak("Reading the pull request…");
                            });
                            return;
                        };
                        let head = &detail.revision().head;
                        ui.label(
                            RichText::new(format!("Commit {}", &head[..8]))
                                .monospace()
                                .size(12.0)
                                .color(p.muted_foreground),
                        );
                        // What is read again may be about another commit by now.
                        ui.add_enabled_ui(self.reading.is_none(), |ui| {
                            detail.row_actions(ui, path);
                        });
                    });
                ui.horizontal(|ui| {
                    closed = controls::ghost_button(ui, true, "Close").clicked();
                    let name = if self.error.is_some() {
                        "Retry"
                    } else {
                        "Refresh"
                    };
                    let idle = self.reading.is_none();
                    again = controls::ghost_button(ui, idle, name).clicked();
                });
            });
        if again {
            self.read(ctx, path);
        }
        closed || modal.should_close()
    }

    /// Takes the outcome of a merge or state change. False if it failed, which is said here.
    pub(super) fn finished(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        failed: Option<String>,
    ) -> bool {
        let Some(why) = failed else { return true };
        if let Some(detail) = &mut self.detail {
            detail.lifecycle.forget();
            detail.merge.notice = Some(why);
        }
        self.read(ctx, path);
        false
    }
}

impl Pulls {
    pub(super) fn dialog(&self, row: &Row) -> Dialog {
        Dialog {
            number: row.number,
            title: row.title.clone(),
            repo: row.repo.clone(),
            head: self.badges.head(row),
            access: row.people.as_ref().and_then(|people| people.access()),
            ..Default::default()
        }
    }

    /// The page or the dialog that a change was made in.
    pub(super) fn acting(&mut self) -> Option<&mut Detail> {
        let dialog = self.of_row.as_mut();
        (self.detail.as_mut()).or(dialog.and_then(|dialog| dialog.detail.as_mut()))
    }

    pub(super) fn row_dialog(&mut self, ctx: &egui::Context) {
        if self.detail.is_some() || self.draft.is_some() {
            self.of_row = None;
        }
        let writing = self.pending.is_some() && self.read.is_none();
        let Some(dialog) = self.of_row.as_mut().filter(|_| !writing) else {
            return;
        };
        if dialog.show(ctx, &self.path) {
            self.of_row = None;
            ctx.request_repaint();
            return;
        }
        self.send_confirmed(ctx);
    }
}

#[cfg(test)]
mod tests;
