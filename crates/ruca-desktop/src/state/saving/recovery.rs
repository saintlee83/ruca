//! Only the desktop snapshot is repairable here. Keep project registrations,
//! working files, credentials and session databases outside this operation.
use super::{Desktop, FILE, Saved, egui, io, lock, replace};
use crate::{Navigation, Page, RESTORE_FAILED, controls, toast};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use ring::digest::{SHA256, digest};
use std::{
    io::{Read, Write},
    path::Path,
};

#[cfg(test)]
mod tests;

const BACKUP: &str = "desktop.recovery.json";
const REVIEW: &str = "review-desktop-recovery";
const LIMIT: u64 = 16 * 1024 * 1024;
type Version = [u8; 32];

fn version(bytes: &[u8]) -> Version {
    digest(&SHA256, bytes)
        .as_ref()
        .try_into()
        .expect("SHA-256 has 32 bytes")
}

fn changed() -> io::Error {
    io::Error::other("Desktop state changed on disk. Reopen Ruca before trying again.")
}

#[derive(Default)]
pub(super) struct Recovery {
    original: Option<Version>,
    dialog: Option<Dialog>,
    applied: bool,
}

impl Recovery {
    pub(super) fn unreadable(&mut self, bytes: &[u8]) {
        if bytes.len() as u64 <= LIMIT {
            self.original = Some(version(bytes));
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Repair {
    Backup(Version),
    Fresh,
}

enum Dialog {
    Save(Option<Version>),
    Choose {
        backup: Option<Version>,
        selected: Option<Repair>,
    },
    Unavailable,
}

// Read only the two fixed names in the application's profile. Refuse
// directories, links and oversized state before offering a replacement.
fn read(profile: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    let dir = Dir::open_ambient_dir(profile, cap_std::ambient_authority())?;
    match dir.symlink_metadata(name) {
        Ok(meta) if meta.is_file() && meta.len() <= LIMIT => {}
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(name, &options)?;
    let meta = file.metadata()?;
    if !meta.is_file() || cap_fs_ext::MetadataExt::nlink(&meta) != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        let forbidden = if name == BACKUP { 0o077 } else { 0o022 };
        if meta.uid() != dir.dir_metadata()?.uid() || meta.mode() & forbidden != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredCopy {
    format: u8,
    desktop: Saved,
}

fn decode(bytes: &[u8]) -> io::Result<Saved> {
    let copy = serde_json::from_slice::<StoredCopy>(bytes)?;
    if copy.format != 1 {
        return Err(io::Error::other("Unsupported recovery copy."));
    }
    let mut state = copy.desktop;
    state.window = state.window.sanitized();
    state.page = Page::Workbench;
    // A layout must not re-enable a private text store after opt-out.
    state.settings.remember_chat_text = false;
    Ok(state)
}

fn backup_version(profile: &Path) -> io::Result<Option<Version>> {
    let Some(bytes) = read(profile, BACKUP)? else {
        return Ok(None);
    };
    decode(&bytes)?;
    Ok(Some(version(&bytes)))
}

fn partial(profile: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other(
            "This layout is too large for desktop recovery.",
        ));
    }
    let mut file = tempfile::NamedTempFile::new_in(profile)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

pub(super) fn archive(profile: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = format!("desktop.unreadable-{}.json", ruca_sessions::Uuid::new_v4());
    partial(profile, bytes)?.persist_noclobber(profile.join(name))?;
    Ok(())
}

fn save_copy(profile: &Path, mut desktop: Saved, expected: Option<Version>) -> io::Result<()> {
    desktop.settings.remember_chat_text = false;
    desktop.page = Page::Workbench;
    let bytes = serde_json::to_vec_pretty(&StoredCopy { format: 1, desktop })?;
    decode(&bytes)?;
    let file = partial(profile, &bytes)?;
    let _guard = lock(profile)?;
    if backup_version(profile)? != expected {
        return Err(changed());
    }
    if expected.is_some() {
        file.persist(profile.join(BACKUP))?;
    } else {
        file.persist_noclobber(profile.join(BACKUP))?;
    }
    Ok(())
}

fn repair(profile: &Path, original: Version, choice: Repair) -> io::Result<()> {
    let _guard = lock(profile)?;
    let broken = read(profile, FILE)?
        .filter(|bytes| {
            version(bytes) == original && serde_json::from_slice::<Saved>(bytes).is_err()
        })
        .ok_or_else(changed)?;
    let restored = match choice {
        Repair::Fresh => Saved::default(),
        Repair::Backup(expected) => {
            let copy = read(profile, BACKUP)?
                .filter(|bytes| version(bytes) == expected)
                .ok_or_else(changed)?;
            decode(&copy)?
        }
    };
    let bytes = serde_json::to_vec_pretty(&restored)?;
    archive(profile, &broken)?;
    if read(profile, FILE)?.as_ref() != Some(&broken) {
        return Err(changed());
    }
    replace(profile, &bytes)
}

impl Desktop {
    fn review_desktop(&mut self, ctx: &egui::Context) {
        if self.next.is_some() || self.form.is_some() || self.prompt.is_some() {
            return;
        }
        let recovery = &mut self.window_writes.recovery;
        if recovery.applied {
            self.next = Some(Navigation::Restart);
            return;
        }
        let profile = self.store.profile_dir();
        recovery.dialog = Some(if self.save_locked {
            let observed = read(profile, FILE).ok().flatten().map(|b| version(&b));
            if observed.is_some() && observed == recovery.original {
                Dialog::Choose {
                    backup: backup_version(profile).ok().flatten(),
                    selected: None,
                }
            } else {
                Dialog::Unavailable
            }
        } else {
            backup_version(profile).map_or(Dialog::Unavailable, Dialog::Save)
        });
        ctx.request_repaint();
    }

    pub(crate) fn recovery_settings(&mut self, ui: &mut egui::Ui) {
        let label = if self.window_writes.recovery.applied {
            "Restart now"
        } else if self.save_locked {
            "Review recovery"
        } else {
            "Save recovery copy…"
        };
        ui.weak("Keep one private copy of your desktop settings and tabs for use if the layout cannot be opened.");
        if ui.button(label).clicked() {
            self.review_desktop(ui.ctx());
        }
    }

    pub(crate) fn repair_desktop(&mut self, choice: Repair) -> io::Result<()> {
        let recovery = &mut self.window_writes.recovery;
        let prior = recovery
            .original
            .filter(|_| self.save_locked && !recovery.applied)
            .ok_or_else(changed)?;
        repair(self.store.profile_dir(), prior, choice)?;
        // This process must stay write-locked even if a restart fails.
        recovery.applied = true;
        Ok(())
    }

    pub(crate) fn desktop_recovery(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.restore_notice) {
            let repaired = self.window_writes.recovery.applied;
            toast::card(
                ctx,
                RESTORE_FAILED,
                if repaired {
                    "Desktop recovery saved"
                } else {
                    "Session restore failed"
                },
                if repaired {
                    "Restart to load the recovered desktop."
                } else {
                    "Settings and tabs will stay unsaved. The previous file is preserved."
                },
                Some(("Restart now".into(), RESTORE_FAILED)),
                toast::Card {
                    quiet: (!repaired).then(|| ("Review recovery".into(), REVIEW)),
                    ..Default::default()
                },
                f64::INFINITY,
            );
        }
        if toast::acted(ctx, RESTORE_FAILED) && self.next.is_none() {
            self.next = Some(Navigation::Restart);
        }
        if toast::acted(ctx, REVIEW) {
            self.review_desktop(ctx);
        }
        let Some(mut dialog) = self.window_writes.recovery.dialog.take() else {
            return;
        };
        let modal = egui::Modal::new("desktop-recovery".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| dialog.show(ui, self.store.profile_dir()));
        if modal.should_close() || matches!(modal.inner, Some(Intent::Cancel)) {
            if self.save_locked {
                self.restore_notice = true;
            }
            if self.page != Page::Settings {
                self.settings_visit.restore_after_modal();
            }
        } else if let Some(Intent::Save(expected)) = modal.inner {
            match save_copy(self.store.profile_dir(), self.snapshot(ctx), expected) {
                Ok(()) => toast::info(ctx, "Desktop recovery copy saved."),
                Err(e) => self.error = Some(format!("Could not save a recovery copy. {e}")),
            }
        } else if let Some(Intent::Apply(choice)) = modal.inner
            && self.next.is_none()
        {
            toast::dismiss(ctx, RESTORE_FAILED);
            self.next = Some(Navigation::Recover(choice));
        } else {
            self.window_writes.recovery.dialog = Some(dialog);
        }
    }
}

enum Intent {
    Cancel,
    Save(Option<Version>),
    Apply(Repair),
}

impl Dialog {
    fn show(&mut self, ui: &mut egui::Ui, profile: &Path) -> Option<Intent> {
        ui.set_width((ui.ctx().screen_rect().width() - 64.).clamp(200., 470.));
        let (label, confirm) = match self {
            Self::Save(previous) => {
                ui.heading("Save a recovery copy");
                ui.label("The copy includes settings, quick commands, review notes and tab locations. Unsaved edits and chat drafts stay out of the copy.");
                ui.weak("Ruca stores the copy unencrypted in this profile. A new copy replaces the previous one.");
                let label = if previous.is_some() {
                    "Replace copy"
                } else {
                    "Save copy"
                };
                (label, Some(Intent::Save(*previous)))
            }
            Self::Choose { backup, selected } => {
                ui.heading("Choose desktop state");
                ui.label("Repair the layout and restart Ruca. Projects, files and session history stay in place. The unreadable file will be kept in the profile.");
                if let Some(stamp) = backup {
                    ui.radio_value(
                        selected,
                        Some(Repair::Backup(*stamp)),
                        "Restore recovery copy",
                    );
                } else {
                    ui.weak("No readable recovery copy is available.");
                }
                ui.radio_value(
                    selected,
                    Some(Repair::Fresh),
                    "Start with default desktop settings and tabs",
                );
                ("Repair and restart", selected.map(Intent::Apply))
            }
            Self::Unavailable => {
                ui.heading("Desktop recovery unavailable");
                ui.label("Check the profile folder and file permissions, then reopen Ruca. No files have been replaced.");
                if ui.button("Copy profile path").clicked() {
                    ui.ctx().copy_text(profile.display().to_string());
                }
                return ui
                    .button("Close recovery")
                    .clicked()
                    .then_some(Intent::Cancel);
            }
        };
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Cancel").clicked() {
                return Some(Intent::Cancel);
            }
            if ui
                .add_enabled(confirm.is_some(), egui::Button::new(label))
                .clicked()
            {
                return confirm;
            }
            None
        })
        .inner
    }
}
