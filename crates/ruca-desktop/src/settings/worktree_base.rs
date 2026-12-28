//! Project settings keep their own search. A choice only updates the base
//! of this repository, never an unrelated pending settings edit.
use crate::{controls, job::Job, reach::glance, settings::named};
use eframe::egui;
use ruca_workspace::{Project, Store, reach};
use std::{io, time::Duration};

#[cfg(test)]
mod tests;

const WAIT: f64 = 0.2;
const LIMIT: usize = 20;
const QUERY_BYTES: usize = 2048;

#[derive(Default)]
pub(crate) struct Picker {
    pub(crate) query: String,
    requested: String,
    search_after: f64,
    pending: Option<(String, Job<Vec<String>>)>,
    shown: Option<io::Result<Vec<String>>>,
    error: Option<String>,
    composing: bool,
    /// The base that was chosen, until Git has looked it up.
    saving: Option<Job<String>>,
}

pub(crate) fn short(reference: &str) -> &str {
    ["refs/heads/", "refs/remotes/", "refs/tags/"]
        .iter()
        .find_map(|prefix| reference.strip_prefix(prefix))
        .unwrap_or(reference)
}

fn label(reference: &str, results: &[String]) -> String {
    let name = short(reference);
    if results.iter().any(|s| s != reference && short(s) == name) {
        reference.to_owned()
    } else {
        name.to_owned()
    }
}

impl Picker {
    pub(crate) fn saving(&self) -> bool {
        self.saving.is_some()
    }

    /// What is being saved, for when the page is left.
    pub(super) fn left(&mut self) -> Option<Job<String>> {
        self.saving.take()
    }

    fn saved(&mut self, base: &mut String, limit: Duration) {
        match self.saving.as_ref().and_then(|job| job.settle(limit)) {
            Some(Ok(saved)) => {
                *base = saved;
                *self = Self::default();
            }
            Some(Err(error)) => {
                self.saving = None;
                self.error = Some(error.to_string());
            }
            None => {}
        }
    }

    fn update(&mut self, ctx: &egui::Context, store: &Store, project: &Project, now: f64) {
        let query = self.query.trim();
        if query != self.requested {
            self.requested = query.to_owned();
            self.shown = None;
            self.error = None;
            self.search_after = now + WAIT;
        }
        if let Some((asked, job)) = &self.pending
            && let Some(result) = job.poll()
        {
            if *asked == self.requested {
                self.shown = Some(result);
            }
            self.pending = None;
        }
        if self.composing
            || query.chars().take(2).count() < 2
            || query.len() > QUERY_BYTES
            || self.pending.is_some()
            || self.shown.is_some()
        {
            return;
        }
        if now < self.search_after {
            ctx.request_repaint_after(Duration::from_secs_f64(self.search_after - now));
            return;
        }
        let directory = project.path.clone();
        let store = store.clone();
        let asked = query.to_owned();
        self.pending = Some((
            asked.clone(),
            Job::start(ctx, move || {
                store.search_repo_refs(&directory, &asked, LIMIT, false)
            }),
        ));
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        store: &Store,
        project: &Project,
        base: &mut String,
        // It was chosen elsewhere, or before the page was left, and is not saved yet.
        waits: bool,
    ) {
        self.saved(base, Duration::ZERO);
        let mut choice = None;
        ui.push_id(("worktree-base", &project.path), |ui| {
            if waits || self.saving() {
                ui.weak("Saving the base branch…");
                ui.disable();
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Default worktree base").size(14.));
                if base.is_empty() {
                    ui.weak("Following the primary branch");
                } else {
                    ui.strong(short(base)).on_hover_text(base.as_str());
                    ui.weak("Pinned for this repo");
                }
                if ui
                    .add_enabled(!base.is_empty(), egui::Button::new("Use Primary"))
                    .clicked()
                {
                    choice = Some(None);
                }
            });
            if let Some(reference) = self.search(ui, store, project, base) {
                choice = Some(Some(reference));
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        if let Some(reference) = choice {
            self.error = None;
            let (store, path) = (store.clone(), project.path.clone());
            // Without one nothing is asked of the disk.
            let work = move || {
                if reference.is_some() {
                    reach::answers(&path)?;
                }
                let saved = store.set_base(&path, reference.as_deref())?;
                Ok(saved.base_ref.unwrap_or_default())
            };
            self.saving = Some(Job::start(ui.ctx(), work));
            self.saved(base, glance());
            ui.ctx().request_repaint();
        }
    }

    /// The branch search alone: what the user picked, which the caller keeps.
    pub(crate) fn search(
        &mut self,
        ui: &mut egui::Ui,
        store: &Store,
        project: &Project,
        base: &str,
    ) -> Option<String> {
        let mut choice = None;
        let id = ui.id().with("query");
        let owns =
            ui.memory(|m| m.has_focus(id) || (m.had_focus_last_frame(id) && m.focused().is_none()));
        let ime = controls::ime_navigation(ui, &mut self.composing, owns);
        let hint = "Search branches by name...";
        let field = named(
            ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(id)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY),
            ),
            hint,
        );
        controls::keep_ime_focus(&field, self.composing);
        if !field.has_focus() {
            self.composing = false;
        }
        self.update(ui.ctx(), store, project, ui.input(|i| i.time));
        let query = self.query.trim();
        if query.len() > QUERY_BYTES {
            ui.weak("Shorten the search to 2 KiB.");
        } else if query.chars().take(2).count() == 2 && !self.composing {
            match &self.shown {
                None => {
                    ui.weak("Searching branches...");
                }
                Some(Err(error)) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(ui.visuals().error_fg_color, "Could not search branches")
                            .on_hover_text(error.to_string());
                        if ui.small_button("Retry").clicked() {
                            self.error = None;
                            self.requested.clear();
                            ui.ctx().request_repaint();
                        }
                    });
                }
                Some(Ok(refs)) if refs.is_empty() => {
                    ui.weak("No matching branches or tags.");
                }
                Some(Ok(refs)) => {
                    egui::ScrollArea::vertical()
                        .max_height(145.)
                        .id_salt("refs")
                        .show(ui, |ui| {
                            for reference in refs {
                                let title = label(reference, refs);
                                let hit = ui
                                    .push_id(reference, |ui| {
                                        ui.selectable_label(
                                            reference == base
                                                || (title == base && short(reference) == base),
                                            &title,
                                        )
                                    })
                                    .inner;
                                if hit.on_hover_text(reference).clicked() && !ime {
                                    choice = Some(reference.clone());
                                }
                            }
                        });
                }
            }
        }
        // Retain the existing exact-ref path for commit IDs and names
        // outside the first page. The store revalidates every choice.
        if !query.is_empty()
            && query.len() <= 1024
            && !self.composing
            && ui.small_button("Use exact ref or commit").clicked()
            && !ime
        {
            choice = Some(query.to_owned());
        }
        choice
    }
}
