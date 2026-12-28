//! The pictures and files of a queued message that is being edited, and what becomes of an edit
//! whose place goes away: another chat in the pane, a closed pane, or its message goes first.
use super::{
    super::{
        Chat, Job, Queued, attach, composer,
        documents::{self, Destination, Documents},
        drafts::{Back, Host, Piece},
        pasted_links,
        pictures::{self, Pictures},
        queue::Action,
    },
    Edit, Uuid, controls,
};
use crate::{icons::Icon, terminal::image_paste, toast};
use eframe::egui::{Context, Id, RichText, Ui};
use std::{
    io,
    path::{Path, PathBuf},
};

const WENT: &str = "The queued message was sent or changed before you saved your edit. Your edit is in the message box.";
const LEFT: &str =
    "Your edit of a queued message was not saved to the queue. It is in the message box.";

/// What is added to a message, and the edit on its way to the queue.
#[derive(Default)]
pub(super) struct More {
    pictures: Pictures,
    documents: Documents,
    saving: Option<Job<()>>,
    error: Option<String>,
}

impl More {
    fn is_empty(&self) -> bool {
        self.pictures.is_empty() && self.documents.is_empty()
    }
}

impl Edit {
    /// The message as it stands now, for its row.
    pub fn shown(&self) -> Queued {
        Queued {
            id: self.id,
            revision: self.revision,
            prompt: self.message(),
            image_attachments: self.images.clone(),
            plan: false,
        }
    }

    /// The words of the message: one that has only pictures needs some.
    pub(super) fn says(&self, text: String) -> String {
        if !text.trim().is_empty() || self.images.is_empty() {
            return text;
        }
        pictures::alone(self.images.len() + self.more.pictures.count()).to_owned()
    }

    #[cfg(test)]
    pub fn write(&mut self, words: &str) {
        self.words = words.to_owned();
    }

    pub fn saving(&self) -> bool {
        self.more.saving.is_some()
    }

    /// Whether a save that takes a while is done. A failed one leaves the edit as it is.
    pub fn saved(&mut self) -> bool {
        let Some(done) = self.more.saving.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.more.saving = None;
        self.more.error = done.err().map(|e| e.to_string());
        self.more.error.is_none()
    }

    /// Whether giving it up would lose something.
    fn changed(&self) -> bool {
        self.words != self.was.0 || !self.more.is_empty()
    }

    fn pieces(&self) -> Vec<Piece> {
        let mut pieces = self.more.pictures.pieces(None, true);
        pieces.extend(self.more.documents.pieces(None, true));
        pieces
    }

    /// Hands the edit to its draft, if it changed.
    pub(super) fn keep(&mut self) {
        if self.saving() {
            return;
        }
        // Another message of this chat can be edited elsewhere.
        self.slot.alone();
        let (pieces, (_, notes)) = (self.pieces(), self.text());
        self.slot.keep(&self.words, &pieces, || notes);
    }

    /// Whether what was changed would be gone if Ruca ended now.
    pub fn loses_words(&self) -> bool {
        let read = self.more.pictures.read(None, true) && self.more.documents.read(None, true);
        self.changed() && !(read && self.slot.kept(&self.words, &self.pieces()))
    }

    pub(super) fn ready(&self) -> bool {
        let empty = self.words.trim().is_empty()
            && self.files.is_empty()
            && self.images.is_empty()
            && self.more.is_empty();
        !empty && !self.saving() && self.more.pictures.ready() && self.more.documents.ready()
    }

    /// What is added to it goes to no other message, also while a paste is still read.
    pub(super) fn place<'a>(&self, to: Option<Destination<'a>>) -> Option<Destination<'a>> {
        to.map(|to| Destination {
            id: to.id.with(self.id),
            ..to
        })
    }

    /// Takes what was dropped on the chat, where the user looks at this message.
    pub fn dropped(&mut self, ctx: &Context, to: Option<Destination<'_>>, files: Vec<PathBuf>) {
        let to = self.place(to);
        let (pictures, documents) = (&mut self.more.pictures, &mut self.more.documents);
        let added = attach::paths(ctx, to, files, pictures, documents);
        self.more.error = added.err().map(|e| e.to_string());
    }

    /// Takes files that were dragged to it from a list in the window.
    pub fn accept_drop(&mut self, workspace: &Path, owner: Id, paths: &[PathBuf]) -> bool {
        !self.saving() && (self.more.documents).accept_drop(workspace, owner, paths)
    }

    /// What goes along with the words, each with a button that takes it off.
    pub(super) fn attached(
        &mut self,
        ui: &mut Ui,
        field: Id,
        to: Option<Destination<'_>>,
        editable: bool,
        ime: bool,
    ) {
        let More {
            pictures,
            documents,
            error,
            ..
        } = &mut self.more;
        pictures.begin(ui, None, &[], false, None);
        documents.begin(ui, to);
        if let Some(removed) = documents.removed.take() {
            *error = Some(removed.notice());
        }
        if let Some(to) = to.filter(|_| editable && !ime) {
            if let Some(files) = image_paste::pasted_files(ui.ctx(), field, Some(to.id)) {
                let added = attach::paths(ui.ctx(), Some(to), files, pictures, documents);
                *error = added.err().map(|e| e.to_string());
            }
            pictures.paste(ui, field, to.id);
            pasted_links::keep(ui, field, &self.words);
            if let Some(replaced) = documents.paste_large(ui, field, &self.words, Some(to)) {
                composer::remove(ui, field, &mut self.words, replaced);
            }
            if ui.memory(|m| m.has_focus(field)) {
                image_paste::arm_chat(ui.ctx(), field, to.id, |_| true);
            }
        }
        let (images, files) = (&mut self.images, &mut self.files);
        ui.horizontal_wrapped(|ui| {
            let off = |ui: &mut Ui, name: &str| {
                let off = ui.add_enabled_ui(editable, |ui| {
                    controls::small_icon_button(ui, Icon::Close, &format!("Take off {name}"))
                });
                ui.label(RichText::new(name).small());
                off.inner.clicked()
            };
            let mut number = 0;
            images.retain(|_| {
                number += 1;
                !off(ui, &format!("picture {number}"))
            });
            files.retain(|file| !off(ui, &file.name));
        });
        if !pictures.is_empty() {
            pictures.draft_row(ui, editable);
        }
        documents.rows(ui, to, editable);
        documents.notice(ui);
        if let Some(error) = error {
            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
        }
    }

    pub(super) fn buttons(
        &mut self,
        ui: &mut Ui,
        field: Id,
        to: Option<Destination<'_>>,
        editable: bool,
    ) {
        let room = self.images.len() + self.more.pictures.count() < pictures::MAX;
        let (pictures, documents) = (&mut self.more.pictures, &mut self.more.documents);
        if to.is_some()
            && let Some(chosen) =
                attach::buttons(ui, field, to, editable, room, pictures, documents)
        {
            self.more.error = chosen.err().map(|e| e.to_string());
        }
    }

    /// Words alone are saved at once. With files and pictures it takes a while, and until it is
    /// done all stays here.
    pub(super) fn save(&mut self, ctx: &Context, to: Option<Destination<'_>>) -> Option<Action> {
        if self.more.is_empty() && (self.files.len(), self.images.len()) == (self.was.1, self.was.2)
        {
            return Some(Action::Save);
        }
        let started = self.start(ctx, to);
        self.more.error = started.err().map(|e| e.to_string());
        None
    }

    fn start(&mut self, ctx: &Context, to: Option<Destination<'_>>) -> io::Result<()> {
        let picks = self.more.pictures.snapshot()?;
        if self.images.len() + picks.len() > pictures::MAX {
            return Err(io::Error::other(
                "A message can include at most four images.",
            ));
        }
        if self.files.len() > self.more.documents.room() {
            return Err(io::Error::other(documents::TOO_MANY));
        }
        let approved = self.more.documents.snapshot(to)?;
        let (text, notes) = self.text();
        let text = self.says(text);
        let (images, files) = (self.images.clone(), self.files.clone());
        let lease = self.lease.as_mut();
        let lease = lease.ok_or_else(|| io::Error::other("Open this edit again."))?;
        let (store, chat, editor) = lease.keys()?;
        let (item, revision) = (self.id, self.revision);
        // The chat may not be shown again before Ruca ends.
        let draft = self.slot.ticket();
        let of_draft = self.slot.sends();
        self.more.saving = Some(Job::start(ctx, move || {
            let chats = store.chats()?.of_draft(of_draft);
            let copies = approved.copies(&chats)?;
            let text = approved.prepare(&chats, Some(chat), text)?;
            let more = (notes.as_str(), files, copies);
            pictures::attach(&chats, chat, text, more, picks, |text, new| {
                let images = [&images, new].concat();
                chats.queue_edit_held_with(chat, item, revision, editor, Some(text), Some(&images))
            })?;
            if let Some(draft) = draft {
                draft.accepted();
            }
            Ok(())
        }));
        Ok(())
    }
}

impl Chat {
    /// An edit waits with its chat until the pane shows that again. Meanwhile the message may go.
    pub(in crate::chat) fn switch_edit(&mut self, previous: Option<Uuid>) {
        self.edit_draft = Default::default();
        if let Some((mut edit, chat)) = self.editing.take().zip(previous) {
            if !edit.saving()
                && let Some(lease) = &mut edit.lease
            {
                lease.rest();
            }
            self.edits.insert(chat, edit);
        }
        self.editing = self.current.and_then(|chat| self.edits.remove(&chat));
    }

    /// Saves the words of the edit like a draft, and brings back those of an edit that ended with
    /// its pane or with Ruca.
    pub(in crate::chat) fn keep_edit(&mut self, ctx: &Context, host: Option<Host<'_>>, cwd: &Path) {
        let Some(chat) = self.current else { return };
        let here = self.loaded_workspace.as_deref() == Some(cwd);
        let host = host.filter(|_| here).map(|host| host.of_edit(chat));
        let account = self.list.iter().find(|known| known.id == chat);
        let account = account.and_then(|known| Some(known.account.as_ref()?.name.as_str()));
        if let Some(edit) = &mut self.editing {
            if edit.slot.attach(host, cwd, None, account) {
                edit.slot.starts(&edit.was.0);
            }
            return;
        }
        // Another window can still be at it.
        let host = host.filter(|_| self.queue_state.unheld());
        let slot = &mut self.edit_draft;
        slot.attach(host, cwd, None, account);
        if let Some(Back { text, pieces, .. }) = slot.left_over(&self.recovery) {
            self.words_return(chat, &text);
            self.pictures.restore(ctx, &pieces, true);
            self.documents.restore(cwd, &pieces, true);
            self.recovery.takes_over(&mut self.edit_draft);
            toast::info(ctx, LEFT);
        }
    }

    /// Its message went or changed first. What was attached to that went with it.
    pub(in crate::chat) fn edit_returns(&mut self, ctx: &Context, mut edit: Edit) {
        if let Some(chat) = self.current.filter(|_| edit.changed()) {
            let (text, notes) = edit.text();
            self.words_return(chat, &(text + &notes));
            self.pictures.append(edit.more.pictures);
            self.documents.append(edit.more.documents);
            self.focus_composer = true;
            self.recovery.takes_over(&mut edit.slot);
            toast::info(ctx, WENT);
        } else {
            edit.slot.clear();
        }
    }

    fn words_return(&mut self, chat: Uuid, words: &str) {
        let words = self.mentions.restore(Some(chat), &self.prompt, words);
        self.add_to_composer(&words);
    }
}

#[cfg(test)]
mod tests;
