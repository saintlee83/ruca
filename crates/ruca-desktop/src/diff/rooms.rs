//! Room under a line of the patch, for what the page around it draws there: the review
//! threads of a pull request.
use super::{DiffView, Position, pictures::Pictures, projection::Shown};
use eframe::egui::Rect;
use std::sync::Arc;

/// What is to stand below a line, by the number the page knows it by.
#[derive(Clone)]
pub(crate) struct Card {
    pub key: u64,
    /// The line it belongs to. Below the header without one, or if the patch does not have it.
    pub under: Option<Position>,
    /// Its texts, one after the other, as Find searches them.
    pub(super) said: Arc<[String]>,
    /// As it was last drawn.
    pub(super) drawn: Option<f32>,
}

impl Card {
    pub fn new(key: u64, under: Option<Position>) -> Self {
        Self {
            key,
            under,
            said: Arc::default(),
            drawn: None,
        }
    }

    pub fn saying(mut self, said: impl Iterator<Item = String>) -> Self {
        self.said = said.collect();
        self
    }

    /// Its height, or a guess before it was drawn.
    pub(super) fn height(&self) -> f32 {
        self.drawn.unwrap_or(120.0)
    }
}

pub(super) struct Room {
    pub card: Card,
    /// The line of the patch above it.
    pub line: usize,
    /// Whether that is the line it belongs to.
    pub placed: bool,
    /// Where it was drawn in this frame.
    pub band: Option<Rect>,
}

/// The height of a row that is no line of text.
pub(super) fn space(shown: &Shown, rooms: &[Room], pictures: &Pictures, at: usize) -> Option<f32> {
    match shown.room(at) {
        Some(room) => Some(rooms[room].card.height()),
        None => pictures.height(shown.raw.get(at)),
    }
}

impl DiffView {
    /// Makes room for these, whose heights change with what is in them.
    pub(super) fn set_rooms(&mut self, cards: &[Card]) {
        let asked = |card: &Card| (card.key, card.under);
        let before = self.rooms.iter().map(|room| asked(&room.card));
        if before.eq(cards.iter().map(asked)) {
            let mut moved = false;
            for (room, card) in self.rooms.iter_mut().zip(cards) {
                moved |= std::mem::replace(&mut room.card.drawn, card.drawn) != card.drawn;
            }
            if moved {
                self.galley = None;
                if let Some((_, left, right)) = &mut self.sides {
                    (*left, *right) = (None, None);
                }
            }
            return;
        }
        let places = self.picker.as_ref().map(|picker| picker.places());
        let place = |at| places.as_ref()?.get(&at).copied();
        self.rooms = (cards.iter())
            .map(|card| {
                let line = card.under.and_then(place);
                Room {
                    card: card.clone(),
                    line: line.unwrap_or(0),
                    placed: line.is_some(),
                    band: None,
                }
            })
            .collect();
        self.invalidate_layout();
    }

    /// How far down a card was laid out.
    pub(super) fn card_top(&self, key: u64) -> Option<f32> {
        let rooms = &self.shown.as_ref()?.rooms;
        let (at, _) = (rooms.iter()).find(|(_, room)| self.rooms[*room].card.key == key)?;
        self.top_of(*at)
    }

    /// Whether something stands between this line and the next.
    pub(super) fn has_room(&self, line: usize) -> bool {
        self.rooms.iter().any(|room| room.line == line)
    }
}
