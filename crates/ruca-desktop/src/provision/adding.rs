//! Folders being added as projects, each on its own, and what became of them.
use super::is_repository;
use crate::{Desktop, controls, job::Job, sidebar, toast};
use eframe::egui::{self, RichText};
use ruca_workspace::{Project, Store};
use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
};

/// The folders being added, in order, and what is to be said of those before.
#[derive(Default)]
pub(crate) struct Adding {
    /// Each with the workspace that was open when it began.
    pub(crate) jobs: VecDeque<(Option<PathBuf>, Job<Folders>)>,
    outcome: Option<Outcome>,
}

type Folders = Vec<(PathBuf, io::Result<Added>)>;

pub(crate) struct Added {
    project: Project,
    /// Whether it was not in the list before.
    new: bool,
    rows: sidebar::Rows,
    /// The worktree the folder is in.
    inside: Option<PathBuf>,
}

/// What became of several folders chosen at once, shown unless every one was added.
#[derive(Default)]
struct Outcome {
    added: Vec<(PathBuf, String)>,
    known: Vec<(PathBuf, String)>,
    failed: Vec<(PathBuf, String)>,
}

fn add(store: &Store, folder: &Path, several: bool) -> io::Result<Added> {
    // Git would take it for a folder without a repository.
    crate::refused_folder::check(folder)?;
    // One folder without Git is asked about first, which several cannot be.
    if several && !is_repository(folder) {
        // One that is closed to us or away says so.
        let folder = ruca_workspace::canonical_path(folder).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => io::Error::other("There is no such folder."),
            _ => e,
        })?;
        folder.join(".git").try_exists()?;
        return Err(io::Error::other(
            match folder.ancestors().skip(1).find(|dir| is_repository(dir)) {
                Some(around) => format!(
                    "Inside the repository {}. Add that one instead.",
                    around.display()
                ),
                None => "Not a Git repository. Add it on its own to open it as a folder.".into(),
            },
        ));
    }
    let (project, new) = store.add_new(folder)?;
    // Its row in the sidebar says it when they cannot be read.
    let rows = store.partition_workspaces(&project).unwrap_or_default();
    // A folder inside a linked worktree opens that worktree, not the main one.
    let inside = ruca_workspace::canonical_path(folder)
        .ok()
        .and_then(|path| {
            rows.0
                .iter()
                .map(|w| &w.path)
                .filter(|root| path.starts_with(root))
                .max_by_key(|root| root.components().count())
                .cloned()
        });
    Ok(Added {
        project,
        new,
        rows,
        inside,
    })
}

impl Desktop {
    pub(crate) fn add_project(&mut self, ctx: &egui::Context, folder: PathBuf) {
        self.add_projects(ctx, vec![folder]);
    }

    /// Adds each folder on its own, whatever becomes of the others.
    pub(crate) fn add_projects(&mut self, ctx: &egui::Context, folders: Vec<PathBuf>) {
        let store = self.store.clone();
        let job = Job::start(ctx, move || {
            let several = folders.len() > 1;
            let add = |folder: PathBuf| {
                let added = add(&store, &folder, several);
                (folder, added)
            };
            Ok(folders.into_iter().map(add).collect())
        });
        self.adding.jobs.push_back((self.workspace.clone(), job));
    }

    pub(crate) fn finish_adding(&mut self, ctx: &egui::Context) {
        let Some(result) = self.adding.jobs.front().and_then(|(_, job)| job.poll()) else {
            return;
        };
        let open = self.adding.jobs.pop_front().and_then(|(open, _)| open);
        let folders = match result {
            Ok(folders) => folders,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        let several = folders.len() > 1;
        let mut outcome = Outcome::default();
        let mut first: Option<Added> = None;
        for (folder, result) in folders {
            let mut added = match result {
                Ok(added) => added,
                Err(e) if several => {
                    outcome.failed.push((folder, e.to_string()));
                    continue;
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    return;
                }
            };
            let listing = self.listings.entry(added.project.path.clone());
            let listing = listing.or_default();
            (listing.workspaces, listing.archived) = std::mem::take(&mut added.rows);
            let list = if added.new {
                &mut outcome.added
            } else {
                &mut outcome.known
            };
            list.push((folder, added.project.name.clone()));
            // Of several the first new one opens, as in Orca.
            if first.as_ref().is_none_or(|first| added.new && !first.new) {
                first = Some(added);
            }
        }
        if let Some(first) = first {
            match self.store.list() {
                Ok(projects) => self.projects = projects,
                Err(e) => self.error = Some(e.to_string()),
            }
            self.groups = self.store.groups().unwrap_or_default();
            self.listings_stale = true;
            // Whoever went elsewhere, typed or has a dialog open meanwhile stays there: the
            // project is in the list. Of folders added one after the other the last one opens.
            let free = self.workspace == open && !self.asking() && !self.has_edits();
            if self.adding.jobs.is_empty() && free {
                self.select_project(Some(first.project), first.inside);
            }
        }
        if !several {
            return;
        }
        if outcome.known.is_empty() && outcome.failed.is_empty() {
            let names: Vec<_> = outcome.added.into_iter().map(|(_, name)| name).collect();
            let said = match names.len() {
                many @ 6.. => format!("Added {many} projects"),
                _ => format!("Added {}", names.join(", ")),
            };
            toast::info(ctx, said);
            return;
        }
        let shown = self.adding.outcome.get_or_insert_default();
        shown.added.extend(outcome.added);
        shown.known.extend(outcome.known);
        shown.failed.extend(outcome.failed);
    }

    /// Says what became of several folders once no other dialog is open.
    pub(crate) fn adding_dialog(&mut self, ctx: &egui::Context) {
        if self.adding.outcome.is_none() || self.asking() {
            return;
        }
        let Some(outcome) = self.adding.outcome.take() else {
            return;
        };
        let Outcome {
            added,
            known,
            failed,
        } = &outcome;
        let all = added.len() + known.len() + failed.len();
        let mut done = false;
        let modal = egui::Modal::new("added-projects".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 72.0).clamp(280.0, 472.0));
                let title = format!("Added {} of {all} folders", added.len());
                ui.label(RichText::new(title).size(16.0).strong());
                let room = (ctx.screen_rect().height() - 180.0).max(120.0);
                egui::ScrollArea::vertical()
                    .max_height(room)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (heading, rows) in [
                            ("Not added", failed),
                            ("In the list already", known),
                            ("Added", added),
                        ] {
                            if rows.is_empty() {
                                continue;
                            }
                            ui.add_space(8.0);
                            ui.label(RichText::new(heading).strong());
                            for (folder, text) in rows {
                                ui.label(folder.display().to_string());
                                ui.label(RichText::new(text).size(12.0).weak());
                            }
                        }
                    });
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    done = controls::primary_button(ui, true, "Done").clicked();
                });
            });
        if !done && !modal.should_close() {
            self.adding.outcome = Some(outcome);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
