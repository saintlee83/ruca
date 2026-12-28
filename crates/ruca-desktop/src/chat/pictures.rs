//! Draft images own bounded byte snapshots. Saved images are fetched from
//! their own conversation only when a tile or its viewer is visible.

mod data;
mod kept;
mod mark;
pub(super) mod media;
pub(crate) mod out;
mod paste;
pub(super) use media::Scope;
pub(super) use paste::{pasted, reader};
mod viewer;

use super::{Job, Store, Uuid, controls, theme};
use crate::icons::Icon;
pub(super) use data::File;
use eframe::egui::{self, Color32, Context, TextureHandle, Ui, Vec2, vec2};
pub(super) use mark::Note;
use ruca_sessions::chat::{Chats, attachments, steps::Step};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
};
use viewer::{Gallery, Origin, Viewer};

pub(super) use data::{BYTES, alone, attach, deliver, prepare, without_notes};
pub(super) const MAX: usize = attachments::MAX_IMAGES;

pub(super) fn too_many() -> io::Error {
    io::Error::other(format!("A message can include at most {MAX} images."))
}

/// A picture from the clipboard as a PNG or JPEG, with a name for it.
pub(crate) fn pasted_picture(bytes: Vec<u8>) -> io::Result<(String, Vec<u8>)> {
    let file = File::clipboard(bytes)?;
    Ok((file.name, file.bytes.to_vec()))
}

/// A picture of one of the [`TYPES`] as a PNG or JPEG, with a name for it.
#[cfg(target_os = "macos")]
pub(crate) fn picked_picture(path: &std::path::Path) -> io::Result<(String, Vec<u8>)> {
    let file = File::pick(path)?;
    Ok((file.name, file.bytes.to_vec()))
}
#[cfg(target_os = "macos")]
pub(super) const TYPES: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff", "heic", "heif"];
#[cfg(not(target_os = "macos"))]
pub(super) const TYPES: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff"];

pub(super) enum Load<T> {
    Reading(Job<T>),
    Ready(T),
    Failed(String),
}

impl<T: Send + 'static> Load<T> {
    pub fn poll(&mut self) {
        if let Self::Reading(job) = self
            && let Some(value) = job.poll()
        {
            *self = match value {
                Ok(value) => Self::Ready(value),
                Err(e) => Self::Failed(e.to_string()),
            };
        }
    }
}

#[derive(Clone)]
struct Ready {
    file: File,
    size: [u32; 2],
    thumb: TextureHandle,
    stored_sha: Option<String>,
}

impl Ready {
    fn new(ctx: &Context, file: File) -> io::Result<Self> {
        let (size, thumb) = file.preview(ctx)?;
        Ok(Self {
            file,
            size,
            thumb,
            stored_sha: None,
        })
    }
}

/// A picture of a message that returns to the composer.
pub(super) struct Kept(Ready);

impl Kept {
    pub fn read(
        ctx: &Context,
        chats: &Chats,
        chat: Uuid,
        id: Uuid,
        prompt: &str,
    ) -> io::Result<Self> {
        let mut ready = stored(ctx, chats, chat, id)?;
        ready.file.inherit_legacy_number(data::last_note(prompt));
        Ok(Self(ready))
    }
}

fn stored(ctx: &Context, chats: &Chats, chat: Uuid, id: Uuid) -> io::Result<Ready> {
    let (item, bytes) = chats.verified_attachment(chat, id, data::BYTES)?;
    let mut ready = Ready::new(ctx, File::saved(item.name, bytes))?;
    ready.stored_sha = item.sha256;
    Ok(ready)
}

/// Why a picture cannot be shown, and whether it is only that it is not stored any more. Turns that
/// were read before that still have it, such as those that somebody scrolled back to.
fn failure(why: &str) -> (&str, bool) {
    match why == attachments::UNKNOWN {
        true => ("This image was deleted.", true),
        false => (why, false),
    }
}

struct Draft {
    id: Uuid,
    /// What its draft had of it, for as long as it is not read.
    kept: Option<super::drafts::Piece>,
    paste: Option<paste::Reservation>,
    data: Load<Ready>,
    notes: Vec<Note>,
}

struct Cached {
    frame: u64,
    data: Load<Ready>,
}

#[derive(Default)]
pub(super) struct Pictures {
    blank: Option<Uuid>,
    draft: Vec<Draft>,
    parked: HashMap<Option<Uuid>, Vec<Draft>>,
    saved: HashMap<(Uuid, Uuid), Cached>,
    /// Files of answers that have the name of a picture and could not be shown as one.
    no_pictures: HashSet<Uuid>,
    viewer: Option<Viewer>,
    media: media::Media,
}

/// The pictures the agent made in these steps.
fn made(steps: &[Step]) -> Vec<Uuid> {
    steps.iter().filter_map(|step| step.image).collect()
}

/// These steps and those of the subagents among them.
fn every(steps: &[Step]) -> Vec<&Step> {
    let mut all = vec![];
    for step in steps {
        all.push(step);
        if let Some(agent) = &step.agent {
            all.extend(every(&agent.steps));
        }
    }
    all
}

/// The rows of kept pictures that can stand below one step.
fn rows(step: &Step) -> [Vec<Uuid>; 2] {
    [step.returned.clone(), step.image.into_iter().collect()]
}

/// The pictures the agent opened in these steps, each once, as far as it could.
fn viewed<'a>(steps: impl IntoIterator<Item = &'a Step>) -> Vec<&'a str> {
    let mut paths = vec![];
    for step in steps {
        if let Some(path) = step.viewed.as_deref()
            && step.ended_ms.is_some()
            && !step.failed
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
}

/// The pictures of each message the user wrote in the turn, and of what the agent did between them.
fn images(turn: &ruca_sessions::chat::Turn) -> impl Iterator<Item = Vec<Uuid>> {
    let steers = turn.steps.iter().filter_map(|step| step.steer.as_ref());
    let pieces = super::steers::pieces(&turn.steps, &turn.answer).into_iter();
    std::iter::once(turn.image_attachments.clone())
        .chain(steers.map(|steer| steer.images.clone()))
        .chain(pieces.map(|piece| made(&turn.steps[piece.steps])))
        .chain(every(&turn.steps).into_iter().flat_map(rows))
}

impl Pictures {
    pub fn switch(&mut self, old: Option<Uuid>, new: Option<Uuid>) {
        self.viewer = None;
        self.media = Default::default();
        self.saved.clear();
        self.no_pictures.clear();
        let picks = std::mem::take(&mut self.draft);
        if !picks.is_empty() {
            self.parked.insert(old, picks);
        }
        self.draft = self.parked.remove(&new).unwrap_or_default();
    }

    pub fn sent(&mut self, conversation: Option<Uuid>, here: bool) {
        if here {
            self.draft.clear();
            if self
                .viewer
                .as_ref()
                .is_some_and(|v| matches!(v.gallery, Gallery::Draft))
            {
                self.viewer = None;
            }
        } else {
            self.parked.remove(&conversation);
        }
    }

    pub fn pick(
        &mut self,
        ctx: &Context,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> io::Result<()> {
        for path in paths {
            if self.draft.len() >= MAX {
                return Err(too_many());
            }
            let draw = ctx.clone();
            let job = Job::start(ctx, move || {
                File::pick(&path)
                    .and_then(|file| Ready::new(&draw, file))
                    .map_err(|e| {
                        let display = path.file_name().unwrap_or_default().to_string_lossy();
                        io::Error::other(format!("{display}: {e}"))
                    })
            });
            self.draft.push(Draft {
                id: Uuid::new_v4(),
                kept: None,
                paste: None,
                data: Load::Reading(job),
                notes: Vec::new(),
            });
        }
        Ok(())
    }

    pub fn give_back(&mut self, chat: Option<Uuid>, here: bool, pictures: Vec<Kept>) {
        let draft = if here {
            &mut self.draft
        } else if pictures.is_empty() {
            return;
        } else {
            self.parked.entry(chat).or_default()
        };
        draft.extend(pictures.into_iter().map(|picture| Draft {
            id: Uuid::new_v4(),
            kept: None,
            paste: None,
            data: Load::Ready(picture.0),
            notes: Vec::new(),
        }));
    }

    /// Those chosen for another message come along, however many, also while they are still read.
    pub fn append(&mut self, mut other: Self) {
        for paste in other
            .draft
            .iter_mut()
            .filter_map(|pick| pick.paste.as_mut())
        {
            paste.owner = None;
        }
        self.draft.append(&mut other.draft);
    }

    /// Takes out pictures that `give_back` put in, by their SHA-256, but none the user marked since.
    pub fn take_back(&mut self, chat: Option<Uuid>, here: bool, given: &[String]) {
        let from = if here {
            Some(&mut self.draft)
        } else {
            self.parked.get_mut(&chat)
        };
        let Some(from) = from else { return };
        let was = from.len();
        for sha in given {
            let same = |photo: &Draft| {
                let kept = |ready: &Ready| ready.stored_sha.as_ref() == Some(sha);
                photo.notes.is_empty() && matches!(&photo.data, Load::Ready(ready) if kept(ready))
            };
            if let Some(at) = from.iter().position(same) {
                from.remove(at);
            }
        }
        let viewed = self.viewer.as_ref().map(|viewer| &viewer.gallery);
        if from.len() < was && here && matches!(viewed, Some(Gallery::Draft)) {
            self.viewer = None;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.draft.is_empty()
    }
    pub fn count(&self) -> usize {
        self.draft.len()
    }
    pub fn room(&self) -> bool {
        self.draft.len() < MAX
    }
    pub fn ready(&self) -> bool {
        self.draft.iter().all(|d| matches!(d.data, Load::Ready(_)))
    }
    pub fn snapshot(&self) -> io::Result<Vec<(File, Vec<Note>)>> {
        self.draft
            .iter()
            .map(|photo| match &photo.data {
                Load::Ready(data) => Ok((data.file.clone(), photo.notes.clone())),
                Load::Reading(_) => Err(io::Error::other("Wait for the image to finish loading.")),
                Load::Failed(why) => Err(io::Error::other(why.clone())),
            })
            .collect()
    }

    pub fn begin(
        &mut self,
        ui: &mut Ui,
        scope: Option<Scope<'_>>,
        turns: &[ruca_sessions::chat::Turn],
        can_copy: bool,
        documents: Option<&mut super::documents::Documents>,
    ) -> bool {
        if self.media.enter(ui.ctx(), scope.map(|s| s.owner)) {
            self.saved.clear();
            self.viewer = self
                .viewer
                .take()
                .filter(|v| matches!(v.gallery, Gallery::Draft));
        }
        let frame = ui.ctx().cumulative_frame_nr();
        self.poll_images();
        self.saved.retain(|_, cached| {
            cached.data.poll();
            matches!(cached.data, Load::Reading(_)) || frame.saturating_sub(cached.frame) <= 1
        });
        if self
            .media
            .show_text(ui, scope, turns, documents.filter(|_| can_copy))
        {
            return true;
        }
        let Some(mut viewer) = self.viewer.take() else {
            return false;
        };
        if let Gallery::Saved {
            origin: Origin::Message(session),
            ids,
            ..
        } = &viewer.gallery
            && !turns
                .iter()
                .any(|t| t.session == *session && images(t).any(|shown| shown == *ids))
        {
            self.changed(ui.ctx());
            return false;
        }
        if let Gallery::Transcript { slides, .. } = &mut viewer.gallery {
            let selected = slides.get(viewer.index).map(|s| s.opener);
            let previous = slides.len();
            slides.retain(|s| s.present(ui, scope, turns));
            if slides.len() != previous {
                viewer.pending_index = None;
            }
            let Some(index) = slides.iter().position(|s| Some(s.opener) == selected) else {
                self.changed(ui.ctx());
                return false;
            };
            viewer.index = index;
        }
        let count = viewer.count(self.draft.len());
        if viewer.index >= count {
            return false;
        }
        let mut copy = None;
        let closed = match &viewer.gallery {
            Gallery::Draft => {
                let initial = self
                    .draft
                    .iter()
                    .filter_map(|d| match &d.data {
                        Load::Ready(p) => Some(p.file.existing),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0);
                let after = initial
                    + self.draft[..viewer.index]
                        .iter()
                        .map(|d| d.notes.len())
                        .sum::<usize>();
                let selected = &mut self.draft[viewer.index];
                viewer.show(
                    ui,
                    &selected.data,
                    count,
                    Some(&mut selected.notes),
                    after,
                    false,
                )
            }
            Gallery::Saved { .. } | Gallery::Transcript { .. } => {
                let Some(scope) = scope else {
                    return false;
                };
                let (chat, opener, asset) = match &viewer.gallery {
                    Gallery::Saved {
                        chat,
                        ids,
                        existing,
                        ..
                    } => (
                        *chat,
                        egui::Id::NULL,
                        media::Asset::Stored {
                            id: ids[viewer.index],
                            existing: *existing,
                        },
                    ),
                    Gallery::Transcript { slides, .. } => {
                        let slide = &slides[viewer.index];
                        (scope.owner, slide.opener, slide.asset.clone())
                    }
                    Gallery::Draft => return false,
                };
                let available = can_copy && self.room();
                let (data, existing) = match asset {
                    media::Asset::Stored { id, existing } => {
                        // A thumbnail can outlive a concurrent removal. Read the
                        // verified stored bytes again when selection changes.
                        // Queue references pin the attachment until it leaves
                        // the queue, so reuse its already verified snapshot.
                        if self.media.review(id)
                            && !matches!(
                                viewer.gallery,
                                Gallery::Saved {
                                    origin: Origin::Queue,
                                    ..
                                }
                            )
                        {
                            self.saved.remove(&(chat, id));
                        }
                        (
                            self.saved_image(ui.ctx(), scope.sessions, chat, id),
                            existing,
                        )
                    }
                    media::Asset::Local { path, revision } => {
                        let Some(photo) =
                            self.media
                                .local_view(ui.ctx(), scope, opener, &path, &revision)
                        else {
                            self.changed(ui.ctx());
                            return false;
                        };
                        (photo, 0)
                    }
                };
                // Both stored and workspace previews accept a wider set of
                // image formats than the provider-facing turn API does.
                let available = available
                    && matches!(data,Load::Ready(photo) if matches!(
                    image::guess_format(&photo.file.bytes),
                    Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg)));
                let closed = viewer.show(ui, data, count, None, 0, available);
                if available
                    && viewer.copy
                    && let Load::Ready(ready) = data
                {
                    let mut picked = ready.clone();
                    picked.file.inherit_legacy_number(existing);
                    copy = Some(picked);
                }
                closed
            }
        };
        if let Some(picked) = copy {
            // The draft owns a private copy and no longer follows its source.
            self.media.copied();
            viewer = Viewer::new(Gallery::Draft, self.draft.len());
            self.draft.push(Draft {
                id: Uuid::new_v4(),
                kept: None,
                paste: None,
                data: Load::Ready(picked),
                notes: Vec::new(),
            });
            ui.ctx().request_repaint();
        }
        if !closed {
            self.viewer = Some(viewer);
        } else {
            self.media.closed();
        }
        true
    }

    pub fn draft_row(&mut self, ui: &mut Ui, editable: bool) {
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            for (index, pick) in self.draft.iter().enumerate() {
                let name = format!("Preview image {}", index + 1);
                let (rect, response) = tile(ui, 54.0, &name);
                paint_tile(ui, rect, &response, &pick.data, index + 1, pick.notes.len());
                if response.clicked() && editable {
                    self.media.opening(response.id);
                    self.viewer = Some(Viewer::new(Gallery::Draft, index));
                    ui.ctx().request_repaint();
                }
                if editable
                    && controls::small_icon_button(ui, Icon::Close, "Remove the image").clicked()
                {
                    remove = Some(index);
                }
            }
        });
        if let Some(at) = remove {
            self.draft.remove(at);
        }
        if self
            .draft
            .iter()
            .any(|p| p.paste.is_some() && matches!(p.data, Load::Reading(_)))
        {
            ui.label(egui::RichText::new("Saving pasted image…").weak());
        }
        for pick in &self.draft {
            if let Load::Failed(reason) = &pick.data {
                ui.colored_label(theme::palette(ui.ctx()).destructive, reason);
            }
        }
    }

    fn saved_image(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        chat: Uuid,
        id: Uuid,
    ) -> &Load<Ready> {
        let frame = ctx.cumulative_frame_nr();
        let cached = self.saved.entry((chat, id)).or_insert_with(|| {
            let sessions = sessions.clone();
            let draw = ctx.clone();
            let data = Load::Reading(Job::start(ctx, move || {
                stored(&draw, &sessions.chats()?, chat, id)
            }));
            Cached { frame, data }
        });
        cached.frame = frame;
        &cached.data
    }

    /// The pictures the agent made in these steps of the turn.
    pub fn made(
        &mut self,
        ui: &mut Ui,
        scope: Option<Scope<'_>>,
        turn: &ruca_sessions::chat::Turn,
        steps: std::ops::Range<usize>,
    ) {
        if let Some(scope) = scope {
            let ids = made(&turn.steps[steps.clone()]);
            if ids.is_empty() {
                return;
            }
            ui.push_id(("made", turn.session, steps.start), |ui| {
                let turn = Some((turn.session, Some("generated image")));
                self.saved_row(ui, scope.sessions, Some(scope.owner), &ids, "", turn);
            });
        }
    }

    /// The pictures of one step, below it: what its tool gave back, and `inside` a subagent what
    /// that made or opened too. The turn's own of those stand below all its steps.
    pub fn of_step(
        &mut self,
        ui: &mut Ui,
        scope: Option<Scope<'_>>,
        turn: Uuid,
        step: &Step,
        inside: bool,
    ) {
        let Some(scope) = scope else {
            return;
        };
        let mut row = |ui: &mut Ui, ids: &[Uuid], kind| {
            let turn = Some((turn, Some(kind)));
            self.saved_row(ui, scope.sessions, Some(scope.owner), ids, "", turn);
        };
        row(ui, &step.returned, "tool image");
        if inside {
            row(ui, step.image.as_slice(), "generated image");
            self.viewed(ui, Some(scope), (turn, 0), std::slice::from_ref(step));
        }
    }

    /// Whether a file could not be shown as the picture that its name says it is.
    pub fn no_picture(&mut self, chat: Option<Uuid>, id: Uuid) -> bool {
        let tile = chat.and_then(|chat| self.saved.get(&(chat, id)));
        if tile.is_some_and(|tile| matches!(tile.data, Load::Failed(_))) {
            self.no_pictures.insert(id);
        }
        self.no_pictures.contains(&id)
    }

    pub fn saved_row(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        chat: Option<Uuid>,
        ids: &[Uuid],
        prompt: &str,
        // The turn, and what the pictures are called if it is the agent that shows them.
        turn: Option<(Uuid, Option<&str>)>,
    ) {
        let kind = turn.and_then(|turn| turn.1).unwrap_or("image");
        let turn = turn.map(|(turn, kind)| (turn, kind.is_some()));
        let size = if turn.is_some() { 88. } else { 40. };
        let Some(chat) = chat.filter(|_| !ids.is_empty()) else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            for (index, &id) in ids.iter().enumerate() {
                let (rect, response) = tile(ui, size, &format!("Open {kind} {}", index + 1));
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                // A long transcript may show several image rows at once.
                // Limit background reads instead of decoding an entire page in parallel.
                if !self.saved.contains_key(&(chat, id))
                    && self
                        .saved
                        .values()
                        .filter(|c| matches!(c.data, Load::Reading(_)))
                        .count()
                        >= 2
                {
                    crate::motion::Spinner::new().paint_at(ui, rect.shrink(12.0));
                    continue;
                }
                let photo = self.saved_image(ui.ctx(), sessions, chat, id);
                paint_tile(ui, rect, &response, photo, index + 1, 0);
                if let Some(turn) = turn
                    && matches!(photo, Load::Ready(_))
                {
                    self.media
                        .remember(turn, id, data::last_note(prompt), &response);
                }
                if response.clicked() {
                    self.media.opening(response.id);
                    self.viewer = Some(Viewer::new(
                        Gallery::Saved {
                            chat,
                            origin: turn.map_or(Origin::Queue, |turn| Origin::Message(turn.0)),
                            ids: ids.to_owned(),
                            existing: data::last_note(prompt),
                        },
                        index,
                    ));
                    ui.ctx().request_repaint();
                }
            }
        });
    }
}

fn tile(ui: &mut Ui, size: f32, label: &str) -> (egui::Rect, egui::Response) {
    let (rect, response) = ui.allocate_exact_size(vec2(size * 1.24, size), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    (rect, response.on_hover_cursor(egui::CursorIcon::ZoomIn))
}

fn paint_tile(
    ui: &Ui,
    rect: egui::Rect,
    response: &egui::Response,
    data: &Load<Ready>,
    number: usize,
    notes: usize,
) {
    out::held(response, data);
    let p = theme::palette(ui.ctx());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, p.wash(0.08));
    match data {
        Load::Ready(ready) => {
            let size = ready.thumb.size_vec2();
            let drawn =
                egui::Rect::from_center_size(rect.center(), size * (rect.size() / size).min_elem());
            painter.image(
                ready.thumb.id(),
                drawn,
                egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(1.0)),
                Color32::WHITE,
            );
            response.clone().on_hover_text(format!(
                "{} · {} × {}\nOpen preview",
                ready.file.name, ready.size[0], ready.size[1]
            ));
        }
        Load::Failed(why) => {
            let (why, gone) = failure(why);
            let (text, ink) = match gone {
                true => ("Deleted", p.muted_foreground),
                false => ("Unavailable", p.destructive),
            };
            let at = egui::Align2::CENTER_CENTER;
            painter.text(rect.center(), at, text, theme::sans(10.0), ink);
            response.clone().on_hover_text(why);
        }
        Load::Reading(_) => crate::motion::Spinner::new().paint_at(ui, rect.shrink(16.0)),
    }
    if matches!(data, Load::Ready(_)) {
        let width = if notes == 0 { 23.0 } else { 48.0 };
        let chip =
            egui::Rect::from_min_size(rect.left_bottom() + vec2(3.0, -18.0), vec2(width, 15.0));
        painter.rect_filled(chip, 5.0, Color32::from_black_alpha(190));
        let text = if notes == 0 {
            format!("#{number}")
        } else {
            format!("#{number} · {notes}✎")
        };
        painter.text(
            chip.center(),
            egui::Align2::CENTER_CENTER,
            text,
            theme::sans(10.5),
            Color32::WHITE,
        );
    }
    let edge = if response.hovered() { p.ring } else { p.border };
    painter.rect_stroke(rect, 6.0, (1.0, edge), egui::StrokeKind::Inside);
}

#[cfg(test)]
mod tests;
