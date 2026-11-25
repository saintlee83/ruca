use crate::pulls::Pulls;
use eframe::egui::{self, Ui};
use ruca_workspace::{ChangeView, Changes, read_changes};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

#[derive(Default)]
pub struct Review {
    github: Option<Pulls>,
    view: ChangeView,
    requested: Option<(PathBuf, ChangeView)>,
    pending: Option<mpsc::Receiver<io::Result<Changes>>>,
    result: Option<io::Result<Changes>>,
}

impl Review {
    pub fn show(&mut self, ui: &mut Ui, worktree: &Path) {
        if self.github.as_ref().is_some_and(|p| p.path != worktree) {
            self.github = None;
        }
        if let Some(pulls) = &mut self.github {
            if ui.button("Back to local changes").clicked() {
                self.github = None;
            } else {
                pulls.show(ui);
            }
            return;
        }
        if ui.button("GitHub pull requests").clicked() {
            self.github = Some(Pulls::open(worktree, ui.ctx()));
            return;
        }
        let refresh = ui
            .horizontal(|ui| {
                ui.selectable_value(&mut self.view, ChangeView::Summary, "Summary");
                ui.selectable_value(&mut self.view, ChangeView::Unstaged, "Unstaged");
                ui.selectable_value(&mut self.view, ChangeView::Staged, "Staged");
                ui.add_enabled(self.pending.is_none(), egui::Button::new("Refresh"))
                    .clicked()
            })
            .inner;
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(result) => {
                    self.result = Some(result);
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.result = Some(Err(io::Error::other("Git reader stopped")));
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    return;
                }
            }
        }
        let current = (worktree.to_owned(), self.view);
        if refresh || self.requested.as_ref() != Some(&current) {
            self.requested = Some(current.clone());
            self.result = None;
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let ctx = ui.ctx().clone();
            thread::spawn(move || {
                let _ = tx.send(read_changes(&current.0, current.1));
                ctx.request_repaint();
            });
            ui.spinner();
            return;
        }
        match &self.result {
            Some(Ok(data)) => {
                if data.truncated {
                    ui.label("Showing the first 256 KiB.");
                }
                if data.text.is_empty() {
                    ui.weak("No changes.");
                    return;
                }
                egui::ScrollArea::both().show(ui, |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(&data.text).monospace())
                            .extend()
                            .selectable(true),
                    );
                });
            }
            Some(Err(e)) => {
                ui.colored_label(ui.visuals().error_fg_color, e.to_string());
            }
            None => (),
        }
    }
}
