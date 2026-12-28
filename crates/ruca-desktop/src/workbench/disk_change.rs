//! External edits are decisions about a specific open buffer and a specific
//! disk revision. A tab index and a path alone can both be reused.
pub(super) mod lines;

use super::{Desktop, Icon, Page, controls, egui, theme};
use crate::{
    document::{DISK_CONFLICT, Document, FileIdentity},
    job::Job,
    toast,
};
use cap_std::fs::{Dir, OpenOptions};
use egui::{Align, Context, Frame, Layout, RichText, Ui, vec2};
use lines::Lines;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const UNDO: &str = "undo-editor-disk-reload";
const KEEP_HINT: &str =
    "Keeps your version. Your next save, including autosave, replaces the version on disk.";

#[derive(Default)]
pub(crate) struct DiskChange {
    comparison: Option<Comparison>,
    undo: Option<Undo>,
}

impl DiskChange {
    pub(crate) fn comparing(&self) -> bool {
        self.comparison.is_some()
    }

    pub(crate) fn held_buffer(&self) -> Option<&Arc<FileIdentity>> {
        self.comparison.as_ref().map(|dialog| &dialog.owner)
    }
}

struct Undo {
    workspace: PathBuf,
    reloaded: Arc<FileIdentity>,
    draft: Document,
    input: egui::Id,
    state: Option<egui::text_edit::TextEditState>,
}

struct Comparison {
    workspace: PathBuf,
    path: PathBuf,
    owner: Arc<FileIdentity>,
    draft: Arc<str>,
    read: Read,
    updated: bool,
}

enum Read {
    Loading(Job<(Document, Lines)>),
    Ready(Box<Document>, Lines),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Compare,
    Keep,
    Reload,
    Overwrite,
}

pub(super) fn banner(ui: &mut Ui) -> Option<Action> {
    let mut action = None;
    let p = theme::palette(ui.ctx());
    Frame::new()
        .fill(theme::mix(p.status_warning, 0.1, p.card))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(
                    "This file changed on disk while you have unsaved edits. Overwrite replaces the newer disk content.",
                ).size(12.0),
            );
            ui.horizontal_wrapped(|ui| {
                for (choice, label) in [
                    (Action::Compare, "Compare"),
                    (Action::Reload, "Reload from Disk"),
                    (Action::Overwrite, "Overwrite"),
                ] {
                    if ui.button(label).clicked() {
                        action = Some(choice);
                    }
                }
                if controls::ghost_button(ui, true, "Keep My Edits").on_hover_text(KEEP_HINT).clicked() {
                    action = Some(Action::Keep);
                }
            });
        });
    action
}

/// An empty file where a deleted one was, for the save that follows. One that is there again
/// by now is not touched.
fn written_again(root: &Dir, path: &Path) -> io::Result<Document> {
    if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        root.create_dir_all(folder)?;
    }
    root.open_with(path, OpenOptions::new().write(true).create_new(true))?;
    Document::open(root, path.to_owned())
}

impl Read {
    fn start(ctx: &Context, root: &Dir, path: PathBuf, draft: Arc<str>) -> Self {
        let root = root.try_clone();
        Self::Loading(Job::start(ctx, move || {
            let disk = Document::open(&root?, path)?;
            let lines = Lines::new(&disk.text, &draft);
            Ok((disk, lines))
        }))
    }
}

impl Comparison {
    fn refresh(&mut self, ctx: &Context, root: &Dir) {
        self.updated = true;
        self.read = Read::start(ctx, root, self.path.clone(), self.draft.clone());
        ctx.request_repaint();
    }

    fn show(&mut self, ctx: &Context, root: &Dir, draft: &Document) -> Option<Action> {
        if let Read::Loading(job) = &self.read
            && let Some(result) = job.poll()
        {
            self.read = match result {
                Ok((disk, lines)) => Read::Ready(Box::new(disk), lines),
                Err(error) => Read::Failed(error.to_string()),
            };
        }
        let mut action = None;
        let mut retry = false;
        let dialog = egui::Modal::new(egui::Id::new("compare-disk-version"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                let screen = ctx.screen_rect().size();
                ui.set_width((screen.x * 0.9 - 40.0).clamp(120.0, 984.0));
                ui.horizontal(|ui| {
                    ui.heading("File changed on disk");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if controls::small_icon_button(ui, Icon::Close, "Close comparison")
                            .clicked()
                        {
                            ui.close();
                        }
                        ui.add(egui::Label::new(self.path.display().to_string()).truncate());
                    });
                });
                ui.label("Disk version on the left, your unsaved edits on the right.");
                if self.updated && matches!(self.read, Read::Ready(..)) {
                    ui.colored_label(
                        theme::palette(ctx).status_warning,
                        "The file changed again. Review this version before choosing.",
                    );
                }
                ui.separator();
                let size = vec2(ui.available_width(), (screen.y * 0.8 - 144.0).max(48.0));
                ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                    ui.set_min_size(size);
                    match &mut self.read {
                        Read::Ready(disk, lines) => {
                            ui.columns(2, |columns| {
                                columns[0].strong("Disk version");
                                columns[0].weak(disk.format_label());
                                columns[1].strong("Your unsaved edits");
                                columns[1].weak(draft.format_label());
                            });
                            if disk.text == self.draft.as_ref() {
                                ui.weak("The text is identical.");
                            }
                            lines.show(ui, &disk.text, &self.draft);
                        }
                        Read::Loading(_) => {
                            crate::motion::spinner(ui);
                            ui.label("Reading file from disk...");
                        }
                        Read::Failed(message) => {
                            ui.label(format!("Could not read the file from disk: {message}"));
                            retry = ui.button("Retry").clicked();
                        }
                    }
                });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    let ready = matches!(self.read, Read::Ready(..));
                    if ui
                        .add_enabled(ready, egui::Button::new("Reload from Disk"))
                        .clicked()
                    {
                        action = Some(Action::Reload);
                    }
                    if controls::ghost_button(ui, ready, "Keep My Edits")
                        .on_hover_text(KEEP_HINT)
                        .clicked()
                    {
                        action = Some(Action::Keep);
                    }
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if dialog.should_close() {
            return None;
        }
        // A watcher can be delayed, unavailable, or coalescing changes.
        // Recheck the shown bytes and file identity before either decision.
        if retry
            || (action.is_some()
                && matches!(&self.read, Read::Ready(disk, _)
                    if disk.changed(root, &self.workspace).unwrap_or(true)))
        {
            self.refresh(ctx, root);
            return Some(Action::Compare);
        }
        Some(action.unwrap_or(Action::Compare))
    }
}

impl Desktop {
    pub(super) fn disk_action(&mut self, ctx: &Context, index: usize, action: Action) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &mut self.explorer) else {
            return;
        };
        let Some(doc) = explorer.documents.get_mut(index) else {
            return;
        };
        if self.error.as_deref() == Some(DISK_CONFLICT) {
            self.error = None;
        }
        if action == Action::Compare {
            let draft: Arc<str> = Arc::from(doc.text.as_str());
            self.disk_change.comparison = Some(Comparison {
                workspace: workspace.clone(),
                path: doc.path.clone(),
                owner: doc.identity.clone(),
                read: Read::start(ctx, &explorer.root, doc.path.clone(), draft.clone()),
                draft,
                updated: false,
            });
            return;
        }
        if let Err(err) = ruca_workspace::reach::answers(workspace) {
            self.error = Some(err.to_string());
            return;
        }
        match Document::open(&explorer.root, doc.path.clone()) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                // Overwrite writes a deleted file again: nothing else could keep the edits.
                let again = if action == Action::Overwrite {
                    written_again(&explorer.root, &doc.path)
                } else {
                    Err(io::Error::other(
                        "This file was deleted on disk. Overwrite writes it again with your edits.",
                    ))
                };
                match again {
                    Ok(disk) => self.apply_disk_choice(ctx, index, action, disk),
                    Err(err) => self.error = Some(err.to_string()),
                }
            }
            Ok(disk) => self.apply_disk_choice(ctx, index, action, disk),
            Err(err) => self.error = Some(err.to_string()),
        }
    }

    fn apply_disk_choice(&mut self, ctx: &Context, index: usize, action: Action, disk: Document) {
        let front = self.front_editor();
        let front = front.map(|(file, id)| (file.to_owned(), id));
        let (Some(workspace), Some(explorer)) = (&self.workspace, &mut self.explorer) else {
            return;
        };
        let workspace = workspace.clone();
        let doc = &mut explorer.documents[index];
        let path = doc.path.clone();
        if action == Action::Reload {
            let own = self.benches[&workspace].editor_id(&workspace, &path);
            let input = match front {
                Some((file, id)) if file == path => id,
                _ => own,
            };
            // It can be open in its tab and in the conflict review.
            let editors = [own, crate::conflicts::editor_id(&workspace, &path)];
            let other = editors.into_iter().find(|id| *id != input);
            let input = input.with("source");
            let state = egui::TextEdit::load_state(ctx, input);
            // Keep the old undo history with its draft. Ctrl+Z in the new
            // version must never silently restore it without its conflict.
            let mut fresh = egui::text_edit::TextEditState::default();
            if let Some(prior) = &state {
                fresh.cursor.set_char_range(prior.cursor.char_range());
            }
            fresh.store(ctx, input);
            let other = other.and_then(|id| egui::TextEdit::load_state(ctx, id.with("source")));
            if let Some(mut other) = other {
                other.clear_undoer();
            }
            self.disk_change.undo = Some(Undo {
                workspace: workspace.clone(),
                reloaded: disk.identity.clone(),
                draft: std::mem::replace(doc, disk),
                input,
                state,
            });
            toast::action(
                ctx,
                "Reloaded from disk",
                path.display().to_string(),
                "Undo",
                UNDO,
                8.,
            );
        } else {
            doc.adopt_disk(disk);
            if action == Action::Overwrite {
                self.save_file(ctx);
            } else if self.settings.autosave && doc.dirty() {
                // Resume with a full delay. A timer from before the
                // comparison must not immediately overwrite the disk.
                self.edited_at = Some(std::time::Instant::now());
                ctx.request_repaint();
            }
        }
        // The file is not as Source Control and the conflict review saw it last.
        self.review.invalidate();
        if self.markdown_dialog.is_none() {
            self.focus_opened_file(ctx, &workspace, &path);
        }
    }

    /// Gives up the edits of a file. If that is another one on disk by now, Undo there must not
    /// bring them back over it without the question.
    pub(crate) fn give_up_edits(&mut self, ctx: &Context, index: usize) {
        let Some(doc) = (self.explorer.as_mut()).and_then(|e| e.documents.get_mut(index)) else {
            return;
        };
        doc.discard();
        doc.given_up = true;
        let Some(workspace) = self.workspace.as_ref().filter(|_| doc.stale) else {
            return;
        };
        let bench = self.benches.get(workspace);
        let own = bench.map(|tabs| tabs.editor_id(workspace, &doc.path));
        // It can be open in its tab and in the conflict review.
        let review = crate::conflicts::editor_id(workspace, &doc.path);
        for id in own.into_iter().chain([review]) {
            let id = id.with("source");
            if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
                state.clear_undoer();
                state.store(ctx, id);
            }
        }
    }

    fn undo_disk_reload(&mut self, ctx: &Context) {
        if !toast::acted(ctx, UNDO) {
            if self.disk_change.undo.is_some() && !toast::showing(ctx, UNDO) {
                self.disk_change.undo = None;
            }
            return;
        }
        let Some(undo) = self.disk_change.undo.take() else {
            return;
        };
        if self.workspace.as_ref() != Some(&undo.workspace) {
            return;
        }
        let Some(doc) = self.explorer.as_mut().and_then(|e| {
            e.documents.iter_mut().find(|d| {
                d.path == undo.draft.path && Arc::ptr_eq(&d.identity, &undo.reloaded) && !d.dirty()
            })
        }) else {
            return;
        };
        *doc = undo.draft;
        doc.stale = true;
        if let Some(state) = undo.state {
            state.store(ctx, undo.input);
        }
        let path = doc.path.clone();
        if self.page == Page::Workbench {
            self.focus_opened_file(ctx, &undo.workspace, &path);
        }
    }

    pub(crate) fn disk_change_dialog(&mut self, ctx: &Context) {
        self.undo_disk_reload(ctx);
        let Some(mut compare) = self.disk_change.comparison.take() else {
            return;
        };
        if self.page != Page::Workbench
            || self.workspace.as_ref() != Some(&compare.workspace)
            || self
                .front_editor()
                .is_none_or(|(file, _)| file != compare.path)
            || self.next.is_some()
            || ctx.input(|i| i.viewport().close_requested())
        {
            return;
        }
        let Some(explorer) = &self.explorer else {
            return;
        };
        let index = explorer.active;
        let Some(doc) = explorer.documents.get(index) else {
            return;
        };
        if doc.path != compare.path
            || !Arc::ptr_eq(&doc.identity, &compare.owner)
            || !doc.dirty()
            || doc.text != compare.draft.as_ref()
        {
            return;
        }
        match compare.show(ctx, &explorer.root, doc) {
            None => self.focus_opened_file(ctx, &compare.workspace, &compare.path),
            Some(Action::Compare) => self.disk_change.comparison = Some(compare),
            Some(choice) => {
                if let Read::Ready(disk, _) = compare.read {
                    self.apply_disk_choice(ctx, index, choice, *disk);
                }
            }
        }
    }
}
