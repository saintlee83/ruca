//! A visible file owns its editor state even when its group does not own the keyboard.
use super::{Desktop, Path, PathBuf, Tab, Ui, conflict_blocks::Blocks, egui, find};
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
    pub md_toc: bool,
    pub md_scroll_to: Option<usize>,
    /// What the conflict review adds to the editor. It keeps that itself.
    pub conflicts: Option<Blocks>,
}

impl View {
    fn take(app: &mut Desktop) -> Self {
        Self {
            find: app.find.take(),
            kept_selection: app.kept_selection.take(),
            md_toc: std::mem::take(&mut app.md_toc),
            md_scroll_to: app.md_scroll_to.take(),
            conflicts: None,
        }
    }

    fn install(self, app: &mut Desktop) {
        app.find = self.find;
        app.kept_selection = self.kept_selection;
        app.md_toc = self.md_toc;
        app.md_scroll_to = self.md_scroll_to;
    }
}

/// The large files edited: the editor and the workspace of each.
type Large = Vec<(Id, PathBuf)>;

fn large() -> Id {
    Id::new("large-file-editors")
}

fn owner(ctx: &egui::Context) -> Option<Id> {
    ctx.data(|d| d.get_temp(Id::new("focused-file-editor")))
}

/// Has the first Undo in an editor lead to `text`.
fn undo_to(ctx: &egui::Context, editor: Id, text: &str) {
    let mut state = egui::TextEdit::load_state(ctx, editor).unwrap_or_default();
    state.clear_undoer();
    let mut undo = state.undoer();
    undo.add_undo(&(Default::default(), text.to_owned()));
    state.set_undoer(undo);
    state.store(ctx, editor);
}

impl Desktop {
    pub(super) fn activate_editor(&mut self, ctx: &egui::Context, next: Id) {
        let old = owner(ctx);
        if old == Some(next) {
            return;
        }
        if let Some(old) = old {
            let mut previous = View::take(self);
            if let Some(find) = &mut previous.find {
                find.forget();
            }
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

    /// egui keeps up to a hundred copies of a text to undo its edits. Those of a large file
    /// go with its tab.
    pub(super) fn forget_closed(&self, ctx: &egui::Context) {
        let Some(mut files) = ctx.data_mut(|d| d.remove_temp::<Large>(large())) else {
            return;
        };
        files.retain(|(id, workspace)| {
            // By the editor, not the file: a note keeps its editor when it gets its name.
            let open = |tabs: &crate::tabs::Tabs| {
                tabs.list.iter().any(
                    |tab| matches!(tab, Tab::File(file) if tabs.editor_id(workspace, file) == *id),
                )
            };
            let review = self.conflict_reviews.get(workspace);
            let review = review.and_then(|review| review.file());
            if self.benches.get(workspace).is_some_and(open)
                || review.is_some_and(|file| crate::conflicts::editor_id(workspace, file) == *id)
            {
                return true;
            }
            if let Some(mut state) = egui::TextEdit::load_state(ctx, id.with("source")) {
                state.clear_undoer();
            }
            ctx.data_mut(|d| d.remove::<super::folding::Folds>(id.with("folds")));
            false
        });
        ctx.data_mut(|d| d.insert_temp(large(), files));
    }

    /// The file whose source is in front, in a tab of its own or in the conflict review, and its
    /// editor.
    pub(crate) fn front_editor(&self) -> Option<(&Path, Id)> {
        let workspace = self.workspace.as_ref()?;
        match self.front_tab()? {
            Tab::File(file) => Some((file, self.benches[workspace].editor_id(workspace, file))),
            Tab::Conflicts => {
                let file = self.conflict_reviews.get(workspace)?.file()?;
                Some((file, crate::conflicts::editor_id(workspace, file)))
            }
            _ => None,
        }
    }

    /// `conflicts` is given in the conflict review, and returned as it was drawn.
    pub(crate) fn file_editor(
        &mut self,
        ui: &mut Ui,
        workspace: &Path,
        file: &Path,
        focused: bool,
        conflicts: Option<Blocks>,
    ) -> Option<Blocks> {
        let Some(explorer) = &mut self.explorer else {
            return conflicts;
        };
        explorer.open_expected(file);
        let Some(index) = explorer.documents.iter().position(|d| d.path == file) else {
            let text = match explorer.why_not_open(file) {
                Some(why) => format!(
                    "This file could not be opened: {}. Its tab opens it once that is possible again.",
                    why.trim_end_matches('.')
                ),
                None if explorer.expects(file) => {
                    "Its disk does not answer yet. The file opens once it does.".to_owned()
                }
                None => return conflicts,
            };
            crate::controls::empty_state(ui, &text);
            return conflicts;
        };
        let file_id = match conflicts {
            Some(_) => crate::conflicts::editor_id(workspace, file),
            None => self.benches[workspace].editor_id(workspace, file),
        };
        let doc = &mut explorer.documents[index];
        if std::mem::take(&mut doc.undoes_to_disk) && !doc.stale {
            undo_to(ui.ctx(), file_id.with("source"), doc.saved());
        }
        if explorer.documents[index].text.len() > super::HIGHLIGHT_LIMIT {
            ui.data_mut(|d| {
                let files = d.get_temp_mut_or_default::<Large>(large());
                if !files.iter().any(|(id, _)| *id == file_id) {
                    files.push((file_id, workspace.to_owned()));
                }
            });
        }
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
        } else if let Some((_, front)) = self.front_editor() {
            // The previously focused group can draw first on a keyboard switch.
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
        view.conflicts = conflicts;
        ui.push_id(file_id, |ui| {
            self.editor(ui, index, file_id, focused, &mut view)
        });
        let conflicts = view.conflicts.take();
        if current {
            view.install(self);
        } else {
            ui.data_mut(|d| d.insert_temp(file_id, view));
        }
        conflicts
    }
}
