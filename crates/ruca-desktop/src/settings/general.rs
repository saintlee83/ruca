//! General settings, in the same order as the search results. A nested
//! result can land inside Workspace folder without switching workspaces.
use super::{
    Desktop, Pane, RichText, Ui, WORKSPACE_FOLDER, controls, egui, group, named, nav_row, quiet,
    row, theme,
};
use crate::updates::Updates;

#[cfg(test)]
mod tests;

const REVIEW: &str = "Review workspaces";
const CHECK: &str = "Check for updates…";
pub(super) const ENTRIES: &[&str] = &[
    CHECK,
    crate::updates::AUTO,
    crate::tray::LABEL,
    #[cfg(windows)]
    crate::tray::MINIMIZE,
    "Getting started",
    WORKSPACE_FOLDER,
    "Workspace directory",
    "Folder per project",
    REVIEW,
    crate::browser::home::LABEL,
    "Default search engine",
    crate::browser::zoom::LABEL,
    crate::browser::zoom::REMEMBER,
    #[cfg(target_os = "macos")]
    crate::browser::idle::LABEL,
    "Open in apps",
    "Confirmations",
    "Desktop recovery",
];

pub(super) fn destination(pane: Pane, setting: &str) -> Option<&'static str> {
    (pane == Pane::General && matches!(setting, "Workspace directory" | "Folder per project"))
        .then_some(WORKSPACE_FOLDER)
}

pub(super) fn matches(setting: &str, wanted: &str) -> bool {
    let words = match setting {
        CHECK => "version about ruca software update",
        crate::updates::AUTO => "background automatic update installer download",
        crate::tray::LABEL => "show status icon system tray menu bar",
        #[cfg(windows)]
        crate::tray::MINIMIZE => "close window hide minimize system tray",
        "Getting started" => "checklist onboarding setup guide",
        "Workspace directory" => "workspace path worktree location worktree directory",
        "Folder per project" => "per project folders project subfolder",
        REVIEW => "cleanup clean up delete worktrees manual",
        crate::browser::home::LABEL => "browser homepage start page new tab url",
        "Default search engine" => "browser address bar google bing duckduckgo kagi",
        crate::browser::zoom::REMEMBER => "browser site page zoom remember fit width private",
        crate::browser::zoom::LABEL => "browser page zoom scale default new tab site percentage",
        #[cfg(target_os = "macos")]
        crate::browser::idle::LABEL => "browser memory saver sleep release idle inactive tabs",
        "Open in apps" => "custom editor application add app terminal command",
        "Confirmations" => "ask again",
        "Desktop recovery" => "repair profile restore backup recovery copy desktop state",
        _ => return false,
    };
    words.contains(wanted)
}

fn update_row(ui: &mut Ui, enabled: bool) -> bool {
    let clicked = ui
        .horizontal_wrapped(|ui| {
            ui.label(RichText::new(concat!("Ruca ", env!("CARGO_PKG_VERSION"))).size(14.));
            ui.add_enabled(enabled, egui::Button::new(CHECK)).clicked()
        })
        .inner;
    if !enabled {
        quiet(ui, "This build has no configured update source.");
    }
    clicked
}

fn engine_choice(ui: &mut Ui, current: &'static str, compact: bool) -> Option<&'static str> {
    let engines = &crate::browser::ENGINES;
    if !compact {
        return controls::segmented(ui, current, engines);
    }
    let name = engines.iter().find(|(id, _)| *id == current)?.1;
    let mut next = current;
    egui::ComboBox::from_id_salt("default-search-engine")
        .selected_text(name)
        .show_ui(ui, |ui| {
            for &(id, label) in engines {
                ui.selectable_value(&mut next, id, label);
            }
        });
    (next != current).then_some(next)
}

impl Desktop {
    pub(super) fn general_settings(&mut self, ui: &mut Ui) {
        group(ui, "Updates", |ui| {
            if update_row(ui, Updates::configured()) {
                self.updates.open(ui.ctx());
            }
            let signed = ruca_update::Publisher::built_in().is_some();
            ui.add_enabled_ui(signed, |ui| {
                controls::switch_row(
                    ui,
                    &mut self.settings.background_updates,
                    crate::updates::AUTO,
                );
            });
            quiet(
                ui,
                if signed {
                    "Check at startup and every 12 hours. Ruca verifies the download and asks before installing and restarting."
                } else {
                    "Automatic updates require a publisher built into Ruca."
                },
            );
        });
        group(ui, "Window", |ui| {
            controls::switch_row(ui, &mut self.settings.show_tray, crate::tray::LABEL);
            quiet(
                ui,
                "The icon turns amber when an agent needs your attention.",
            );
            if self.tray.unavailable {
                quiet(
                    ui,
                    "This desktop could not show the icon. Turn the setting off and on to try again.",
                );
            }
            #[cfg(windows)]
            ui.add_enabled_ui(self.settings.show_tray && !self.tray.unavailable, |ui| {
                controls::switch_row(
                    ui,
                    &mut self.settings.minimize_to_tray,
                    crate::tray::MINIMIZE,
                );
                quiet(
                    ui,
                    "Closing the window keeps Ruca running. Click the tray icon to bring it back.",
                );
            });
        });
        group(ui, "Workspaces", |ui| {
            if nav_row(ui, "Getting started", "Open the setup checklist").clicked() {
                self.open_checklist(ui.ctx());
            }
            let place = match self.settings.workspace_directory.trim() {
                "" => "Ruca's data directory".to_owned(),
                place => place.to_owned(),
            };
            if nav_row(ui, WORKSPACE_FOLDER, &place).clicked() {
                self.settings_sub = Some(WORKSPACE_FOLDER);
            }
            let about = "See every worktree and choose which to delete";
            if nav_row(ui, REVIEW, about).clicked() {
                self.open_cleanup(ui.ctx());
            }
        });
        group(ui, "Browser", |ui| {
            crate::browser::home::settings(ui, &mut self.settings.browser_home_page);
            let compact = ui.available_width() < 320.;
            let current: &'static str = crate::browser::ENGINES
                .iter()
                .find(|(e, _)| *e == self.settings.search_engine)
                .map_or("google", |(e, _)| e);
            let engine = row(
                ui,
                "Default search engine",
                "Search engine used when typing non-URL text in the address bar.",
                |ui| engine_choice(ui, current, compact),
            );
            if let Some(engine) = engine {
                self.settings.search_engine = engine.to_owned();
            }
            crate::browser::zoom::settings(ui, &mut self.settings);
            #[cfg(target_os = "macos")]
            crate::browser::idle::settings(ui, &mut self.settings.browser_idle_hours);
        });
        group(ui, "Open in apps", |ui| {
            for (name, _) in crate::sidebar::editors() {
                let hidden = &mut self.settings.open_in_hidden;
                let mut shown = !hidden.iter().any(|h| h == name);
                if controls::switch_row(ui, &mut shown, name).changed() {
                    hidden.retain(|h| h != name);
                    if !shown {
                        hidden.push(name.to_string());
                    }
                }
            }
            let mut removed = None;
            for (at, (name, command)) in self.settings.open_in_apps.iter().enumerate() {
                controls::rule(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::Label::new(RichText::new(name).size(14.0)).truncate())
                        .on_hover_text(name);
                    ui.add(
                        egui::Label::new(RichText::new(command).font(theme::mono(12.0)).weak())
                            .truncate(),
                    )
                    .on_hover_text(command);
                    if ui.small_button("Remove app").clicked() {
                        removed = Some(at);
                    }
                });
            }
            if let Some(at) = removed {
                self.settings.open_in_apps.remove(at);
            }
            // The new app's fields, kept between frames until it is added.
            let id = egui::Id::new("open-in-new-app");
            let (mut name, mut command): (String, String) =
                ui.data(|d| d.get_temp(id)).unwrap_or_default();
            let width = ui.available_width();
            controls::rule(ui);
            ui.horizontal_wrapped(|ui| {
                named(
                    ui.add(
                        egui::TextEdit::singleline(&mut name)
                            .id_salt("app-name")
                            .hint_text("App name")
                            .desired_width((width - 10.).min(140.0)),
                    ),
                    "App name",
                );
                named(
                    ui.add(
                        egui::TextEdit::singleline(&mut command)
                            .id_salt("app-command")
                            .hint_text("Terminal command")
                            .desired_width((width - 10.).min(220.0)),
                    ),
                    "Terminal command",
                );
                let ready = !name.trim().is_empty() && !command.trim().is_empty();
                if ui
                    .add_enabled(ready, egui::Button::new("Add app"))
                    .clicked()
                {
                    let app = (name.trim().to_owned(), command.trim().to_owned());
                    self.settings.open_in_apps.push(app);
                    (name, command) = Default::default();
                    crate::focus::fields_changed(ui);
                }
            });
            quiet(
                ui,
                "The command you would type in Terminal to open this app.",
            );
            ui.data_mut(|d| d.insert_temp(id, (name, command)));
        });
        group(ui, "Confirmations", |ui| {
            self.settings.skipped_confirmations.retain(|key| {
                !matches!(
                    key.as_str(),
                    crate::automations::DELETE_KEY
                        | crate::sidebar::DELETE_GROUP_KEY
                        | "delete-artifact"
                )
            });
            if self.settings.skipped_confirmations.is_empty() {
                quiet(ui, "Every confirmation is asked.");
            }
            let mut again = None;
            for (index, key) in self.settings.skipped_confirmations.iter().enumerate() {
                let name = match key.as_str() {
                    crate::workbench::CLOSE_PINNED_KEY => "Confirm before closing pinned tabs",
                    other => other,
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(name).size(13.5));
                    if ui.button("Ask again").clicked() {
                        again = Some(index);
                    }
                });
            }
            if let Some(index) = again {
                self.settings.skipped_confirmations.remove(index);
            }
        });
        group(ui, "Desktop recovery", |ui| self.recovery_settings(ui));
    }
    /// Orca's Workspace folder page: where new worktrees go, one shared folder or a folder
    /// inside each project.
    pub(super) fn workspace_folder(&mut self, ui: &mut Ui) {
        group(ui, WORKSPACE_FOLDER, |ui| {
            let width = ui.available_width();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Workspace directory").size(14.0));
                named(
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.workspace_directory)
                            .hint_text("Ruca's data directory")
                            .desired_width((width - 12.).clamp(60., 320.)),
                    ),
                    "Workspace directory",
                );
                if let Some(folder) =
                    crate::picker::folder(&ui.button("Browse"), "workspace-directory", None)
                {
                    self.settings.workspace_directory = folder.display().to_string();
                }
            });
            quiet(
                ui,
                "Root directory where workspace folders are created. Use a relative path (e.g. .ruca/worktrees) for a per-project location, or an absolute path for one shared folder.",
            );
            let folder = crate::provision::expand_home(&self.settings.workspace_directory);
            let relative = folder.is_relative() && !folder.as_os_str().is_empty();
            ui.add_enabled_ui(!relative, |ui| {
                controls::switch_row(
                    ui,
                    &mut self.settings.folder_per_project,
                    "Folder per project",
                )
                .on_hover_text("Create workspaces inside a repo-named subfolder.");
            });
        });
    }
}
