//! Has a screen reader say that an agent has ended its turn in the chat in view, as the cards that
//! ask say what they ask.

use super::Turn;
use eframe::egui::{
    Context, Id, Rect, Sense, Ui, Vec2,
    accesskit::{Live, Role},
};
use ruca_sessions::Uuid;
use std::collections::HashSet;

/// A turn as the chat was just read.
pub(super) struct Seen {
    /// What stands further down is newer.
    pub place: u64,
    pub id: Id,
    /// Who ended it and how, unless it is still at work.
    pub end: Option<String>,
}

/// `who` ended a turn in `state`, unless it is still at work.
pub(super) fn end(who: &str, state: &str, error: Option<&str>) -> Option<String> {
    let how = match state {
        "queued" | "running" => return None,
        "completed" => "finished",
        "failed" => "failed",
        _ => "was stopped",
    };
    let why = error.filter(|_| state == "failed");
    let why = why.and_then(|why| why.lines().find(|line| !line.trim().is_empty()));
    Some(match why {
        Some(why) => format!("{who} {how}: {}", why.chars().take(200).collect::<String>()),
        None => format!("{who} {how}"),
    })
}

#[derive(Default)]
pub(super) struct Ended {
    /// The frame that last showed the chat.
    frame: u64,
    /// The chat as it was last read, while it was in view.
    chat: Option<Uuid>,
    works: HashSet<Id>,
    newest: u64,
    said: String,
    /// How often something was said: the same words are said again for another turn.
    times: u64,
}

impl Ended {
    /// Called before a chat that is shown is read. What ended out of view is not said.
    pub fn begin(&mut self, ctx: &Context, chat: Option<Uuid>) {
        let frame = ctx.cumulative_frame_nr();
        if self.frame + 1 < frame || chat.is_none() {
            self.chat = None;
            self.said.clear();
        }
        self.frame = frame;
    }

    pub fn read(&mut self, chat: Uuid, turns: impl IntoIterator<Item = Seen>) {
        let known = self.chat.replace(chat) == Some(chat);
        let worked = std::mem::take(&mut self.works);
        let before = std::mem::take(&mut self.newest);
        let mut news = vec![];
        for turn in turns {
            self.newest = self.newest.max(turn.place);
            match turn.end {
                None => {
                    self.works.insert(turn.id);
                }
                Some(end) if worked.contains(&turn.id) || turn.place > before => news.push(end),
                Some(_) => (),
            }
        }
        if !known {
            self.said.clear();
        } else if !news.is_empty() {
            self.said = news.join(". ");
            self.times += 1;
        }
    }

    pub fn turns(&mut self, chat: Uuid, who: &str, turns: &[Turn]) {
        self.read(
            chat,
            turns.iter().map(|turn| Seen {
                place: turn.number,
                id: Id::new(turn.session),
                end: end(who, &turn.state, turn.error.as_deref()),
            }),
        );
    }

    pub fn tell(&self, ui: &Ui) {
        if self.said.is_empty() {
            return;
        }
        let id = ui.id().with(("turn-ended", self.times));
        ui.interact(
            Rect::from_min_size(ui.cursor().min, Vec2::ZERO),
            id,
            Sense::hover(),
        );
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(Role::Label);
            node.set_live(Live::Polite);
            node.set_value(self.said.as_str());
        });
    }
}

#[cfg(test)]
mod tests;
