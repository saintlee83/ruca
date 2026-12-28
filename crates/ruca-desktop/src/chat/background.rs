//! Keeps the queues of all chats going while Ruca runs, also of those not on screen.
use super::{Chat, Job, Uuid};
use crate::Desktop;
use eframe::egui;
use ruca_sessions::chat::queued::QueuePass;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

const EVERY: Duration = Duration::from_secs(3);

pub(crate) struct Queues {
    /// When this Ruca started. What was queued before waits until its chat is used again.
    pub(crate) since: u64,
    /// None has the next frame look again.
    pub(crate) looked: Option<Instant>,
    job: Option<Job<QueuePass>>,
    /// A message waits for the end of a turn, so look again without the user doing anything.
    waiting: bool,
    /// The messages that could not be sent. Their chat tries again, and says why, once it shows.
    refused: HashSet<Uuid>,
}

impl Queues {
    pub(crate) fn new(since: u64) -> Self {
        Self {
            since,
            looked: None,
            job: None,
            waiting: false,
            refused: HashSet::new(),
        }
    }
}

impl Chat {
    /// Whether the queue is left to the user: a message could not be sent, a link opened the
    /// chat, or a queued message is being edited.
    pub(super) fn queue_waits(&self) -> bool {
        self.stalled || self.held || self.editing.is_some()
    }
}

impl Desktop {
    /// The chats whose queue waits for the user in one of the window's panes, shown or not.
    fn waiting_queues(&self) -> impl Iterator<Item = Uuid> {
        self.chat_panes
            .values()
            .chain(self.conversations.values())
            .flat_map(|chat| {
                let shown = chat.conversation().filter(|_| chat.queue_waits());
                // One whose message was refused waits until it is opened and says why.
                shown
                    .into_iter()
                    .chain(chat.failed.keys().flatten().copied())
            })
    }

    pub(crate) fn continue_queues(&mut self, ctx: &egui::Context) {
        // A test's worker would be the test binary: nothing is ever sent there.
        if cfg!(test) {
            return;
        }
        if let Some(result) = self.queues.job.as_ref().and_then(Job::poll) {
            self.queues.job = None;
            // A look that failed is made again; each chat reports its own trouble.
            if let Ok(pass) = result {
                self.queues.refused.extend(pass.refused);
                self.queues.waiting = pass.waiting;
            }
        }
        let since_look = self.queues.looked.map_or(EVERY, |at| at.elapsed());
        if self.queues.job.is_some() {
            return;
        }
        if since_look < EVERY {
            if self.queues.waiting {
                ctx.request_repaint_after(EVERY - since_look);
            }
            return;
        }
        self.queues.looked = Some(Instant::now());
        let skip = self
            .waiting_queues()
            .chain(self.queues.refused.iter().copied())
            .collect();
        let (sessions, store, since) =
            (self.sessions.clone(), self.store.clone(), self.queues.since);
        self.queues.job = Some(Job::start(ctx, move || {
            // The user is there: a request of the turn reaches them as a notification and a card.
            let chats = sessions.chats()?.attended();
            let worker = ruca_workspace::program::path()?;
            chats.continue_queues(&worker, since, &skip, || store.archived_paths())
        }));
    }
}

#[cfg(test)]
mod tests;
