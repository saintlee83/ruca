//! Orca's Worktree location: a folder of the project's own for its new worktrees.
use super::quiet;
use crate::{Project, provision::expand_home, state::Settings, theme};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::{worktree_place, worktree_risk};
use std::path::Path;

#[cfg(test)]
mod tests;

/// Where new worktrees go as an empty field shows it: in the project's own folder, or in the
/// directory of the settings.
pub(crate) fn usual(settings: &Settings, own: Option<&Path>) -> String {
    match (own, settings.workspace_directory.trim()) {
        (Some(own), _) => own.display().to_string(),
        (None, "") => "Ruca's data directory".to_owned(),
        (None, shared) => shared.to_owned(),
    }
}

pub(super) fn show(ui: &mut Ui, settings: &Settings, project: &Project, typed: &mut String) {
    let width = ui.available_width();
    let label = ui
        .horizontal_wrapped(|ui| {
            let label = ui.label(RichText::new("Worktree location").size(14.0));
            if !typed.trim().is_empty() && ui.button("Use global").clicked() {
                typed.clear();
            }
            label.id
        })
        .inner;
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(typed)
                .hint_text(usual(settings, None))
                .desired_width((width - 80.0).clamp(60.0, 420.0)),
        )
        .labelled_by(label);
        let salt = ("worktree-location", &project.path);
        if let Some(folder) = crate::picker::folder(&ui.button("Browse"), salt, None) {
            *typed = folder.display().to_string();
        }
    });
    quiet(
        ui,
        "Relative paths resolve from this project root. Worktrees that exist stay where they are.",
    );
    let folder = expand_home(typed);
    if folder.as_os_str().is_empty() {
        return;
    }
    let p = theme::palette(ui.ctx());
    match worktree_place(&project.path, &folder) {
        Ok(place) => {
            let shown = place.join("<branch>").display().to_string();
            quiet(ui, &format!("New worktrees go to {shown}"));
            if let Some(risk) = worktree_risk(&place) {
                ui.colored_label(p.status_warning, risk);
            }
        }
        Err(e) => {
            ui.colored_label(p.destructive, e.to_string());
        }
    }
}
