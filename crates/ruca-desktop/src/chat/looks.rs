//! A chat on screen looks at the store every so often, and reads it again only when something in
//! it can have changed.
use super::{Chat, Duration, Instant, Path, Store, egui, queue};
use egui::mutex::Mutex;
use ruca_sessions::chat::kept::Kept;
use std::sync::Arc;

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
            let seen = cwd.canonicalize().ok().map(|path| (stand, path));
            if !asked && seen.is_some() && self.seen == seen && self.settled() {
                return Ok(false);
            }
            self.seen = None;
            self.read(chats, cwd)?;
            self.seen = seen;
            Ok(true)
        });
        Some(read.unwrap_or_else(|e| {
            self.queue_state = queue::State::default();
            self.error = Some(e.to_string());
            true
        }))
    }

    /// Whether only a write to the store can change what is shown. A running turn's worker can die
    /// without one, a queued message's hold or a question to the owner runs out, and Find compares
    /// its results with the newest turn.
    fn settled(&self) -> bool {
        self.older_active != Some(true)
            && self.queued.is_empty()
            && !self.find.open
            && !self.bot_cards.waits()
    }

    /// Lets go of what a closed tab's chat can read again when it is reopened. What the user left
    /// in it stays: drafts and their files, answers, a message on its way, what is unfolded, and
    /// the transcript of one who scrolled up in it.
    pub(super) fn release_closed(&mut self, frame: u64) {
        if !self.turns.is_empty() && self.transcript.release(frame) {
            self.turns = Vec::new();
            // The tab strip names the chat before its next read.
            self.list.retain(|c| Some(c.id) == self.current);
            self.list.shrink_to_fit();
            self.picker.release();
            self.recall = Default::default();
            self.edit_cards.release();
            self.rail.release();
            self.outputs = Default::default();
            self.live = Default::default();
            self.growing = Default::default();
            self.updated = None;
        }
    }
}

#[cfg(test)]
mod tests;
