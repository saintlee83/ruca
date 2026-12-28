//! The editor's Setup: the script each worktree of a New run runs before its agent starts.
//!
//! It runs while nobody watches, so what is saved is the text its owner read and allowed here.
//! Trusting a script for workspaces made by hand allows nothing here.
use super::theme;
use crate::{job::Job, settings::setup::script_preview};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::{Project, Store, repo_hooks::CommandText};
use std::{io, path::PathBuf};
#[cfg(all(test, unix))]
mod tests;

const HELP: &str = "The project's setup script prepares each new worktree before the agent starts. It runs without asking you, but only as long as it is exactly the text you allow here.";

#[derive(Default)]
pub(super) struct Setup {
    /// The text its owner allowed, which is what the automation keeps.
    pub(super) allowed: Option<String>,
    /// The project and the base whose script is read or shown.
    source: Option<(PathBuf, String)>,
    pending: Option<Job<Option<CommandText>>>,
    found: Option<io::Result<Option<CommandText>>>,
}

impl Setup {
    pub(super) fn allowing(allowed: Option<String>) -> Self {
        Self {
            allowed,
            ..Default::default()
        }
    }

    /// Reads the script that a worktree from this base would have.
    fn load(&mut self, ui: &Ui, store: &Store, project: &Project, base: &str) {
        let source = Some((project.path.clone(), base.to_owned()));
        if self.source != source {
            self.source = source;
            self.found = None;
            let (store, project, base) = (store.clone(), project.clone(), base.to_owned());
            self.pending = Some(Job::start(ui.ctx(), move || {
                let base = Some(base.as_str()).filter(|base| !base.is_empty());
                store.new_worktree_setup(&project, base)
            }));
        }
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            self.found = Some(result);
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, store: &Store, project: &Project, base: &str) {
        let p = theme::palette(ui.ctx());
        ui.label("Setup").on_hover_text(HELP);
        ui.vertical(|ui| {
            if !cfg!(unix) {
                ui.weak("Not available. Setup requires a POSIX shell on this host.");
                return;
            }
            self.load(ui, store, project, base);
            let script = match &self.found {
                Some(Ok(script)) => script.as_ref(),
                _ => None,
            };
            let mut on = self.allowed.is_some();
            let label = "Run setup for each new workspace";
            let choice = ui
                .add_enabled(on || script.is_some(), egui::Checkbox::new(&mut on, label))
                .on_hover_text(HELP);
            if choice.changed() {
                self.allowed = script.filter(|_| on).map(|script| script.content.clone());
            }
            let small = |text: String| RichText::new(text).size(12.);
            let warn = |ui: &mut Ui, text: &str| {
                let text = small(text.to_owned()).color(p.status_warning);
                ui.add(egui::Label::new(text).wrap());
            };
            let script = match &self.found {
                None => {
                    crate::motion::spinner(ui);
                    return;
                }
                Some(Err(error)) => {
                    let text = small(format!("Could not read the setup script. {error}"));
                    ui.add(egui::Label::new(text.color(p.destructive)).wrap());
                    if ui.small_button("Try again").clicked() {
                        self.source = None;
                    }
                    return;
                }
                Some(Ok(None)) => {
                    let text = "A worktree from here gets no setup script: orca.yaml has none, or the project's settings say Never.";
                    ui.add(egui::Label::new(small(text.to_owned()).weak()).wrap());
                    if self.allowed.is_some() {
                        warn(ui, "That is not the script you allowed, so runs are skipped. Turn setup off to run without one.");
                    }
                    return;
                }
                Some(Ok(Some(script))) => script,
            };
            // How much there is to read, as the box shows only its beginning.
            let lines = script.content.lines().count();
            let plural = if lines == 1 { "" } else { "s" };
            ui.weak(small(format!("{} · {lines} line{plural}", script.source)));
            if script_preview(ui, "automation-setup", &script.content) {
                ui.weak(small("Scroll to read the rest.".to_owned()));
            }
            if self.allowed.as_ref().is_some_and(|text| *text != script.content) {
                warn(ui, "This is not the script you allowed, so runs are skipped. Read it before you allow it.");
                if ui.button("Allow this script").clicked() {
                    self.allowed = Some(script.content.clone());
                }
            }
        });
        ui.end_row();
    }
}
