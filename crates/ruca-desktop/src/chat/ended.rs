//! Has a screen reader say that an agent has ended its turn in the chat in view, as the cards that
//! ask say what they ask.

use super::{Turn, decided, is_active, timing};
use eframe::egui::{
    Context, Id, Rect, Sense, Ui, Vec2,
    accesskit::{Live, Role},
};
use ruca_sessions::Uuid;
use ruca_workspace::redact;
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
    let why = error.filter(|_| state == "failed").map(redact::shown);
    let mut why = why.iter().flat_map(|why| why.lines());
    Some(match why.find(|line| !line.trim().is_empty()) {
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
    /// When the turns were last read.
    read_ms: u64,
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
        let since = std::mem::replace(&mut self.read_ms, timing::now_ms());
        // The others ended long ago, also those that an undone rewind brings back.
        let new = |turn: &&Turn| {
            is_active(turn)
                || self.works.contains(&Id::new(turn.session))
                || turn.created_ms >= since
        };
        let seen = turns.iter().filter(new).map(|turn| {
            // What a row of the turn says is not said twice.
            let why = turn.error.as_deref().filter(|e| !decided::says(turn, e));
            Seen {
                place: turn.number,
                id: Id::new(turn.session),
                end: end(who, &turn.state, why),
            }
        });
        let seen: Vec<_> = seen.collect();
        self.read(chat, seen);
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
