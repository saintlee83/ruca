use eframe::egui;
use ruca_update::Update;
use std::{ffi::OsString, path::PathBuf, sync::mpsc};

enum Reply {
    Checked(Update),
    Downloaded(PathBuf),
}
#[derive(Default)]
pub(super) struct Updates {
    open: bool,
    checked: Option<Update>,
    pending: Option<mpsc::Receiver<Result<Reply, String>>>,
    message: Option<String>,
}

impl Updates {
    fn start(
        &mut self,
        ctx: egui::Context,
        job: impl FnOnce() -> Result<Reply, String> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.message = None;
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }
    /// The signed feed and its public key, when this build was given an update source.
    fn source() -> Option<(OsString, OsString)> {
        Some((
            std::env::var_os("RUCA_UPDATE_FEED")
                .or_else(|| std::env::var_os("ORCA_UPDATE_FEED"))?,
            std::env::var_os("RUCA_UPDATE_PUBLIC_KEY")
                .or_else(|| std::env::var_os("ORCA_UPDATE_PUBLIC_KEY"))?,
        ))
    }
    pub fn configured() -> bool {
        Self::source().is_some()
    }
    /// Opens the window and checks the feed unless a check or download is already running.
    pub fn open(&mut self, ctx: &egui::Context) {
        let Some((feed, key)) = Self::source() else {
            return;
        };
        self.open = true;
        if self.pending.is_none() {
            self.checked = None;
            self.start(ctx.clone(), move || {
                Update::check(
                    feed.to_str().ok_or("Invalid feed location")?,
                    &PathBuf::from(key),
                )
                .map(Reply::Checked)
                .map_err(|e| e.to_string())
            });
        }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(Reply::Checked(u))) => {
                    self.checked = Some(u);
                    self.pending = None;
                }
                Ok(Ok(Reply::Downloaded(p))) => {
                    self.message = Some(format!("Verified installer saved to {}", p.display()));
                    self.pending = None;
                }
                Ok(Err(e)) => {
                    self.message = Some(e);
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.message = Some("Update worker stopped".into());
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        let mut open = self.open;
        egui::Window::new("Software updates")
            .open(&mut open)
            .show(ctx, |ui| {
                if self.pending.is_some() {
                    ui.spinner();
                }
                if let Some(m) = &self.message {
                    ui.label(m);
                }
                if let Some(u) = &self.checked {
                    if !u.available() {
                        ui.label("This version is up to date.");
                        return;
                    }
                    ui.label(format!("Version {} · {}", u.version(), u.artifact().file));
                    if ui.button("Save verified installer…").clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        let u = self.checked.take().unwrap();
                        self.start(ctx.clone(), move || {
                            u.download(&dir)
                                .map(Reply::Downloaded)
                                .map_err(|e| e.to_string())
                        });
                    }
                }
            });
        self.open = open;
    }
}
