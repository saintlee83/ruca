//! The pictures of a message that is not sent, as its draft keeps them.

use super::{Draft, File, Job, Load, Note, Pictures, Ready, Uuid, mark::Mark};
use crate::chat::drafts::{About, Piece};
use eframe::egui::{Context, pos2};

impl Draft {
    /// None while it is read for the first time, and for one that could not be.
    fn piece(&self) -> Option<Piece> {
        let Load::Ready(Ready { file, .. }) = &self.data else {
            return self.kept.clone();
        };
        let notes = self.notes.iter().map(|note| {
            let Mark { start, end } = note.mark;
            ([start.x, start.y, end.x, end.y], note.text.clone())
        });
        let about = About::Picture {
            name: file.name.clone(),
            existing: file.existing,
            notes: notes.collect(),
        };
        Some(about.piece(self.id, Some(file.bytes.clone())))
    }

    fn back(ctx: &Context, piece: &Piece) -> Option<Self> {
        let (
            About::Picture {
                name,
                existing,
                notes,
            },
            Some(bytes),
        ) = (piece.read()?, piece.bytes.clone())
        else {
            return None;
        };
        let draw = ctx.clone();
        let file = File {
            name,
            bytes,
            existing,
        };
        let notes = notes
            .into_iter()
            .map(|([left, top, right, bottom], text)| Note {
                mark: Mark::from_drag(pos2(left, top), pos2(right, bottom)),
                text,
            });
        Some(Self {
            id: piece.id,
            kept: Some(piece.clone()),
            paste: None,
            data: Load::Reading(Job::start(ctx, move || Ready::new(&draw, file))),
            notes: notes.collect(),
        })
    }
}

impl Pictures {
    fn of(&self, chat: Option<Uuid>, here: bool) -> &[Draft] {
        if here {
            return &self.draft;
        }
        self.parked.get(&chat).map_or(&[], Vec::as_slice)
    }

    pub fn pieces(&self, chat: Option<Uuid>, here: bool) -> Vec<Piece> {
        let of = self.of(chat, here).iter();
        of.filter_map(Draft::piece).collect()
    }

    /// Whether all that could be read is among [`Pictures::pieces`].
    pub fn read(&self, chat: Option<Uuid>, here: bool) -> bool {
        let mut of = self.of(chat, here).iter();
        of.all(|one| one.kept.is_some() || !matches!(one.data, Load::Reading(_)))
    }

    /// The chats that are not on screen and have some.
    pub fn elsewhere(&self) -> impl Iterator<Item = Option<Uuid>> {
        self.parked.keys().copied()
    }

    /// Those of a draft that comes back, before the others if they stay.
    pub fn restore(&mut self, ctx: &Context, pieces: &[Piece], others: bool) {
        let mut was = std::mem::take(&mut self.draft);
        for piece in pieces {
            let same = |one: &Draft| one.piece().is_some_and(|known| known.is(piece));
            self.draft.extend(match was.iter().position(same) {
                Some(at) => Some(was.remove(at)),
                None => Draft::back(ctx, piece),
            });
        }
        if others {
            self.draft.append(&mut was);
        }
    }
}
