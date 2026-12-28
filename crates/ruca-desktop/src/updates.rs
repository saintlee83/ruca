use crate::{controls, job::Job};
use eframe::egui;
use ruca_update::{Download, Publisher, Update};
use std::{io, path::PathBuf, sync::Arc, time::Duration};

enum Reply {
    Checked(Update),
    Downloaded(PathBuf),
}
#[derive(Default)]
pub(super) struct Updates {
    open: bool,
    checked: Option<Arc<Update>>,
    pending: Option<Job<Reply>>,
    /// What `pending` downloads, if it is not a check.
    download: Option<Arc<Download>>,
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
    pub fn configured() -> bool {
        Publisher::configured().is_some()
    }
    /// Opens the window and checks the feed unless a check or download is already running.
    pub fn open(&mut self, ctx: &egui::Context) {
        let Some(publisher) = Publisher::configured() else {
            return;
        };
        self.open = true;
        if self.pending.is_none() {
            self.checked = None;
            self.start(ctx, move || {
                publisher
                    .check()
                    .map(Reply::Checked)
                    .map_err(|e| io::Error::other(format!("{e:#}")))
            });
        }
    }
    /// Downloads the checked installer into `dir`. It stays on offer until one is saved.
    fn save(&mut self, ctx: &egui::Context, dir: PathBuf) {
        let Some(update) = self.checked.clone() else {
            return;
        };
        let download = Arc::new(Download::default());
        self.download = Some(download.clone());
        self.start(ctx, move || {
            let saved = update.download(&dir, &download);
            saved.map(Reply::Downloaded).map_err(|e| {
                io::Error::other(format!(
                    "Could not save the installer in {}: {e:#}. Try again or choose another folder.",
                    dir.display()
                ))
            })
        });
    }
    /// Ends the download, if there is one and it is not saved yet. The job removes what has
    /// arrived; the installer stays on offer.
    fn cancel(&mut self, ctx: &egui::Context) -> Option<Job<()>> {
        let download = self.download.take_if(|download| download.cancel())?;
        self.pending = None;
        self.message = Some("The download was cancelled. Nothing was saved.".into());
        Some(Job::start(ctx, move || {
            download.remove();
            Ok(())
        }))
    }
    /// Quitting ends a download too.
    pub fn finish(&mut self) {
        const LIMIT: Duration = Duration::from_secs(2);
        if let Some(removal) = self.cancel(&egui::Context::default()) {
            removal.settle(LIMIT);
        } else if let Some(saving) = self.pending.as_ref().filter(|_| self.download.is_some()) {
            // It gets its name just now.
            saving.settle(LIMIT);
        }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.pending
            && let Some(reply) = job.poll()
        {
            self.pending = None;
            self.download = None;
            match reply {
                Ok(Reply::Checked(u)) => self.checked = Some(Arc::new(u)),
                Ok(Reply::Downloaded(p)) => {
                    self.checked = None;
                    self.message = Some(format!("Verified installer saved to {}", p.display()));
                }
                Err(e) => self.message = Some(e.to_string()),
            }
            // The dialog was closed for the wait, to go on working.
            if !self.open
                && let Some(message) = &self.message
            {
                crate::toast::info(ctx, message);
            }
        }
        if !self.open {
            return;
        }
        let (mut again, mut cancel) = (false, false);
        let modal = egui::Modal::new("software-updates".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 420.0);
                ui.label(egui::RichText::new("Software updates").size(16.0).strong());
                controls::dialog_body(ui, 110.0, |ui| {
                    if self.pending.is_some() {
                        ui.horizontal(|ui| {
                            crate::motion::spinner(ui);
                            ui.label(if self.download.is_some() {
                                "Downloading the installer…"
                            } else {
                                "Looking for a newer version…"
                            });
                        });
                    }
                    if let Some(m) = &self.message {
                        ui.label(m);
                    }
                    if self.pending.is_none() && self.message.is_some() && self.checked.is_none() {
                        again = ui.button("Check again").clicked();
                    }
                    if let Some(u) = self.checked.clone().filter(|_| self.pending.is_none()) {
                        if !u.available() {
                            ui.label("This version is up to date.");
                        } else {
                            ui.label(format!("Version {} · {}", u.version(), u.artifact().file));
                            if let Some(dir) = crate::picker::folder(
                                &ui.button("Save verified installer…"),
                                ("verified-installer", u.version(), &u.artifact().file),
                                None,
                            ) {
                                self.save(ctx, dir);
                            }
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if controls::ghost_button(ui, true, "Close").clicked() {
                        ui.close();
                    }
                    cancel = self.download.is_some()
                        && controls::ghost_button(ui, true, "Cancel download").clicked();
                });
            });
        if modal.should_close() {
            self.open = false;
        }
        if again {
            self.open(ctx);
        }
        if cancel {
            self.cancel(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use egui_kittest::{Harness, kittest::Queryable};
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };
    use std::{fs, path::Path, sync::mpsc, time::Instant};

    /// A newer version, whose installer is `ruca-test.zip` in `folder`.
    fn offered(folder: &Path) -> io::Result<Update> {
        let package = folder.join("ruca-test.zip");
        fs::write(&package, "installer")?;
        let secret = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let secret = Ed25519KeyPair::from_pkcs8(secret.as_ref()).unwrap();
        let key = folder.join("publisher.pub");
        fs::write(&key, STANDARD.encode(secret.public_key()))?;
        let release = ruca_update::Release {
            version: ruca_update::Version::new(99, 0, 0),
            artifacts: [(
                ruca_update::target(),
                ruca_update::describe(&package).map_err(io::Error::other)?,
            )]
            .into(),
        };
        let feed = folder.join("release.json");
        fs::write(
            &feed,
            ruca_update::sign(&release, &secret).map_err(io::Error::other)?,
        )?;
        Update::check(feed.to_str().unwrap(), &key).map_err(io::Error::other)
    }

    #[test]
    fn a_download_ends_when_it_is_cancelled_and_when_ruca_quits() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let update = Arc::new(offered(temp.path())?);
        let folder = temp.path().join("downloads");
        fs::create_dir(&folder)?;
        let download = Arc::new(Download::default());
        // A server that sends nothing.
        let (answer, waits) = mpsc::channel::<()>();
        let mut h = Harness::builder().build_state(
            |ctx, updates: &mut Updates| updates.show(ctx),
            Updates {
                open: true,
                checked: Some(update.clone()),
                download: Some(download.clone()),
                pending: Some(Job::start(&egui::Context::default(), move || {
                    let _ = waits.recv();
                    Err(io::Error::other("too late"))
                })),
                ..Default::default()
            },
        );
        h.run_steps(2);
        h.get_by_label("Downloading the installer…");
        assert!(h.query_by_label("Save verified installer…").is_none());
        let pos = h.get_by_label("Cancel download").rect().center();
        for pressed in [true, false] {
            let modifiers = egui::Modifiers::NONE;
            let button = egui::PointerButton::Primary;
            h.input_mut().events.extend([
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                },
            ]);
            h.step();
        }
        h.run_steps(2);
        h.get_by_label("The download was cancelled. Nothing was saved.");
        h.get_by_label("Save verified installer…");
        assert!(h.query_by_label("Cancel download").is_none());
        assert!(update.download(&folder, &download).is_err());

        let next = Arc::new(Download::default());
        h.state_mut().download = Some(next.clone());
        h.state_mut().finish();
        assert!(update.download(&folder, &next).is_err());
        assert_eq!(fs::read_dir(&folder)?.count(), 0);
        drop(answer);
        Ok(())
    }

    #[test]
    fn an_installer_that_could_not_be_saved_stays_on_offer() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let update = offered(temp.path())?;
        let folder = temp.path().join("downloads");
        fs::create_dir(&folder)?;
        // Downloaded before.
        fs::write(folder.join("ruca-test.zip"), "mine")?;
        let mut h = Harness::builder().build_state(
            |ctx, updates: &mut Updates| updates.show(ctx),
            Updates {
                open: true,
                checked: Some(Arc::new(update)),
                ..Default::default()
            },
        );
        let ctx = h.ctx.clone();
        let save = |h: &mut Harness<'_, Updates>, folder: &Path| {
            h.state_mut().save(&ctx, folder.to_owned());
            let until = Instant::now() + Duration::from_secs(60);
            while h.state().pending.is_some() {
                assert!(Instant::now() < until);
                h.run_steps(1);
                std::thread::sleep(Duration::from_millis(5));
            }
            h.run_steps(2);
        };
        save(&mut h, &folder);
        save(&mut h, temp.path());
        assert_eq!(fs::read(folder.join("ruca-test.zip"))?, b"mine");
        h.get_by_label_contains("choose another folder");
        h.state_mut().message = Some("The folder is full. ".repeat(40));
        controls::dialog_tests::fits_small(&mut h, "Close");
        h.get_by_label("Save verified installer…");
        // A dialog, which Escape closes.
        assert!(h.ctx.memory(|m| m.top_modal_layer().is_some()));
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(!h.state().open);
        // Closed while it works, it says elsewhere how that ended.
        fs::remove_file(folder.join("ruca-test.zip"))?;
        save(&mut h, &folder);
        let said = crate::toast::said(&h.ctx);
        assert!(said[0].contains("saved to"), "{said:?}");
        Ok(())
    }
}
