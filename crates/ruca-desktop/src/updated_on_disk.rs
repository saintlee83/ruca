//! Says once that another build of Ruca took the place of the one that runs, and offers a restart.
use crate::{Desktop, egui, job::Job, navigation::Navigation, toast};
use ruca_workspace::program::{Installed, RESTART};
use std::time::{Duration, Instant};

const NOTICE: &str = "updated-on-disk";
const LATER: &str = "updated-on-disk-later";
/// Besides each time the window comes to the front, for an upgrade in one of its own terminals.
const LOOK_AGAIN: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(crate) struct Watch {
    program: Option<&'static Installed>,
    looking: Option<Job<bool>>,
    looked: Option<Instant>,
    in_front: bool,
}

impl Watch {
    pub(crate) fn of(program: Option<&'static Installed>) -> Self {
        Self {
            program,
            ..Default::default()
        }
    }

    /// Whether a look just found a build that was not told of yet.
    fn found(&mut self, ctx: &egui::Context) -> bool {
        let Some(program) = self.program else {
            return false;
        };
        let front = ctx.input(|i| i.focused);
        let came = !std::mem::replace(&mut self.in_front, front) && front;
        let looked = self.looking.as_ref().and_then(Job::poll);
        if looked.is_some() {
            self.looking = None;
        }
        let due = came || self.looked.is_none_or(|at| at.elapsed() >= LOOK_AGAIN);
        if due && self.looking.is_none() {
            self.looked = Some(Instant::now());
            self.looking = Some(Job::start(ctx, || program.newly_replaced()));
        }
        // An idle window draws no frame by itself. The end of a look brings one anyway.
        if let (None, Some(at)) = (&self.looking, self.looked) {
            ctx.request_repaint_after(LOOK_AGAIN.saturating_sub(at.elapsed()));
        }
        // An error is no news: while an upgrade is under way, the file can be missing.
        matches!(looked, Some(Ok(true)))
    }
}

impl Desktop {
    pub(crate) fn updated_on_disk(&mut self, ctx: &egui::Context) {
        let mut say = self.updated_on_disk.found(ctx);
        if say {
            // The way out for chats that a newer Ruca saved is another one now.
            self.chat_recovery.look_soon();
        }
        if toast::acted(ctx, NOTICE) {
            if self.next.is_none() {
                self.next = Some(Navigation::Restart);
            } else {
                // Something else is asked about first.
                say = true;
            }
        }
        if say {
            toast::card(
                ctx,
                NOTICE,
                "Ruca was updated on disk",
                "Another version was installed while this window was open. Restart Ruca to use it. \
                 Chats and terminals that are at work go on.",
                Some((RESTART.into(), NOTICE)),
                toast::Card {
                    quiet: Some(("Later".into(), LATER)),
                    ..Default::default()
                },
                f64::INFINITY,
            );
        }
    }
}

#[cfg(test)]
mod tests;
