//! A long turn on the screen. Its parts stand in the order in which it happened, and only those in
//! sight are drawn. What it did folds once it is over, when nothing the reader looks at moves.
use super::{
    Turn, egui, is_active,
    steers::Piece,
    transcript::{Geometry, NEAR},
};
use egui::{Id, Rangef, Rect, Ui, UiBuilder, text_selection::LabelSelectionState, vec2};
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
};

/// A part of a turn. One that is out of sight and was drawn before keeps its room.
pub(super) struct Part<'a> {
    parent: &'a mut Ui,
    child: Ui,
    id: Id,
    top: f32,
    /// How high it was when it was last drawn as wide as now.
    was: Option<f32>,
    /// How far what is above it has grown in this frame.
    grown: f32,
}

/// How far what is above the view has grown in this frame, up to the part that is drawn.
fn grown() -> Id {
    Id::new("chat-turn-grown")
}

/// Before the parts of a turn are drawn, tells whether those out of sight are drawn as well: when
/// it folds or opens, none has the room it had.
pub(super) fn begin(ui: &Ui, geometry: &Geometry, turn: u64, open: bool) -> bool {
    let fold = ui.id().with("open");
    let turned = ui.data_mut(|data| {
        data.insert_temp(grown(), geometry.grown);
        let was = data.get_temp(fold);
        data.insert_temp(fold, open);
        was != Some(open)
    });
    turned || geometry.whole() || !geometry.knows(turn)
}

/// Once they are, tells how far those above the view have grown.
pub(super) fn end(ui: &Ui, geometry: &Geometry) -> f32 {
    let now: f32 = ui.data(|data| data.get_temp(grown())).unwrap_or_default();
    now - geometry.grown
}

impl<'a> Part<'a> {
    /// None if it is out of sight, unless all has to be drawn: `whole`.
    pub fn new(parent: &'a mut Ui, id: Id, whole: bool) -> Option<Self> {
        let width = parent.available_width();
        let room: Option<egui::Vec2> = parent.data(|data| data.get_temp(id));
        let was = room.filter(|room| room.x == width).map(|room| room.y);
        let top = parent.cursor().top();
        let near = parent.clip_rect().y_range().expand(NEAR);
        let away = |height: &f32| top > near.max || top + height < near.min;
        if let Some(height) = was.filter(away).filter(|_| !whole) {
            // As many automatic IDs as one that is drawn takes.
            parent.skip_ahead_auto_ids(1);
            leave(parent, vec2(width, height));
            return None;
        }
        Some(Self::drawn(parent, id, was))
    }

    /// The last words of a turn, whose room is not kept: they grow, and more belongs to them.
    pub fn last(parent: &'a mut Ui, id: Id) -> Self {
        Self::drawn(parent, id, None)
    }

    fn drawn(parent: &'a mut Ui, id: Id, was: Option<f32>) -> Self {
        let mut child = parent.new_child(UiBuilder::new().id_salt(id));
        // egui numbers what is in it by what stands before it. Without that a selection stays
        // when the turn goes on, and when it folds.
        let first = child.unique_id().value().wrapping_add(1);
        child.skip_ahead_auto_ids(id.value().wrapping_sub(first) as usize);
        let grown = parent.data(|data| data.get_temp(grown()));
        Self {
            top: parent.cursor().top(),
            grown: grown.unwrap_or_default(),
            parent,
            child,
            id,
            was,
        }
    }
}

/// Goes on below what has this size.
fn leave(ui: &mut Ui, size: egui::Vec2) {
    if size.y > 0. {
        ui.advance_cursor_after_rect(Rect::from_min_size(ui.cursor().min, size));
    } else {
        ui.skip_ahead_auto_ids(1);
    }
}

impl Deref for Part<'_> {
    type Target = Ui;
    fn deref(&self) -> &Ui {
        &self.child
    }
}

impl DerefMut for Part<'_> {
    fn deref_mut(&mut self) -> &mut Ui {
        &mut self.child
    }
}

impl Drop for Part<'_> {
    fn drop(&mut self) {
        let (parent, size) = (&mut *self.parent, self.child.min_size());
        let room = vec2(parent.available_width(), size.y);
        let above = parent.clip_rect().top();
        // One that is empty has no gap below it either.
        let gap = parent.spacing().item_spacing.y;
        let all = |height: f32| if height > 0. { height + gap } else { 0. };
        parent.data_mut(|data| {
            data.insert_temp(self.id, room);
            // What grew inside of it is in this.
            if let Some(was) = self.was
                && self.top - self.grown + was <= above
            {
                data.insert_temp(grown(), self.grown + all(size.y) - all(was));
            }
        });
        leave(parent, size);
    }
}

/// Whether a turn that is folded leaves this part of its answer out, by its number in Find: all
/// but its last words, in the piece `ends`, and the last ones before each message of the user's
/// and each time a hook sent it back to work.
pub(super) fn hides(pieces: &[Piece], ends: usize, part: usize) -> bool {
    let index = part / 2;
    let steered = |piece: &Piece| piece.steer.is_some();
    // It can have done more between the two.
    let next = pieces.get(index + 1).filter(|next| next.answer.is_empty());
    let stays = index >= ends || steered(&pieces[index]) || next.is_some_and(steered);
    part % 2 == 1 && !(stays || pieces[index].sent_back)
}

/// What the reader does while a frame is drawn.
#[derive(Clone, Copy)]
pub(super) struct Reader {
    /// Nothing is selected, marked, looked for or pressed, and the keyboard is not in the turns.
    calm: bool,
    /// The view follows the end of the chat.
    follows: bool,
    /// How far it is scrolled.
    offset: f32,
}

impl Reader {
    /// `field` is the message box. The view is `busy` while it is led somewhere or marks a message.
    pub fn new(ui: &Ui, field: Id, busy: bool, follows: bool, offset: f32) -> Self {
        let away = ui.memory(|m| m.focused()).is_some_and(|id| id != field);
        let selected = LabelSelectionState::load(ui.ctx()).has_selection();
        let pressed = ui.input(|i| i.pointer.any_down());
        let calm = !(busy || away || selected || pressed || egui::Popup::is_any_open(ui.ctx()));
        Self {
            calm,
            follows,
            offset,
        }
    }
}

/// Where the parts of an open turn were that fold, from the turn's top.
#[derive(Clone, Copy)]
pub(super) struct Stood {
    /// From below its first line to above its last words.
    pub folds: Rangef,
    /// Below the steps after its last words, if it did more after them.
    pub more: Option<f32>,
}

/// The turns that were at work on the screen. They are open, and stay so once they are over until
/// they can fold unnoticed.
#[derive(Default)]
pub(super) struct Order {
    /// With where their parts stood since they are over.
    seen: HashMap<u64, Option<Stood>>,
    /// Where the parts ended of the turn that folds in this frame.
    end: Option<f32>,
}

impl Order {
    /// Whether the turn stands open by itself. `newer`: the reader has gone on to another one.
    pub fn open(
        &mut self,
        ui: &Ui,
        t: &Turn,
        top: f32,
        reader: Reader,
        newer: bool,
        geometry: &mut Geometry,
    ) -> bool {
        self.end = None;
        if is_active(t) {
            self.seen.insert(t.number, None);
            return true;
        }
        let Some(stood) = self.seen.get(&t.number) else {
            return false;
        };
        // Where its parts stand once it is over is known after one more frame.
        let Some(Stood { folds, more }) = *stood else {
            return true;
        };
        let end = more.unwrap_or(folds.max);
        let above = top - geometry.grown + end <= ui.clip_rect().top();
        // The last words stay where they are, if there is enough to show above them.
        let room = more.is_none() && reader.offset >= folds.span();
        let unseen = above || reader.follows && (room || newer);
        let closes = end - folds.min < 1. || reader.calm && unseen;
        if closes {
            self.seen.remove(&t.number);
            self.end = Some(end);
            geometry.folds = true;
        }
        !closes
    }

    pub fn close(&mut self, turn: u64) {
        self.seen.remove(&turn);
    }

    /// Takes in where the parts of a turn that is over stand. If it folds in this frame, tells how
    /// far that moves what is below them.
    pub fn stood(&mut self, ui: &Ui, t: &Turn, stood: Stood) -> Option<f32> {
        if let Some(seen) = self.seen.get_mut(&t.number).filter(|_| !is_active(t))
            && seen.replace(stood).is_none()
        {
            ui.ctx().request_repaint();
        }
        let now = stood.more.unwrap_or(stood.folds.max);
        self.end.take().map(|end| now - end)
    }
}

#[cfg(test)]
mod tests;
