//! A chat on screen looks at the store every so often, and reads it again only when something in
//! it can have changed.
use super::{Chat, Chats, Duration, HISTORY_PAGE, Instant, Path, Store, Turn, Uuid, egui, queue};
use egui::mutex::Mutex;
use ruca_sessions::chat::kept::{Kept, Known};
use ruca_workspace::reach;
use std::{io, sync::Arc};

pub(super) const EVERY: Duration = Duration::from_millis(700);

/// The connection that the panes of a window share and keep open.
pub(crate) fn shared(ctx: &egui::Context) -> Arc<Mutex<Kept>> {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Arc<Mutex<Kept>>>(egui::Id::new("kept-chats"))
            .clone()
    })
}

impl Chat {
    /// Looks at the store when that is due, or at once after `updated` was cleared. Tells whether
    /// the chat was read again; none when no look was due.
    pub(super) fn look(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        cwd: &Path,
    ) -> Option<bool> {
        let asked = self.updated.is_none();
        if self.updated.is_some_and(|at| at.elapsed() < EVERY) {
            return None;
        }
        self.updated = Some(Instant::now());
        let kept = shared(ctx);
        let mut kept = kept.lock();
        let read = kept.look(sessions).and_then(|(chats, stand)| {
            let seen = reach::real(cwd).ok().map(|path| (stand, path));
            if !asked && seen.is_some() && self.seen == seen && !self.passed(chats)? {
                return Ok(false);
            }
            self.seen = None;
            self.read(chats, cwd)?;
            self.seen = seen;
            Ok(true)
        });
        Some(read.unwrap_or_else(|e| {
            self.async_questions = Default::default();
            self.queue_state = queue::State::default();
            self.error = Some(e.to_string());
            true
        }))
    }

    /// Whether something else than a write to the store changed what is shown. A running turn's
    /// worker can die without one, a queued message's hold or a question to the owner runs out, and
    /// Find compares its results with the newest turn.
    fn passed(&self, chats: &Chats) -> io::Result<bool> {
        if self.find.open || self.bot_cards.waits() {
            return Ok(true);
        }
        match self.current {
            Some(id) if self.older_active == Some(true) || !self.queued.is_empty() => {
                chats.passed(id, self.queue_state.holds())
            }
            _ => Ok(false),
        }
    }

    /// Lets go of what a closed tab's chat can read again when it is reopened. What the user left
    /// in it stays: drafts and their files, answers, a message on its way, what is unfolded, and
    /// the transcript of one who scrolled up in it.
    pub(super) fn release_closed(&mut self, frame: u64) {
        if !self.turns.is_empty() && self.transcript.release(frame) {
            self.turns = Vec::new();
            self.recent = Default::default();
            // The tab strip names the chat before its next read.
            self.list.retain(|c| Some(c.id) == self.current);
            self.list.shrink_to_fit();
            self.picker.release();
            self.recall = Default::default();
            self.edit_cards.release();
            self.rail.release();
            self.outputs = Default::default();
            self.live = Default::default();
            self.async_questions = Default::default();
            self.growing = Default::default();
            self.updated = None;
        }
    }
}

/// The latest turns of a chat that shows an older page.
#[derive(Default)]
pub(super) struct Latest {
    known: Known,
    turns: Vec<Turn>,
}

impl Latest {
    pub(super) fn read(&mut self, chats: &Chats, id: Uuid) -> io::Result<&[Turn]> {
        let (known, turns) = (&mut self.known, &self.turns);
        self.turns = chats.history_again(known, turns, id, None, HISTORY_PAGE)?;
        Ok(&self.turns)
    }
}

#[cfg(test)]
mod tests;
