use crate::{Desktop, Navigation, controls, job::Job, toast};
mod install;
pub(crate) const AUTO: &str = "Download updates automatically";
const NOTICE: &str = "ruca-update-notice";
const CANCEL: &str = "ruca-update-cancel";
const INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
use eframe::egui;
use ruca_update::{Download, Publisher, Update};
use std::{io, path::PathBuf, sync::Arc, time::Duration};

enum Reply {
    Checked(Update, bool),
    Downloaded(PathBuf),
    Ready(install::Ready),
    Installed(install::Next),
}
fn checked(update: Update) -> Reply {
    let can_install = install::supported(&update);
    Reply::Checked(update, can_install)
}

#[derive(Default)]
pub(super) struct Updates {
    open: bool,
    checked: Option<Arc<Update>>,
    can_install: bool,
    pending: Option<Job<Reply>>,
    /// What `pending` downloads, if it is not a check.
    download: Option<Arc<Download>>,
    message: Option<String>,
    last_check: Option<std::time::Instant>,
    automatic: bool,
    ready: Option<install::Ready>,
    confirm: bool,
    approved: bool,
    installing: bool,
    installed: Option<install::Next>,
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
        if self.pending.is_none() && self.ready.is_none() {
            self.last_check = Some(std::time::Instant::now());
            self.automatic = false;
            self.checked = None;
            self.start(ctx, move || {
                publisher
                    .check()
                    .map(checked)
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
        self.automatic = false;
        self.downloading(ctx, update.version());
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
        self.automatic = false;
        toast::dismiss(ctx, NOTICE);
        toast::dismiss(ctx, CANCEL);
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
    pub(super) fn installing(&self) -> bool {
        self.installing
    }

    fn downloading(&self, ctx: &egui::Context, version: &ruca_update::Version) {
        toast::action(
            ctx,
            format!("Downloading Ruca {version}…"),
            "Verifying the installer before use.",
            "Cancel download",
            CANCEL,
            f64::INFINITY,
        );
    }

    /// Only an embedded source may be contacted without a click. Turning the
    /// setting off while a check is outstanding also prevents its download.
    fn background(&mut self, ctx: &egui::Context, enabled: bool) {
        if !enabled {
            if self.automatic {
                if self.download.is_some() {
                    self.cancel(ctx);
                } else {
                    self.pending = None;
                    self.automatic = false;
                }
            }
            return;
        }
        if self.pending.is_some()
            || self.open
            || self.ready.is_some()
            || self.installing
            || self.confirm
        {
            return;
        }
        let Some(publisher) = Publisher::built_in() else {
            return;
        };
        if let Some(left) = self
            .last_check
            .and_then(|t| INTERVAL.checked_sub(t.elapsed()))
        {
            ctx.request_repaint_after(left);
            return;
        }
        self.last_check = Some(std::time::Instant::now());
        self.automatic = true;
        self.start(ctx, move || {
            publisher
                .check()
                .map(checked)
                .map_err(|e| io::Error::other(format!("{e:#}")))
        });
    }

    fn stage(&mut self, ctx: &egui::Context, update: Arc<Update>) {
        let download = Arc::new(Download::default());
        self.downloading(ctx, update.version());
        self.download = Some(download.clone());
        self.start(ctx, move || {
            install::stage(update, &download).map(Reply::Ready)
        });
    }

    /// Only the normal exit path calls this, after the confirmation and all
    /// unsaved work have been dealt with.
    pub(super) fn install(&mut self, ctx: &egui::Context) {
        let Some(ready) = self.ready.take() else {
            return;
        };
        self.installing = true;
        self.automatic = false;
        toast::dismiss(ctx, NOTICE);
        toast::card(
            ctx,
            NOTICE,
            format!("Installing Ruca {}…", ready.version()),
            "Ruca will restart automatically.",
            None,
            Default::default(),
            f64::INFINITY,
        );
        self.start(ctx, move || ready.install().map(Reply::Installed));
    }

    fn follow(&mut self, ctx: &egui::Context) {
        let Some(reply) = self.pending.as_ref().and_then(Job::poll) else {
            return;
        };
        self.pending = None;
        self.download = None;
        self.installing = false;
        let automatic = std::mem::take(&mut self.automatic);
        toast::dismiss(ctx, CANCEL);
        toast::dismiss(ctx, NOTICE);
        match reply {
            Ok(Reply::Checked(u, can_install)) => {
                self.can_install = can_install;
                let u = Arc::new(u);
                self.checked = Some(u.clone());
                if automatic && u.available() && can_install {
                    self.automatic = true;
                    self.stage(ctx, u);
                } else if !self.open && u.available() {
                    toast::action(
                        ctx,
                        format!("Ruca {} is available", u.version()),
                        "Save the verified installer to update.",
                        "View update",
                        NOTICE,
                        f64::INFINITY,
                    );
                }
            }
            Ok(Reply::Downloaded(p)) => {
                self.checked = None;
                self.message = Some(format!("Verified installer saved to {}", p.display()));
            }
            Ok(Reply::Ready(staged)) => {
                if !self.open {
                    toast::action(
                        ctx,
                        format!("Ruca {} is ready to install", staged.version()),
                        "Review the verified download before restarting.",
                        "View update",
                        NOTICE,
                        f64::INFINITY,
                    );
                }
                self.ready = Some(staged);
            }
            Ok(Reply::Installed(next)) => self.installed = Some(next),
            Err(e) => self.message = Some(e.to_string()),
        }
        if !self.open
            && let Some(message) = &self.message
        {
            toast::info(ctx, message);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if toast::acted(ctx, CANCEL) {
            self.cancel(ctx);
        }
        if toast::acted(ctx, NOTICE) && !self.installing {
            self.open = true;
        }
        self.follow(ctx);
        if self.confirm {
            if let Some(ready) = &self.ready {
                let title = format!("Install Ruca {} and restart?", ready.version());
                if let Some(answer) = controls::confirm_always(
                    ctx,
                    "install-ruca",
                    &title,
                    &ready.explain(),
                    "Install and restart",
                ) {
                    self.approved = matches!(answer, controls::Answer::Confirm { .. });
                    self.confirm = false;
                    self.open = !self.approved;
                    ctx.request_repaint();
                }
            } else {
                self.confirm = false;
            }
            return;
        }
        if self.installing {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            egui::Modal::new("installing-update".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    controls::dialog_width(ui, 360.);
                    ui.horizontal(|ui| {
                        crate::motion::spinner(ui);
                        ui.label("Installing the verified update…");
                    });
                    ui.weak("Ruca will restart automatically.");
                });
            return;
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
                            if self.ready.is_some() {
                                ui.label("Verified and ready to install.");
                                if ui.button("Install and restart…").clicked() {
                                    self.confirm = true;
                                }
                            } else if self.can_install && ui.button("Download update").clicked() {
                                self.stage(ctx, u.clone());
                            }
                            if self.pending.is_none()
                                && let Some(dir) = crate::picker::folder(
                                    &ui.button("Save verified installer…"),
                                    ("verified-installer", u.version(), &u.artifact().file),
                                    None,
                                )
                            {
                                self.ready = None;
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

impl Desktop {
    pub(super) fn update_frame(&mut self, ctx: &egui::Context) {
        self.updates
            .background(ctx, self.settings.background_updates);
        self.updates.show(ctx);
        if std::mem::take(&mut self.updates.approved) {
            if self.next.is_none() {
                self.next = Some(Navigation::InstallUpdate);
            } else {
                self.updates.open = true;
            }
        }
        if let Some(next) = self.updates.installed.take() {
            self.next = Some(match next {
                install::Next::Restart => Navigation::Restart,
                #[cfg(windows)]
                install::Next::InstallerRestarts => Navigation::Quit,
            });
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
    pub(super) fn offered(folder: &Path) -> io::Result<Update> {
        let package = folder.join("ruca-test.zip");
        fs::write(&package, "installer")?;
        offer_file(folder, &package)
    }

    pub(super) fn offer_file(folder: &Path, package: &Path) -> io::Result<Update> {
        let secret = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let secret = Ed25519KeyPair::from_pkcs8(secret.as_ref()).unwrap();
        let key = folder.join("publisher.pub");
        fs::write(&key, STANDARD.encode(secret.public_key()))?;
        let release = ruca_update::Release {
            version: ruca_update::Version::new(99, 0, 0),
            artifacts: [(
                ruca_update::target(),
                ruca_update::describe(package).map_err(io::Error::other)?,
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
    #[test]
    fn automatic_download_is_opt_in_and_does_not_follow_runtime_feeds() {
        let ctx = egui::Context::default();
        assert!(!crate::state::Settings::default().background_updates);
        let mut updates = Updates::default();
        updates.background(&ctx, false);
        assert!(updates.pending.is_none());
        if Publisher::built_in().is_none() {
            updates.background(&ctx, true);
            assert!(updates.pending.is_none());
        }
        // An outstanding check cannot start a download once consent ends.
        updates.automatic = true;
        updates.pending = Some(Job::start(&ctx, || Err(io::Error::other("stale"))));
        updates.background(&ctx, false);
        assert!(updates.pending.is_none() && !updates.automatic);
    }
}
