//! The message of a room that is not sent, kept as that of a chat is. Rooms belong to no folder, so
//! it is the same in every workspace.

use super::{Room, Uuid, composer};
use crate::chat::{
    documents::Destination,
    drafts::{Back, Host, Piece, Window, still},
    hidden,
};
use eframe::egui::Ui;
use std::path::Path;

const FOLDER: &str = "group";

impl Window {
    /// Deletes the draft of a room that was deleted.
    pub(crate) fn forget_room(&self, room: Uuid) {
        self.forget(Path::new(FOLDER), Some(room), None);
    }
}

impl Room {
    fn pieces(&self) -> Vec<Piece> {
        let mut pieces = self.pictures.pieces(None, true);
        pieces.extend(self.documents.pieces(None, true));
        pieces
    }

    /// Puts what was kept into the message box, above what is there already.
    pub(super) fn restore_draft(&mut self, ui: &Ui, host: Option<Host<'_>>, to: Destination<'_>) {
        self.slot
            .attach(host, Path::new(FOLDER), Some(self.room), None);
        if !self.editable() || composer::composing(ui, self.field()) || !still(ui) {
            return;
        }
        let pieces = self.pieces();
        let Some(back) = self.slot.take(&self.draft, &pieces) else {
            return;
        };
        let Back {
            text,
            pieces,
            above,
            ..
        } = back;
        let typed = std::mem::replace(&mut self.draft, hidden::strip(&text, None, None).0);
        if above && !typed.trim().is_empty() {
            if !self.draft.is_empty() {
                self.draft.push_str("\n\n");
            }
            self.draft.push_str(&typed);
        }
        self.pictures.restore(ui.ctx(), &pieces, above);
        self.documents.restore(to.workspace.cwd, &pieces, above);
        let pieces = self.pieces();
        self.slot.holds(&self.draft, &pieces, above);
    }

    pub(super) fn keep_draft(&mut self) {
        // One on its way, or that may be posted, stays as it was sent.
        if self.editable() {
            let pieces = self.pieces();
            self.slot.keep(&self.draft, &pieces, String::new);
        }
    }

    /// What the message is posted by. A second post by it is none, also after a crash.
    pub(super) fn request(&mut self) -> Uuid {
        let ids = self.slot.sends();
        ids.first().copied().unwrap_or_else(Uuid::new_v4)
    }

    /// Whether what is in the message box would be gone if Ruca ended now.
    pub(crate) fn loses_words(&self) -> bool {
        let read = self.pictures.read(None, true) && self.documents.read(None, true);
        !(read && self.slot.kept(&self.draft, &self.pieces()))
    }
}
