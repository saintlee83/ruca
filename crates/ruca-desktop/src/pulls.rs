use crate::controls::{self, RowFill};
use crate::diff::DiffView;
use crate::theme;
use eframe::egui::{self, Margin, pos2};
use ruca_workspace::{
    Changes,
    github::{PullRequest, pull_diff, pulls},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
};

struct Patch {
    number: u64,
    truncated: bool,
    view: DiffView,
}

pub(super) struct Pulls {
    pub path: PathBuf,
    rows: Vec<PullRequest>,
    patch: Option<Patch>,
    pending: Option<mpsc::Receiver<io::Result<Reply>>>,
    error: Option<String>,
}

enum Reply {
    List(Vec<PullRequest>),
    Diff(u64, Changes),
}

impl Pulls {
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
    fn load(&mut self, number: Option<u64>, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error = None;
        let path = self.path.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let reply = match number {
                None => pulls(&path).map(Reply::List),
                Some(n) => pull_diff(&path, n).map(|diff| Reply::Diff(n, diff)),
            };
            let _ = tx.send(reply);
            ctx.request_repaint();
        });
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    /// Reads the open pull request again, or the list when none is open.
    pub fn reload(&mut self, ctx: &egui::Context) {
        self.load(self.patch.as_ref().map(|patch| patch.number), ctx);
    }
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(Reply::List(rows))) => {
                    self.rows = rows;
                    self.pending = None;
                }
                Ok(Ok(Reply::Diff(number, patch))) => {
                    self.patch = Some(Patch {
                        number,
                        truncated: patch.truncated,
                        view: DiffView::new(patch.text),
                    });
                    self.pending = None;
                }
                Ok(Err(e)) => {
                    self.error = Some(e.to_string());
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("GitHub reader stopped".into());
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| ui.spinner());
                    return;
                }
            }
        }
        if let Some(error) = &self.error {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        if let Some(patch) = &mut self.patch {
            let back = controls::toolbar(ui, p.card, |ui| {
                let back = controls::ghost_button(ui, true, "Pull requests").clicked();
                ui.label(egui::RichText::new(format!("#{}", patch.number)).size(13.0));
                back
            });
            if back {
                self.patch = None;
                return;
            }
            if patch.truncated {
                crate::review::notice(ui, "Showing the first 256 KiB.");
            }
            patch.view.show(ui);
            return;
        }
        if self.rows.is_empty() && self.error.is_none() {
            controls::empty_state(ui, "No open pull requests.");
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
                            let label = format!("#{} {}", row.number, row.title);
                            let (rect, response) =
                                controls::row(ui, 30.0, false, true, fill, &label);
                            let middle = rect.center().y;
                            let mut x = rect.left() + 10.0;
                            x += controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x,
                                &format!("#{}", row.number),
                                theme::mono(12.0),
                                p.muted_foreground,
                            ) + 10.0;
                            let branches = format!("{} → {}", row.head_ref_name, row.base_ref_name);
                            let reserved = (rect.width() * 0.35).min(260.0);
                            x += controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x - reserved - 10.0,
                                &row.title,
                                theme::sans(13.0),
                                p.foreground,
                            ) + 12.0;
                            controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x - 10.0,
                                &branches,
                                theme::sans(12.0),
                                p.muted_foreground,
                            );
                            if response.on_hover_text(branches).clicked() {
                                selection = Some(row.number);
                            }
                        }
                    });
            });
        if let Some(n) = selection {
            self.load(Some(n), ui.ctx());
        }
    }
}
