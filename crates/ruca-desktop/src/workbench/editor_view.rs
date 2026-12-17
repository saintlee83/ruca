//! A visible file owns its editor state even when its group does not own the keyboard.
use super::{Desktop, Path, Tab, Ui, egui, find};
use egui::Id;

pub(super) fn id(workspace: &Path, file: &Path) -> Id {
    Id::new(("file-editor", workspace, file))
}

impl crate::tabs::Tabs {
    /// Source, preview, Find and the retained view all use the same editor key.
    /// The next note can immediately reuse the old filename without its undo stack.
    pub(crate) fn editor_id(&self, workspace: &Path, file: &Path) -> Id {
        match self.note_editors.get(file) {
            Some(key) => Id::new(("note-editor", workspace, key)),
            None => id(workspace, file),
        }
    }
}

// ScrollArea salts its ID with the enclosing panel. Carry the file's offset
// across a move to another group or the last split collapsing.
pub(super) fn scroll<R>(
    ui: &mut Ui,
    id: Id,
    area: egui::ScrollArea,
    draw: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut area = area.id_salt(id).auto_shrink([false, false]);
    if let Some(offset) = ui.data(|d| d.get_temp(id)) {
        area = area.scroll_offset(offset);
    }
    let shown = area.show(ui, draw);
    ui.data_mut(|d| d.insert_temp(id, shown.state.offset));
    shown.inner
}

// The command handlers use Desktop's fields for the focused editor. Keep the other
// views in the window's temporary UI data alongside their text and scroll state.
#[derive(Clone, Default)]
pub(super) struct View {
    pub find: Option<find::Find>,
    pub kept_selection: Option<egui::text::CCursorRange>,
    pub selection_note: String,
    pub md_toc: bool,
    pub md_scroll_to: Option<usize>,
}

impl View {
    fn take(app: &mut Desktop) -> Self {
        Self {
            find: app.find.take(),
            kept_selection: app.kept_selection.take(),
            selection_note: std::mem::take(&mut app.selection_note),
            md_toc: std::mem::take(&mut app.md_toc),
            md_scroll_to: app.md_scroll_to.take(),
        }
    }

    fn install(self, app: &mut Desktop) {
        app.find = self.find;
        app.kept_selection = self.kept_selection;
        app.selection_note = self.selection_note;
        app.md_toc = self.md_toc;
        app.md_scroll_to = self.md_scroll_to;
    }
}

fn owner(ctx: &egui::Context) -> Option<Id> {
    ctx.data(|d| d.get_temp(Id::new("focused-file-editor")))
}

impl Desktop {
    pub(super) fn activate_editor(&mut self, ctx: &egui::Context, next: Id) {
        let old = owner(ctx);
        if old == Some(next) {
            return;
        }
        if let Some(old) = old {
            let previous = View::take(self);
            ctx.data_mut(|d| {
                d.insert_temp(old, previous);
                d.remove_temp::<View>(next).unwrap_or_default()
            })
            .install(self);
            // Leaving the header cancels rename. Never apply its text to the next path.
            self.header_rename = None;
            self.caret = None;
            ctx.memory_mut(|m| {
                if m.has_focus(old.with("source")) {
                    m.request_focus(next.with("source"));
                }
            });
        }
        ctx.data_mut(|d| d.insert_temp(Id::new("focused-file-editor"), next));
    }

    pub(super) fn file_editor(
        &mut self,
        ui: &mut Ui,
        workspace: &Path,
        file: &Path,
        focused: bool,
    ) {
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let Some(index) = explorer.documents.iter().position(|d| d.path == file) else {
            return;
        };
        let file_id = self.benches[workspace].editor_id(workspace, file);
        if focused {
            // The group may have taken focus after settle_tabs, in this very frame.
            explorer.active = index;
            self.activate_editor(ui.ctx(), file_id);
            let resume = file_id.with("resume-source");
            if ui.data(|d| d.get_temp::<bool>(resume)).unwrap_or(false) {
                if ui.memory(|m| m.top_modal_layer().is_none()) {
                    ui.data_mut(|d| d.remove::<bool>(resume));
                    ui.memory_mut(|m| m.request_focus(file_id.with("source")));
                } else {
                    ui.ctx().request_repaint();
                }
            }
        } else if let Some(Tab::File(front)) = self.front_tab() {
            // The previously focused group can draw first on a keyboard switch.
            let front = self.benches[workspace].editor_id(workspace, front);
            self.activate_editor(ui.ctx(), front);
        } else {
            ui.memory_mut(|m| m.surrender_focus(file_id.with("source")));
        }
        let current = owner(ui.ctx()) == Some(file_id);
        let mut view = if current {
            View::take(self)
        } else {
            ui.data_mut(|d| d.remove_temp::<View>(file_id))
                .unwrap_or_default()
        };
        ui.push_id(file_id, |ui| {
            self.editor(ui, index, file_id, focused, &mut view)
        });
        if current {
            view.install(self);
        } else {
            ui.data_mut(|d| d.insert_temp(file_id, view));
        }
    }
}
