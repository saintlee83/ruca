use crate::job::Job;
use eframe::egui;
use ruca_update::Update;
use std::{ffi::OsString, io, path::PathBuf};

enum Reply {
    Checked(Update),
    Downloaded(PathBuf),
}
#[derive(Default)]
pub(super) struct Updates {
    open: bool,
    checked: Option<Update>,
    pending: Option<Job<Reply>>,
    message: Option<String>,
}

impl Updates {
    fn start(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce() -> io::Result<Reply> + Send + 'static,
    ) {
        self.message = None;
        self.pending = Some(Job::start(ctx, work));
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
            self.start(ctx, move || {
                let feed = feed
                    .to_str()
                    .ok_or_else(|| io::Error::other("Invalid feed location"))?;
                Update::check(feed, &PathBuf::from(key))
                    .map(Reply::Checked)
                    .map_err(|e| io::Error::other(e.to_string()))
            });
        }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.pending
            && let Some(reply) = job.poll()
        {
            self.pending = None;
            match reply {
                Ok(Reply::Checked(u)) => self.checked = Some(u),
                Ok(Reply::Downloaded(p)) => {
                    self.message = Some(format!("Verified installer saved to {}", p.display()));
                }
                Err(e) => self.message = Some(e.to_string()),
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
                    if let Some(dir) = crate::picker::folder(
                        &ui.button("Save verified installer…"),
                        ("verified-installer", u.version(), &u.artifact().file),
                        None,
                    ) {
                        let u = self.checked.take().unwrap();
                        self.start(ctx, move || {
                            u.download(&dir)
                                .map(Reply::Downloaded)
                                .map_err(|e| io::Error::other(e.to_string()))
                        });
                    }
                }
            });
        self.open = open;
    }
}
