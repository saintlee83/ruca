use crate::{controls, job::Job};
use eframe::egui;
use ruca_update::Update;
use std::{ffi::OsString, io, path::PathBuf, sync::Arc};

enum Reply {
    Checked(Update),
    Downloaded(PathBuf),
}
#[derive(Default)]
pub(super) struct Updates {
    open: bool,
    checked: Option<Arc<Update>>,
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
    /// Downloads the checked installer into `dir`. It stays on offer until one is saved.
    fn save(&mut self, ctx: &egui::Context, dir: PathBuf) {
        let Some(update) = self.checked.clone() else {
            return;
        };
        self.start(ctx, move || {
            update.download(&dir).map(Reply::Downloaded).map_err(|e| {
                io::Error::other(format!(
                    "Could not save the installer in {}: {e}. Try again or choose another folder.",
                    dir.display()
                ))
            })
        });
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.pending
            && let Some(reply) = job.poll()
        {
            self.pending = None;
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
        let mut again = false;
        let modal = egui::Modal::new("software-updates".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 420.0);
                ui.label(egui::RichText::new("Software updates").size(16.0).strong());
                controls::dialog_body(ui, 110.0, |ui| {
                    if self.pending.is_some() {
                        crate::motion::spinner(ui);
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
                if controls::ghost_button(ui, true, "Close").clicked() {
                    ui.close();
                }
            });
        if modal.should_close() {
            self.open = false;
        }
        if again {
            self.open(ctx);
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
    use std::{
        fs,
        path::Path,
        time::{Duration, Instant},
    };

    #[test]
    fn an_installer_that_could_not_be_saved_stays_on_offer() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let package = temp.path().join("ruca-test.zip");
        fs::write(&package, "installer")?;
        let secret = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let secret = Ed25519KeyPair::from_pkcs8(secret.as_ref()).unwrap();
        let key = temp.path().join("publisher.pub");
        fs::write(&key, STANDARD.encode(secret.public_key()))?;
        let release = ruca_update::Release {
            version: ruca_update::Version::new(99, 0, 0),
            artifacts: [(
                ruca_update::target(),
                ruca_update::describe(&package).map_err(io::Error::other)?,
            )]
            .into(),
        };
        let feed = temp.path().join("release.json");
        fs::write(
            &feed,
            ruca_update::sign(&release, &secret).map_err(io::Error::other)?,
        )?;
        let update = Update::check(feed.to_str().unwrap(), &key).map_err(io::Error::other)?;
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
