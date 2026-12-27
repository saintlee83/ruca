//! What Ruca shows when it cannot open its profile. Started from the Dock or a launcher, it has
//! nowhere to print, and would end without a word.
use crate::{controls, egui};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) struct StartFailure {
    why: String,
    profile: Option<PathBuf>,
}

impl StartFailure {
    /// Says it on the terminal too, where there is one.
    pub(crate) fn new(error: &io::Error) -> Self {
        let failure = Self::of(ruca_workspace::default_profile_dir().ok(), error);
        eprintln!("ruca-desktop: {}", failure.text());
        failure
    }

    fn of(profile: Option<PathBuf>, error: &io::Error) -> Self {
        let why = explain(profile.as_deref(), error);
        Self { why, profile }
    }

    fn text(&self) -> String {
        let place = self.profile.as_ref();
        let place = place.map_or_else(String::new, |p| format!(" Profile: {}", p.display()));
        format!("{}{place}", self.why)
    }

    fn page(&self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            controls::window_drag(ui);
            ui.add_space(ui.available_height() / 4.);
            controls::column(ui, 520., |ui| {
                ui.heading("Ruca could not start");
                ui.add_space(8.);
                ui.label(&self.why);
                if let Some(profile) = &self.profile {
                    ui.add_space(8.);
                    ui.weak("Ruca keeps its projects, chats and settings in this folder:");
                    ui.monospace(profile.display().to_string());
                }
                ui.add_space(12.);
                if ui.button("Quit").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
    }
}

impl eframe::App for StartFailure {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.page(ctx);
    }
}

/// What is wrong and where, and what to do about it.
fn explain(profile: Option<&Path>, error: &io::Error) -> String {
    use io::ErrorKind::{PermissionDenied, QuotaExceeded, ReadOnlyFilesystem, StorageFull};
    // Ruca's own errors say all of it, also what to do.
    let (Some(profile), Some(_)) = (profile, error.raw_os_error()) else {
        return format!("{}.", error.to_string().trim_end_matches('.'));
    };
    let sessions = profile.join("sessions");
    let there = sessions
        .ancestors()
        .find(|path| path.symlink_metadata().is_ok())
        .unwrap_or(profile);
    let place = there.display();
    let why = match error.kind() {
        _ if there.is_symlink() && !there.exists() => format!(
            "{place} leads to a folder that is not there. If it is on another disk, connect that disk."
        ),
        _ if there.is_file() => {
            format!("{place} is a file, where Ruca needs a folder. Move or rename the file.")
        }
        StorageFull | QuotaExceeded => {
            format!("There is no room left on the disk with {place}: {error}. Free some space.")
        }
        ReadOnlyFilesystem => format!(
            "Ruca cannot write in {place}, because the disk is read-only. Make it writable, or set \
             RUCA_HOME to a folder on another disk."
        ),
        PermissionDenied => format!(
            "Ruca may not write in {place}: {error}. Give your user the folder and the right to \
             write in it."
        ),
        _ => format!(
            "Ruca cannot use {place}: {error}. Repair the folder, or set RUCA_HOME to another one."
        ),
    };
    why + " Then start Ruca again."
}

#[cfg(test)]
mod tests;
