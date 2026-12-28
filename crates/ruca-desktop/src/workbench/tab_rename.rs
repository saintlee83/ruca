//! One inline editor per workspace. The tab key survives reordering and is
//! remapped with the group's metadata when a launch or draft finishes.
use super::{Desktop, Page, Rect, Tab, Ui, Uuid, controls, egui, theme};
use crate::{document::FileIdentity, explorer::Explorer, tabs::Tabs};
use egui::{
    Id, Key, Modifiers, TextEdit,
    text::{CCursor, CCursorRange},
};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Enter,
    Escape,
    Blur,
}

pub(crate) struct TabRename {
    pub(crate) key: String,
    /// A background context menu can edit a tab while its neighbor stays active.
    pub(crate) front: String,
    file: Option<(PathBuf, Arc<FileIdentity>)>,
    initial: String,
    value: String,
    id: Id,
    opening: bool,
    composing: bool,
    end: Option<End>,
}

impl TabRename {
    pub(super) fn show(&mut self, ui: &mut Ui, rect: Rect) {
        let opening = std::mem::take(&mut self.opening);
        let owns_keys = ui.memory(|m| {
            m.has_focus(self.id) || (m.focused().is_none() && m.had_focus_last_frame(self.id))
        });
        let composing = controls::ime_navigation(ui, &mut self.composing, owns_keys);
        let take =
            |key| owns_keys && !composing && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let cancel = take(Key::Escape);
        let commit = take(Key::Enter);
        let field = ui.place(
            rect,
            TextEdit::singleline(&mut self.value)
                .id(self.id)
                .font(theme::sans(12.0))
                .margin(egui::Margin::symmetric(3, 1))
                .desired_width(rect.width()),
        );
        ui.ctx().accesskit_node_builder(self.id, |node| {
            let what = if self.file.is_some() { "file" } else { "tab" };
            node.set_label(format!("Rename {what} {}", self.initial));
        });
        if opening {
            field.request_focus();
            field.scroll_to_me(None);
            // Select just the stem of an ordinary filename. Dotfiles and
            // terminal/chat labels start with everything selected.
            let selected = self
                .file
                .as_ref()
                .and_then(|_| self.initial.rsplit_once('.'))
                .filter(|(stem, _)| !stem.is_empty())
                .map_or(self.initial.as_str(), |(stem, _)| stem);
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), self.id) {
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(selected.chars().count()),
                )));
                state.store(ui.ctx(), self.id);
            }
            return;
        }
        controls::keep_ime_focus(&field, self.composing);
        self.end = if cancel {
            Some(End::Escape)
        } else if commit {
            Some(End::Enter)
        } else if !ui.memory(|m| m.has_focus(self.id)) || field.clicked_elsewhere() {
            Some(End::Blur)
        } else {
            None
        };
        if self.end.is_some() {
            field.surrender_focus();
        }
    }

    fn changed(&self) -> bool {
        self.end != Some(End::Escape) && !self.composing && self.value.trim() != self.initial.trim()
    }
}

impl Tabs {
    pub(super) fn edit_tab_title(&mut self, index: usize, explorer: Option<&Explorer>) {
        let Some(tab) = self.list.get(index) else {
            return;
        };
        let file = match tab {
            Tab::File(path) => {
                let Some(doc) = explorer
                    .and_then(|e| e.documents.iter().find(|d| d.path == *path && !d.read_only))
                else {
                    return;
                };
                Some((path.clone(), doc.identity.clone()))
            }
            _ if tab.accepts_title() => None,
            _ => return,
        };
        let key = tab.key();
        if self.renaming.as_ref().is_some_and(|edit| edit.key == key) {
            return;
        }
        self.finish_title_edit();
        // Closing Find or selecting another tab may have queued a terminal
        // focus request earlier this frame. The inline editor is newer.
        let beside = self.beside();
        for at in [Some(self.front), beside].into_iter().flatten() {
            if let Some(Tab::Terminal(split)) = self.list.get_mut(at) {
                for pane in split.leaves_mut() {
                    pane.defer_focus();
                    pane.find_focus = false;
                }
            }
        }
        // Context-menu Rename is an explicit decision to keep this file,
        // even when the user later cancels the text edit.
        if file
            .as_ref()
            .is_some_and(|(path, _)| self.preview.as_ref() == Some(path))
        {
            self.preview = None;
        }
        let initial = self.title(index);
        self.renaming = Some(TabRename {
            key,
            front: self.front().map(Tab::key).unwrap_or_default(),
            file,
            value: initial.clone(),
            initial,
            id: Id::new(("inline-tab-title", Uuid::new_v4())),
            opening: true,
            composing: false,
            end: None,
        });
    }

    /// Freeze a label only on a real edit. Unchanged numbered shells and
    /// OSC titles continue to follow the underlying session.
    pub(crate) fn finish_title_edit(&mut self) {
        if let Some(edit) = self.renaming.take()
            && edit.file.is_none()
            && edit.changed()
        {
            let value = edit.value.trim();
            if value.is_empty() {
                self.titles.remove(&edit.key);
            } else {
                self.titles.insert(edit.key, value.to_owned());
            }
        }
    }
}

impl Desktop {
    pub(crate) fn tab_content_input(&self) -> Option<Id> {
        let path = self.workspace.as_ref()?;
        let tabs = self.benches.get(path)?;
        match tabs.front()? {
            Tab::Terminal(split) => Some(split.focused().input_id()),
            Tab::Chat => self.chat_panes.get(path)?.composer_input,
            Tab::Draft(id) => tabs.chat_drafts.get(id)?.composer_input,
            Tab::Conversation(id, _) => self.conversations.get(id)?.composer_input,
            Tab::Room(_, id, _) => self.bot_list.rooms.get(id)?.input,
            Tab::File(file) if !self.previews.contains(file) => {
                Some(tabs.editor_id(path, file).with("source"))
            }
            Tab::Conflicts => Some(self.front_editor()?.1.with("source")),
            _ => None,
        }
    }

    /// Opening Settings unmounts the inline editor. Never save its transient
    /// widget ID as a destination for keyboard or accessibility focus.
    pub(crate) fn tab_focus_owner(&self, widget: Id) -> Option<Id> {
        if self
            .workspace
            .as_ref()
            .and_then(|path| self.benches.get(path))
            .and_then(|tabs| tabs.renaming.as_ref())
            .is_some_and(|edit| edit.id == widget)
        {
            self.tab_content_input()
        } else {
            Some(widget)
        }
    }

    /// Resolve after the content has drawn. The Enter or Escape pressed in
    /// the field can never also be sent to a terminal or chat composer.
    pub(super) fn finish_tab_rename(&mut self, ctx: &egui::Context) {
        for (path, tabs) in &mut self.benches {
            if tabs.renaming.is_some() && Some(path) != self.workspace.as_ref() {
                // Never apply an old workspace's filename to the new explorer.
                tabs.finish_title_edit();
            }
        }
        let Some(path) = self.workspace.as_ref() else {
            return;
        };
        let Some(tabs) = self.benches.get_mut(path) else {
            return;
        };
        let Some(edit) = tabs.renaming.as_ref() else {
            return;
        };
        let front = tabs.front().map(Tab::key);
        if edit.end.is_none()
            && front.as_ref() == Some(&edit.front)
            && self.page == Page::Workbench
            && !ctx.input(|i| i.viewport().close_requested())
        {
            return;
        }
        ctx.memory_mut(|m| m.surrender_focus(edit.id));
        let restore = front.as_ref() == Some(&edit.key)
            && self.page == Page::Workbench
            && matches!(edit.end, Some(End::Enter | End::Escape))
            && !egui::Popup::is_any_open(ctx)
            && ctx.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none());
        let file = edit.file.clone();
        let rename = edit.changed() && !edit.value.trim().is_empty();
        let name = edit.value.trim().to_owned();
        tabs.finish_title_edit();
        if let Some((file, identity)) = file {
            if rename {
                // A file watcher can reload a replacement under the old name.
                // Resolve only against the same open document as at double click.
                let unchanged = self.explorer.as_ref().is_some_and(|e| {
                    e.documents.iter().any(|doc| {
                        doc.path == file
                            && !doc.read_only
                            && doc.identity == identity
                            && !doc.changed(&e.root, path).unwrap_or(true)
                    })
                });
                if !unchanged
                    || !tabs
                        .list
                        .iter()
                        .any(|tab| matches!(tab, Tab::File(p) if p == &file))
                {
                    self.error = Some("The file changed or closed during rename.".to_owned());
                    return;
                }
                if let Err(e) = self.change_entry(crate::sidebar::Prompt::Rename {
                    workspace: path.clone(),
                    path: file,
                    name,
                }) {
                    self.error = Some(e.to_string());
                    return;
                }
            }
            if restore
                && let Some(Tab::File(file)) = self.front_tab()
                && let Some(path) = &self.workspace
            {
                // The editor uses a new id after a path change. Wait for its
                // next layout before assigning keyboard or accessibility focus.
                self.focus_opened_file(ctx, path, file);
            }
        } else if restore
            && let Some(input) = self.tab_content_input()
            && ctx.read_response(input).is_some()
        {
            ctx.memory_mut(|m| m.request_focus(input));
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
