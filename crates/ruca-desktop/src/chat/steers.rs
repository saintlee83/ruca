//! Messages that went into a turn while it ran, drawn in the place where the agent read them.
use super::{
    Quote, Store, Turn, appearance, controls, egui, files, find, folded, is_active, pictures,
    queue, reply, transcript, walk,
};
use egui::{Align, Frame, Layout, Margin, RichText, Ui};
use ruca_sessions::chat::{decided::sent_back, steps::Step};
use std::{collections::HashSet, ops::Range};

/// What a turn did up to a message it was sent, or to its end. Where it is known what came between
/// its steps, also up to where each passage ends.
pub(super) struct Piece<'a> {
    pub steps: Range<usize>,
    pub answer: &'a str,
    pub steer: Option<&'a Step>,
    /// Whether these were its last words until a hook sent it back to work.
    pub sent_back: bool,
}

pub(super) fn pieces<'a>(steps: &'a [Step], answer: &'a str) -> Vec<Piece<'a>> {
    let (mut from, mut said) = (0, 0);
    let mut pieces = vec![];
    for (index, step) in steps.iter().enumerate() {
        let Some(after) = step.after() else { continue };
        let until = after.clamp(said, answer.len());
        // Never inside a character, whatever the stored turn says.
        let until = if answer.is_char_boundary(until) {
            until
        } else {
            said
        };
        let words = answer[said..until].trim_matches('\n');
        let steer = Some(step).filter(|step| step.steer.is_some());
        if steer.is_none() && words.trim().is_empty() {
            continue;
        }
        pieces.push(Piece {
            steps: from..index,
            answer: words,
            steer,
            sent_back: steps[index..]
                .iter()
                .take_while(|step| step.notice.is_some())
                .any(sent_back),
        });
        (from, said) = (index + usize::from(steer.is_some()), until);
    }
    let rest = &answer[said..];
    pieces.push(Piece {
        steps: from..steps.len(),
        answer: if said == 0 {
            rest
        } else {
            rest.trim_start_matches('\n')
        },
        steer: None,
        sent_back: false,
    });
    pieces
}

/// The piece with the turn's last words. A turn that is over can have done more after them.
pub(super) fn last(pieces: &[Piece], running: bool) -> usize {
    let end = pieces.len() - 1;
    let before = pieces.iter().rev().nth(1);
    let more = pieces[end].answer.trim().is_empty() && before.is_some_and(|p| p.steer.is_none());
    end - usize::from(more && !running)
}

/// What the agent said last, after all it read.
pub(super) fn last_reply(turn: &Turn) -> &str {
    let pieces = pieces(&turn.steps, &turn.answer);
    pieces[last(&pieces, is_active(turn))].answer
}

/// The messages of a turn in the order they are shown, for Find: its prompt is part 0, then the
/// notices, the answer and the message of each piece take turns.
pub(super) fn answer_part(piece: usize) -> usize {
    piece * 3 + 2
}

pub(super) fn notices_part(piece: usize) -> usize {
    answer_part(piece) - 1
}

/// How a message in the user's bubble stands.
pub(super) enum Fate {
    Waiting,
    Read(Option<u64>),
    /// Its turn ended, and nobody can tell whether it was read.
    Unknown,
}

pub(super) struct Bubble<'a> {
    /// The message's own ID, which it keeps once it is read.
    pub id: Option<&'a str>,
    pub turn: &'a Turn,
    pub sessions: &'a Store,
    pub assets: Option<pictures::Scope<'a>>,
    pub leading: f32,
    pub now: &'a jiff::Zoned,
    pub find: &'a mut find::Find,
    pub walk: &'a mut walk::Walk,
    pub pictures: &'a mut pictures::Pictures,
    pub unfolded: &'a mut HashSet<(u64, usize)>,
}

impl Bubble<'_> {
    /// Whether Find in chat was picked from its menu.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        part: usize,
        prompt: &str,
        images: &[ruca_sessions::Uuid],
        fate: Fate,
    ) -> bool {
        let p = appearance::palette(ui);
        let key = (self.turn.number, part);
        let searching = self.find.expand(key.0, part);
        let said = files::bubble(prompt, searching);
        let (quote, body) = if searching {
            (None, &*said)
        } else {
            Quote::split(&said)
        };
        let folded = folded(body);
        let long = folded.is_some() && !searching;
        let whole = searching || self.unfolded.contains(&key);
        let shown = folded.filter(|_| !whole).unwrap_or_else(|| body.to_owned());
        let width = ui.available_width() * 0.8;
        let mut find = false;
        self.walk.start(ui);
        let mut content = |ui: &mut Ui| {
            let owner = self.assets.map(|scope| scope.owner);
            // One not read yet is kept with the queue, not with the turn.
            let turn = (!matches!(fate, Fate::Waiting)).then_some((self.turn.session, None));
            self.pictures
                .saved_row(ui, self.sessions, owner, images, prompt, turn);
            files::chips(ui, prompt, self.sessions, owner, self.pictures);
            if let Some(quote) = &quote {
                reply::summary(ui, quote);
            }
            let message = self
                .find
                .message(ui, key.0, part, find::Body::Prompt(&shown), |ui| {
                    ui.label(RichText::new(&shown).line_height(Some(self.leading)))
                });
            let read = match fate {
                Fate::Read(at) => at,
                Fate::Waiting | Fate::Unknown => None,
            };
            let said = find::Body::Prompt(body);
            let name = match self.id {
                Some(id) => egui::Id::new(("steer", id)),
                None => walk::name(key.0, part),
            };
            self.walk.message(ui, name, "You", read, said, &message);
            let authored = super::documents::authored(&shown);
            self.pictures
                .references(ui, self.assets, self.turn.session, false, authored);
            find = reply::menu(ui, &message, body, false, None, None, None).1;
            if long {
                let label = if whole { "Show less" } else { "Show more" };
                if ui.link(label).clicked() && !self.unfolded.remove(&key) {
                    self.unfolded.insert(key);
                }
            }
            match fate {
                Fate::Waiting => {
                    ui.label(RichText::new("Waiting to be read").size(11.0).weak());
                }
                Fate::Read(at) => {
                    if let Some(at) = at {
                        transcript::timestamp(ui, at, self.now);
                    }
                }
                Fate::Unknown => {
                    let said = "The turn ended before Ruca could tell whether the agent read this. Send it again if you still need it.";
                    let said = RichText::new(said).size(11.0).color(p.destructive);
                    ui.add(egui::Label::new(said).wrap());
                }
            }
        };
        ui.push_id(("steer", key), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                Frame::new()
                    .fill(p.wash(if p.dark { 0.07 } else { 0.04 }))
                    .corner_radius(12)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        ui.with_layout(Layout::top_down(Align::Min), &mut content);
                    });
            });
        });
        find
    }
}

/// The words a turn's user wrote, its prompt first.
pub(super) fn said(turn: &Turn) -> impl Iterator<Item = &str> {
    let steered = turn.steps.iter().filter(|step| step.steer.is_some());
    std::iter::once(turn.prompt.as_str()).chain(steered.map(|step| step.target.as_str()))
}

/// The queue card's Steer button. Reports a click.
pub(super) fn button(ui: &mut Ui, why_not: Option<&str>) -> bool {
    let button = |ui: &mut Ui| {
        controls::small_icon_button_tip(
            ui,
            crate::icons::Icon::named("CornerDownRight"),
            "Steer",
            "Send now, while the agent keeps working",
        )
    };
    match why_not {
        None => button(ui).clicked(),
        Some(why) => {
            ui.add_enabled_ui(false, button)
                .inner
                .on_disabled_hover_text(why);
            false
        }
    }
}

impl super::Chat {
    /// The turn a message can go into now.
    pub(super) fn steerable(&self) -> Option<queue::Steerable> {
        self.queue_state.steerable
    }

    /// The queued message an empty composer sends into the turn.
    pub(super) fn steer_first(&self) -> Option<queue::Action> {
        let first = self.queued.first()?;
        (self.steerable().is_some()
            && self.editing.is_none()
            && self.queue_state.can_dispatch(first))
        .then_some(queue::Action::Steer(first.id))
    }
}

#[cfg(test)]
mod tests;
