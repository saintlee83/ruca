//! The details of one workspace: its name, status, notes and linked work, saved together.
use super::{
    AfterSave, Desktop, Job, Label, Patch, Project, Prompt, PullLink, RichText, Store, Ui,
    Workspace, controls, display, egui, theme, workspace_pull,
};
use crate::{creation::Lookup, icons::Icon};
use eframe::egui::{Align, Layout};
use ruca_workspace::{
    lineage::WorkspaceDetails,
    references::{LinkEdits, Reference},
};
use std::io;

pub(crate) struct Details {
    project: Project,
    workspace: Workspace,
    pub(super) name: String,
    status: String,
    comment: String,
    /// The name, status and notes the dialog opened with: only what differs is saved.
    opened: [String; 3],
    links: Links,
    /// The changes are being written. The dialog waits, so that a refusal finds what was typed.
    pub(super) saving: bool,
}

/// Orca's Linked work. What is changed here waits for Save as well.
#[derive(Default)]
struct Links {
    reading: Option<Job<WorkspaceDetails>>,
    read: Option<io::Result<WorkspaceDetails>>,
    /// The pull request linked in Checks, until it is listed with the other links.
    pull: Option<Reference>,
    edits: LinkEdits,
    lookup: Lookup,
    /// Why an item is not linked.
    refused: Option<String>,
}

impl Details {
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        if self.comment != self.opened[2] && !self.comment.trim().is_empty() {
            places.push(crate::unsent::titled("Notes on a workspace", &self.name));
        }
    }
}

impl Links {
    fn saved(&self) -> impl Iterator<Item = &Reference> {
        self.read.iter().flatten().flat_map(|read| &read.links)
    }

    fn rows(&self) -> impl Iterator<Item = &Reference> {
        let added = self.edits.add.iter().map(|(link, _)| link);
        self.saved()
            .filter(move |link| !self.edits.remove.contains(&link.key))
            .chain(added.filter(move |link| self.saved().all(|saved| saved.key != link.key)))
    }

    fn add(&mut self, link: Reference, title: String) {
        let removed = self.edits.remove.len();
        self.edits.remove.retain(|key| *key != link.key);
        let removed = self.edits.remove.len() < removed;
        // One that a chat only mentioned, or that has no selection, is linked by adding it.
        let linked = |saved: &Reference| saved.selected && saved.key == link.key;
        if self
            .edits
            .add
            .iter()
            .any(|(added, _)| added.key == link.key)
            || self.saved().any(linked)
        {
            self.refused =
                (!removed).then(|| format!("{} is already linked.", display::link_label(&link)));
            return;
        }
        self.edits.add.push((link, title));
    }

    fn remove(&mut self, key: String) {
        self.edits.add.retain(|(link, _)| link.key != key);
        if self.saved().any(|link| link.key == key) {
            self.edits.remove.push(key);
        }
    }

    fn show(&mut self, ui: &mut Ui, store: &Store, project: &Project, workspace: &Workspace) {
        if let Some(mut read) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            if let Ok(read) = &mut read
                && let Some(pull) = self.pull.take()
                && read.links.iter().all(|link| link.key != pull.key)
            {
                read.links.push(pull);
            }
            self.read = Some(read);
        }
        if self.read.is_none() && self.reading.is_none() {
            let (store, project) = (store.clone(), project.clone());
            let workspace = workspace.clone();
            self.reading = Some(Job::start(ui.ctx(), move || {
                let mut rows =
                    store.workspace_details(&project, std::slice::from_ref(&workspace))?;
                Ok(rows.remove(&workspace.path).unwrap_or_default())
            }));
        }
        let muted = theme::palette(ui.ctx()).muted_foreground;
        let quiet = |text: String| RichText::new(text).size(11.5).color(muted);
        let count = self.rows().count();
        let open = self.lookup.active;
        let (button, found) = self.lookup.link(ui, project, |ui| {
            ui.add(Label::new(RichText::new("Linked work").size(13.0)).selectable(false));
            ui.label(quiet(format!("{count} linked")));
        });
        if self.lookup.active != open {
            self.refused = None;
        }
        if let Some((link, title)) = found {
            self.add(link, title);
            ui.ctx().request_repaint();
        }
        if let Some(refused) = &self.refused {
            ui.label(refused);
        }
        match &self.read {
            None => {
                ui.weak("Reading links…");
            }
            Some(Err(error)) => {
                let color = theme::palette(ui.ctx()).destructive;
                ui.colored_label(color, format!("Could not read the links. {error}"));
                if controls::ghost_button(ui, true, "Retry").clicked() {
                    self.read = None;
                    ui.ctx().request_repaint();
                }
            }
            Some(Ok(_)) => {}
        }
        let mut removed = None;
        for (heading, issues) in [("Reviews", false), ("Issues & tasks", true)] {
            let mut rows = self.rows().filter(|link| (link.kind == "issue") == issues);
            let Some(first) = rows.next() else { continue };
            ui.label(quiet(heading.to_owned()));
            for link in std::iter::once(first).chain(rows) {
                let label = display::link_label(link);
                let address = link
                    .url
                    .split_once("://")
                    .map_or(&*link.url, |(_, rest)| rest);
                ui.push_id(&link.key, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&label).size(12.5).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let unlink = controls::small_icon_button_tip(
                                ui,
                                Icon::Close,
                                &format!("Unlink {label}, {address}"),
                                "Unlink from workspace. The item itself does not change.",
                            );
                            if unlink.clicked() {
                                removed = Some(link.key.clone());
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(Label::new(quiet(address.to_owned())).truncate())
                                    .on_hover_text(&link.url);
                            });
                        });
                    });
                });
            }
        }
        if let Some(key) = removed {
            self.refused = None;
            self.remove(key);
            // Its own button is gone, and the next one's must not take the key's repeat.
            button.request_focus();
            ui.ctx().request_repaint();
        }
    }
}

impl Details {
    /// What the button that confirms says, and whether Enter in the name did.
    pub(super) fn show(&mut self, ui: &mut Ui, store: &Store) -> (&'static str, bool) {
        ui.heading("Workspace details");
        ui.monospace(self.workspace.path.display().to_string());
        let mut confirmed = false;
        egui::ScrollArea::vertical()
            .id_salt("workspace-details")
            .auto_shrink([false, true])
            .max_height((ui.ctx().screen_rect().height() - 210.0).max(140.0))
            .show(ui, |ui| {
                ui.add_enabled_ui(!self.saving, |ui| confirmed = self.fields(ui, store));
            });
        (if self.saving { "Saving…" } else { "Save" }, confirmed)
    }

    fn fields(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let muted = theme::palette(ui.ctx()).muted_foreground;
        let quiet = |ui: &mut Ui, text: &str, size: f32| {
            ui.label(RichText::new(text).size(size).color(muted));
        };
        let title = |text: &str| Label::new(RichText::new(text).size(13.0)).selectable(false);
        let label = ui.add(title("Display Name"));
        let display = egui::TextEdit::singleline(&mut self.name)
            .hint_text(self.workspace.branch.as_deref().unwrap_or_default())
            .desired_width(f32::INFINITY);
        // Undo must not bring back the name of another workspace.
        let display = controls::name_edit(("workspace-name", &self.workspace.path), display);
        let display = ui.add(display).labelled_by(label.id);
        // Enter in the name saves; the notes take it as a new line. Asked before the focus is
        // given back, which hides that Enter ended it.
        let confirmed = display.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            controls::emoji_picker(ui, &mut self.name);
            let place = "Shown in the sidebar. The folder name stays the same.";
            quiet(ui, place, 13.0);
        });
        if let Some(converted) = controls::shortcodes(&self.name) {
            self.name = converted;
        }
        if !self.links.lookup.active && ui.memory(|memory| memory.focused().is_none()) {
            display.request_focus();
        }
        // The board's statuses, and the one in use when it is another.
        let label = ui.add(title("Status"));
        let status = &mut self.status;
        let shown = match status.as_str() {
            "" => "No status".to_owned(),
            id => crate::board::status_label(id),
        };
        let combo = egui::ComboBox::from_id_salt("workspace-status")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                let known = crate::board::statuses();
                let other = (!status.is_empty() && !known.iter().any(|(id, _)| id == status))
                    .then(|| status.clone());
                ui.selectable_value(status, String::new(), "No status");
                for (id, name) in known {
                    ui.selectable_value(status, id, name);
                }
                if let Some(other) = other {
                    ui.selectable_value(status, other.clone(), other);
                }
            })
            .response;
        controls::label_combo(&combo, label.id);
        let label = ui.horizontal(|ui| {
            let label = ui.add(title("Notes"));
            quiet(ui, "Optional · Markdown", 11.5);
            label
        });
        ui.add(
            egui::TextEdit::multiline(&mut self.comment)
                .id_salt(("workspace-notes", &self.workspace.path))
                .hint_text("Add notes")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label.inner.id);
        self.links.show(ui, store, &self.project, &self.workspace);
        quiet(ui, "Changes apply when you save", 13.0);
        confirmed
    }
}

impl Desktop {
    /// `workspace.rename`: asks for the workspace's name, status, notes and links.
    pub(crate) fn open_details(&mut self, workspace: Workspace) {
        // The dialog would show, and save again, what was there before that change.
        if self.saves_notes() {
            self.error = Some(
                "A change to a workspace is still being saved. Try again in a moment.".to_owned(),
            );
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        self.error = None;
        // The command line, or another window, can have changed it since it was listed.
        self.reload_metadata(&project);
        let meta = self.metadata.get(&workspace.path);
        let name = meta.and_then(|m| m.name.clone()).unwrap_or_default();
        let status = meta.and_then(|m| m.status.clone()).unwrap_or_default();
        let comment = meta.map(|m| m.comment.clone()).unwrap_or_default();
        let pull = meta.and_then(|m| m.pull.as_ref());
        self.prompt = Some(Prompt::Details(Box::new(Details {
            opened: [name.clone(), status.clone(), comment.clone()],
            links: Links {
                pull: pull.filter(|p| !p.hidden).and_then(PullLink::reference),
                ..Default::default()
            },
            project,
            workspace,
            name,
            status,
            comment,
            saving: false,
        })));
    }

    /// Writes what was changed off the UI thread. The dialog stays until that is done.
    pub(super) fn save_details(&mut self, mut draft: Box<Details>) -> io::Result<()> {
        if draft.links.lookup.unused() {
            draft.links.refused = Some(
                "The item in the lookup is not linked yet. Add it or close the lookup, then save."
                    .to_owned(),
            );
            self.prompt = Some(Prompt::Details(draft));
            return Ok(());
        }
        let [name, status, comment] = &draft.opened;
        let changed = |now: &String, before: &String| (now != before).then(|| now.clone());
        let patch = Patch {
            name: changed(&draft.name, name),
            status: changed(&draft.status, status),
            comment: changed(&draft.comment, comment),
            ..Default::default()
        };
        if patch == Patch::default() && draft.links.edits.is_empty() {
            return Ok(());
        }
        let (project, workspace) = (draft.project.clone(), draft.workspace.clone());
        let edits = &draft.links.edits;
        // The pull request the card would show without the links added here.
        let pull = self.metadata.get(&workspace.path);
        let pull = pull.and_then(|m| m.pull.clone()).map(|link| {
            let removed = link
                .reference()
                .is_some_and(|r| edits.remove.contains(&r.key));
            PullLink {
                hidden: link.hidden || removed,
                ..link
            }
        });
        let reviews = self.listings.get(&project.path).map(|l| &*l.pulls);
        let shown = workspace_pull(reviews, workspace.branch.as_deref(), pull.as_ref());
        let edits = LinkEdits {
            add: edits.add.clone(),
            remove: edits.remove.clone(),
            adopt_pull: shown.is_none(),
        };
        let read = draft.links.read.iter().flatten().next();
        let identity = read.and_then(|read| read.identity.clone());
        let notes = comment.clone();
        self.save_change(AfterSave::Details(project.clone()), move |store| {
            let identity = identity.as_deref();
            store.save_workspace_details(&project, &workspace, identity, &notes, patch, &edits)
        });
        draft.saving = true;
        self.prompt = Some(Prompt::Details(draft));
        Ok(())
    }

    /// Closes the dialog once its changes are written. After a refusal it stays as it was typed.
    pub(super) fn details_saved(
        &mut self,
        ctx: &egui::Context,
        project: &Project,
        result: io::Result<()>,
    ) {
        let pulls = |app: &Self| -> Vec<PullLink> {
            let all = app.metadata.values();
            all.filter_map(|m| m.pull.clone()).collect()
        };
        let before = pulls(self);
        // Also after a refusal, so that the dialog shows what is saved when it opens again.
        self.reload_metadata(project);
        if let Err(error) = result {
            self.error = Some(error.to_string());
            if let Some(Prompt::Details(draft)) = &mut self.prompt {
                draft.saving = false;
            }
            return;
        }
        if matches!(&self.prompt, Some(Prompt::Details(draft)) if draft.saving) {
            self.prompt = None;
        }
        // The cards read their links with the list.
        self.listings_stale = true;
        if pulls(self) != before {
            self.refresh_after_pull(ctx, &project.path);
        }
    }
}

#[cfg(test)]
mod tests;
