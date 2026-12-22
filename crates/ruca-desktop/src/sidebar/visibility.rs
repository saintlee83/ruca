//! Visibility is a per-project preference. Nothing here archives a checkout,
//! changes its registration, or interrupts a running session.
use super::*;
use ruca_workspace::lineage::{CreationSource, WorkspaceDetails};
use std::collections::BTreeSet;

pub(crate) struct Visibility {
    project: Project,
    hidden: bool,
    shown: BTreeSet<String>,
    by_folder: BTreeMap<PathBuf, Vec<(String, String)>>,
}

impl Visibility {
    pub(super) fn show(&mut self, ui: &mut Ui) {
        ui.heading("Worktree visibility");
        ui.label(RichText::new(&self.project.name).strong());
        ui.label("These worktrees have no recorded Ruca source. They may have been created elsewhere or with an earlier version of Ruca.");
        ui.checkbox(&mut self.hidden, "Hide worktrees without a recorded source");
        ui.weak("Checked worktrees stay visible. Hiding a worktree keeps its files and sessions.");
        ui.horizontal(|ui| {
            if ui.button("Show all").clicked() {
                self.hidden = false;
                self.shown.clear();
            }
            if ui.button("Keep hidden").clicked() {
                self.hidden = true;
                self.shown.clear();
            }
        });
        if self.by_folder.is_empty() {
            ui.weak("No worktrees with an unknown source.");
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("visibility-rows")
            .max_height((ui.ctx().screen_rect().height() - 330.).clamp(80., 330.))
            .show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for (parent, rows) in &self.by_folder {
                    let path = parent.display().to_string();
                    ui.add(Label::new(RichText::new(&path).weak().size(12.)).truncate())
                        .on_hover_text(&path);
                    for (path, name) in rows {
                        let mut show = !self.hidden || self.shown.contains(path);
                        if ui.checkbox(&mut show, name).on_hover_text(path).changed() {
                            if !self.hidden {
                                // The first unchecked row turns the others into exceptions.
                                self.hidden = true;
                                self.shown = self
                                    .by_folder
                                    .values()
                                    .flatten()
                                    .map(|(path, _)| path.clone())
                                    .collect();
                            }
                            if show {
                                self.shown.insert(path.clone());
                            } else {
                                self.shown.remove(path);
                            }
                        }
                    }
                }
            });
    }

    pub(super) fn save(self, app: &mut Desktop) {
        let key = self.project.path.to_string_lossy().into_owned();
        if self.hidden {
            app.settings.external_worktrees.insert(key, self.shown);
        } else {
            app.settings.external_worktrees.remove(&key);
        }
        app.scroll_to_current = true;
    }
}

impl Desktop {
    pub(crate) fn workspace_details(
        &self,
        project: &Project,
        path: &Path,
    ) -> Option<&WorkspaceDetails> {
        self.listings.get(&project.path)?.details.get(path)
    }

    pub(crate) fn worktree_visibility(&mut self, project: Project) {
        let key = project.path.to_string_lossy();
        let selected = self.settings.external_worktrees.get(key.as_ref());
        let mut by_folder = BTreeMap::<PathBuf, Vec<_>>::new();
        let (workspaces, metadata) = self.listed(&project);
        for w in workspaces {
            if w.is_main
                || self
                    .workspace_details(&project, &w.path)
                    .is_none_or(|d| d.creation.is_some())
            {
                continue;
            }
            by_folder
                .entry(w.path.parent().unwrap_or(&w.path).to_owned())
                .or_default()
                .push((
                    w.path.to_string_lossy().into_owned(),
                    card_title(w, metadata.get(&w.path)).to_owned(),
                ));
        }
        self.error = None;
        self.prompt = Some(Prompt::Visibility(Box::new(Visibility {
            project,
            hidden: selected.is_some(),
            shown: selected.cloned().unwrap_or_default(),
            by_folder,
        })));
    }

    pub(super) fn hidden_by_source(&self, project: &Project, workspace: &Workspace) -> bool {
        if workspace.is_main || project.kind != ProjectKind::Git {
            return false;
        }
        let Some(details) = self.workspace_details(project, &workspace.path) else {
            // A pending or failed catalog read is not an external checkout.
            return false;
        };
        match details.creation.map(|c| c.source) {
            Some(CreationSource::Cli) => self.settings.hide_cli_workspaces,
            Some(CreationSource::Paired) => self.settings.hide_paired_workspaces,
            Some(CreationSource::Automation) => self.settings.hide_automation_workspaces,
            Some(CreationSource::Desktop | CreationSource::Unknown) => false,
            None => self
                .settings
                .external_worktrees
                .get(project.path.to_string_lossy().as_ref())
                .is_some_and(|shown| !shown.contains(workspace.path.to_string_lossy().as_ref())),
        }
    }

    pub(super) fn hidden_worktree_rows(&mut self, ui: &mut Ui, excluded: &[String]) {
        let mut open = None;
        for project in &self.projects {
            if excluded.iter().any(|p| Path::new(p) == project.path)
                || !self
                    .settings
                    .external_worktrees
                    .contains_key(project.path.to_string_lossy().as_ref())
            {
                continue;
            }
            let count = self
                .listed(project)
                .0
                .iter()
                .filter(|w| {
                    self.hidden_by_source(project, w)
                        && self
                            .workspace_details(project, &w.path)
                            .is_some_and(|d| d.creation.is_none())
                })
                .count();
            if count > 0 {
                ui.horizontal(|ui| {
                    if ui
                        .small_button("Show…")
                        .on_hover_text("Review hidden worktrees")
                        .clicked()
                    {
                        open = Some(project.clone());
                    }
                    ui.add(
                        Label::new(
                            RichText::new(format!("{count} hidden · {}", project.name))
                                .weak()
                                .size(12.),
                        )
                        .truncate(),
                    );
                });
            }
        }
        if let Some(project) = open {
            self.worktree_visibility(project);
        }
    }
}
