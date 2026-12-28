//! The files and pasted texts of a message that is not sent, as its draft keeps them. Of a file of
//! the disk that is its path, and how it is to be sent, which holds only while the file is as it
//! was.

use super::{
    Bucket, Destination, Documents, Job, Permission, Pick, Uuid,
    source::{self, Source},
};
use crate::{
    chat::drafts::{About, Piece, Way},
    image_decode::Revision,
};
use eframe::egui::{Context, Id};
use std::{path::Path, sync::Arc};

const UNREAD: &str = "A file of this draft could not be attached again. Choose it again.";

/// How the file is sent, and what it was then. Another version of Ruca can write the second
/// otherwise: the user then chooses again.
pub(super) type Chosen = (Way, String);

fn chosen(permission: &Permission) -> Chosen {
    let (way, stamp) = match permission {
        Permission::Reference { stamp, .. } => (Way::Reference, Some(stamp)),
        Permission::Contents { stamp, .. } => (Way::Contents, stamp.as_ref()),
        Permission::Copy { stamp, .. } => (Way::Copy, stamp.as_ref()),
    };
    let stamp = stamp.map(|stamp: &Arc<Revision>| format!("{stamp:?}"));
    (way, stamp.unwrap_or_default())
}

impl Pick {
    /// None while a paste is read.
    fn piece(&self, folder: &Path) -> Option<Piece> {
        let (about, bytes) = match &self.source {
            Source::Pasted { text, .. } => {
                self.approved.as_ref()?;
                let file = !self.is_text();
                (About::Pasted { file }, Some(text.clone().into()))
            }
            Source::Kept { name, bytes, .. } => {
                (About::Kept { name: name.clone() }, Some(bytes.clone()))
            }
            Source::Workspace(path) | Source::External(path) => {
                let way = self.approved.as_ref().map(chosen);
                let path = folder.join(path).to_str()?.to_owned();
                let way = way.or_else(|| self.again.clone());
                (About::File { path, way }, None)
            }
            Source::Stored { chat, id, name } => {
                let (chat, id, name) = (*chat, *id, name.clone());
                (About::Stored { chat, id, name }, None)
            }
        };
        Some(about.piece(self.id, bytes))
    }

    /// None for what is not a file, and an error for one that cannot be read.
    fn back(piece: &Piece, workspace: &Path) -> Option<Result<Self, ()>> {
        if piece.sets_up() {
            return None;
        }
        let id = piece.id;
        let (source, approved, again) = match (piece.read(), piece.bytes.clone()) {
            (Some(About::Picture { .. }), _) => return None,
            (Some(About::Pasted { file }), Some(bytes)) => {
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    return Some(Err(()));
                };
                let (size, text) = (text.len() as u64, Arc::<str>::from(text));
                let source = Source::Pasted {
                    id,
                    text: text.clone(),
                };
                let approved = match file {
                    true => Permission::Copy { size, stamp: None },
                    false => Permission::Contents { text, stamp: None },
                };
                (source, Some(approved), None)
            }
            (Some(About::Kept { name }), Some(bytes)) => {
                let size = bytes.len() as u64;
                let source = Source::Kept { id, name, bytes };
                (source, Some(Permission::Copy { size, stamp: None }), None)
            }
            (Some(About::File { path, way }), _) => {
                let path = Path::new(&path);
                let path = path.strip_prefix(workspace).unwrap_or(path);
                match Source::chosen(workspace, path.to_owned()) {
                    Ok(source) => (source, None, way),
                    Err(_) => return Some(Err(())),
                }
            }
            (Some(About::Stored { chat, id, name }), _) => {
                let again = Some((Way::Contents, String::new()));
                (Source::Stored { chat, id, name }, None, again)
            }
            _ => return Some(Err(())),
        };
        Some(Ok(Self {
            id,
            source,
            approved,
            checking: None,
            again,
        }))
    }
}

impl Documents {
    fn of(&self, chat: Option<Uuid>, here: bool) -> Option<&Bucket> {
        match here {
            true => Some(&self.active),
            false => self.parked.get(&chat),
        }
    }

    pub fn pieces(&self, chat: Option<Uuid>, here: bool) -> Vec<Piece> {
        let of = self.of(chat, here).into_iter();
        of.flat_map(|of| of.items.iter().filter_map(|item| item.piece(&of.folder)))
            .collect()
    }

    /// Whether all is among [`Documents::pieces`].
    pub fn read(&self, chat: Option<Uuid>, here: bool) -> bool {
        let of = self.of(chat, here).into_iter();
        of.flat_map(|of| &of.items)
            .all(|item| item.piece(Path::new("")).is_some())
    }

    /// The chats that are not on screen and have some.
    pub fn elsewhere(&self) -> impl Iterator<Item = Option<Uuid>> {
        self.parked.keys().copied()
    }

    /// Those of a draft that comes back, before the others if they stay.
    pub fn restore(&mut self, workspace: &Path, pieces: &[Piece], others: bool) {
        let mut was = std::mem::take(&mut self.active.items);
        let folder = self.active.folder.clone();
        for piece in pieces {
            let same = |one: &Pick| one.piece(&folder).is_some_and(|known| known.is(piece));
            if let Some(at) = was.iter().position(same) {
                self.active.items.push(was.remove(at));
                continue;
            }
            match Pick::back(piece, workspace) {
                Some(Ok(pick)) => self.active.items.push(pick),
                Some(Err(())) => self.notice = Some(UNREAD.into()),
                None => {}
            }
        }
        if others {
            self.active.items.append(&mut was);
        }
    }

    /// What came back is for this destination from the start.
    pub fn moves_to(&mut self, owner: Id) {
        self.active.owner = Some(owner);
    }

    /// Chooses the way of each file that came back once more, as the user did, if it is still the
    /// same file.
    pub(super) fn choose_again(&mut self, ctx: &Context, to: Option<Destination<'_>>) {
        let Some(to) = to else { return };
        for item in &mut self.active.items {
            if item.approved.is_some() || item.checking.is_some() {
                continue;
            }
            // Without its folder it waits.
            let (Some(again), Ok(root)) = (item.again.clone(), item.source.root(to)) else {
                continue;
            };
            let (source, sessions, chat) = (item.source.clone(), to.sessions.clone(), to.chat);
            item.checking = Some(Job::start(ctx, move || {
                let chats = sessions.chats()?;
                let agreed = match again.0 {
                    Way::Reference => source.reference(&root.ok_or_else(source::refused)?)?,
                    Way::Copy => source.copy(root.as_ref(), chats.attachment_room()?)?,
                    Way::Contents => {
                        let review = source.review(&chats, chat, root.as_ref())?;
                        if !review.text.includable {
                            return Err(source::changed());
                        }
                        source.approve(&review.text.body, review.stamp)?
                    }
                };
                if chosen(&agreed) != again {
                    return Err(source::changed());
                }
                Ok((source, agreed, None))
            }));
        }
    }
}
