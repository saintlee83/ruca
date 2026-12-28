//! What the agent program decided by itself, as a quiet row where it happened. It stays while the
//! steps are folded. Under a message that a hook kept from the agent, a button brings it back.
use super::{
    Chat, Job, Store, Turn, Uuid, appearance, controls, egui,
    find::Find,
    hidden, is_active, pictures,
    rewind::Message,
    steers::{self, Piece},
    timing,
};
use crate::icons::{self, Icon};
use egui::{RichText, Ui, vec2};
use ruca_sessions::chat::{
    decided::{Notice, words},
    steps::Step,
};

/// How long after its turn a notice is still news to a screen reader.
const NEWS_MS: u64 = 10_000;

#[derive(Default)]
pub(super) struct State {
    /// The message on its way back, and its chat.
    returning: Option<(Uuid, Job<Message>)>,
}

/// The words of a notice as its row shows them.
pub(super) fn said(step: &Step) -> String {
    hidden::reveal(&words(step))
}

pub(super) fn row(ui: &mut Ui, step: &Step) -> egui::Response {
    let p = appearance::palette(ui);
    let (icon, ink) = match step.notice {
        Some(Notice::Held) => (Icon::OctagonX, p.destructive),
        Some(Notice::Warned) => (Icon::AlertTriangle, p.muted_foreground),
        _ => (Icon::Info, p.muted_foreground),
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.;
        let (rect, _) = ui.allocate_exact_size(vec2(14., 18.), egui::Sense::hover());
        let rect = egui::Rect::from_center_size(rect.center(), vec2(13., 13.));
        icons::paint(ui.painter(), rect, icon, ink);
        let text = RichText::new(said(step))
            .font(appearance::activity_font(ui))
            .color(ink);
        ui.add(egui::Label::new(text).wrap());
    })
    .response
}

/// Whether a row of the turn already says what it failed with.
pub(super) fn says(turn: &Turn, error: &str) -> bool {
    let mut held = turn.steps.iter().filter(|step| holds(step));
    held.any(|step| words(step) == error)
}

fn holds(step: &Step) -> bool {
    step.notice == Some(Notice::Held)
}

impl State {
    /// Those of a piece of the turn, unless its steps are `open` and so have them. `returns` is
    /// the chat, if its composer takes a message back.
    pub fn notices(
        &mut self,
        ui: &mut Ui,
        turn: &Turn,
        (pieces, index): (&[Piece], usize),
        open: bool,
        returns: Option<(&Store, Uuid)>,
        find: &mut Find,
    ) {
        let steps = &turn.steps[pieces[index].steps.clone()];
        let notices = (steps.iter().enumerate()).filter(|(_, step)| step.notice.is_some());
        let notices: Vec<_> = notices.collect();
        let ended = turn.finished_ms.unwrap_or(0);
        let news = is_active(turn) || timing::now_ms().saturating_sub(ended) < NEWS_MS;
        for (nth, (at, step)) in notices.iter().enumerate() {
            if !open {
                let part = steers::notices_part(index);
                find.notice(ui, turn.number, part, &steps[..*at], step);
            }
            if news {
                // Not by its step: a thought before it can go again.
                let id = egui::Id::new(("decided", turn.session, index, nth));
                controls::say(ui, id, &words(step));
            }
        }
        let Some((sessions, chat)) = returns else {
            return;
        };
        if !notices.iter().any(|(_, step)| holds(step)) {
            return;
        }
        let edit = |ui: &mut Ui| {
            controls::ghost_button(ui, self.returning.is_none(), "Edit message")
                .on_hover_text("Put this message back into the composer")
        };
        if ui.push_id((turn.session, index), edit).inner.clicked() {
            // The one it follows, or else the one that began the turn.
            let before = pieces[..index].iter().rev().find_map(|piece| piece.steer);
            let (prompt, images) = match before {
                Some(step) => {
                    let images = step.steer.as_ref().map(|steer| steer.images.clone());
                    (step.target.clone(), images.unwrap_or_default())
                }
                None => (turn.prompt.clone(), turn.image_attachments.clone()),
            };
            let (sessions, ctx) = (sessions.clone(), ui.ctx().clone());
            let read = move || Message::read(&ctx, &sessions.chats()?, chat, prompt, &images);
            self.returning = Some((chat, Job::start(ui.ctx(), read)));
        }
    }
}

impl Chat {
    /// Puts the message whose button was pressed into the composer.
    pub(super) fn poll_decided(&mut self, ctx: &egui::Context) {
        let Some((chat, job)) = &self.decided.returning else {
            return;
        };
        let chat = *chat;
        if self.current != Some(chat) {
            self.decided.returning = None;
            return;
        }
        if self.submitting() || self.editing.is_some() {
            return;
        }
        let Some(read) = job.poll() else { return };
        self.decided.returning = None;
        let room = pictures::MAX.saturating_sub(self.pictures.count());
        match read {
            Err(e) => self.error = Some(e.to_string()),
            Ok(message) if message.pictures.len() > room => {
                self.error = Some(
                    "The composer has no room for this message's pictures. Remove some there first."
                        .to_owned(),
                );
            }
            Ok(message) => {
                self.give_back(ctx, chat, message);
            }
        }
    }
}

#[cfg(test)]
mod tests;
