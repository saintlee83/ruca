use eframe::egui;
use orca_workspace::{
    Changes,
    github::{PullRequest, pull_diff, pulls},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
};

pub(super) struct Pulls {
    pub path: PathBuf,
    rows: Vec<PullRequest>,
    patch: Option<(u64, Changes)>,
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
    pub fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(Reply::List(rows))) => {
                    self.rows = rows;
                    self.pending = None;
                }
                Ok(Ok(Reply::Diff(n, patch))) => {
                    self.patch = Some((n, patch));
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
                    ui.spinner();
                    return;
                }
            }
        }
        if let Some(error) = &self.error {
            ui.label(error);
        }
        if let Some((n, patch)) = &self.patch {
            if ui.button("Back to pull requests").clicked() {
                self.patch = None;
                return;
            }
            ui.heading(format!("Pull request #{n}"));
            if patch.truncated {
                ui.label("Showing the first 256 KiB.");
            }
            egui::ScrollArea::both().show(ui, |ui| {
                ui.monospace(&patch.text);
            });
            return;
        }
        if ui.button("Refresh pull requests").clicked() {
            self.load(None, ui.ctx());
            return;
        }
        if self.rows.is_empty() && self.error.is_none() {
            ui.label("No open pull requests.");
        }
        let mut selection = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for row in &self.rows {
                let label = format!("#{}  {}", row.number, row.title);
                if ui
                    .button(label)
                    .on_hover_text(format!("{} → {}", row.head_ref_name, row.base_ref_name))
                    .clicked()
                {
                    selection = Some(row.number);
                }
            }
        });
        if let Some(n) = selection {
            self.load(Some(n), ui.ctx());
        }
    }
}
