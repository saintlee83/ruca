//! Attachment state is local to this chat pane. A gallery captures the
//! visible message order, not the contents of the whole conversation.

pub(in crate::chat) mod local;
pub(in crate::chat) mod text;

use super::{Gallery, Job, Load, Pictures, Ready, Viewer, controls, data, egui, out, theme, tile};
use crate::{icons::Icon, image_decode::Revision, terminal::LinkWorkspace, toast};
use egui::{Context, Id, TextureHandle, Ui};
use local::Kind;
use ruca_sessions::{
    Store, Uuid,
    chat::{Turn, attachments::Attachment, steps::Step},
};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy)]
pub(in crate::chat) struct Scope<'a> {
    pub owner: Uuid,
    pub sessions: &'a Store,
    pub files: Option<LinkWorkspace<'a>>,
}

#[derive(Clone)]
pub(super) enum Asset {
    Stored {
        id: Uuid,
        existing: usize,
    },
    Local {
        path: PathBuf,
        revision: Arc<Revision>,
    },
}

#[derive(Clone)]
pub(super) struct Slide {
    message: (Uuid, bool),
    pub opener: Id,
    pub asset: Asset,
}

fn mentioned(
    ui: &Ui,
    scope: Option<Scope<'_>>,
    turns: &[Turn],
    message: (Uuid, bool),
    path: &Path,
) -> bool {
    let Some(files) = scope.and_then(|scope| scope.files) else {
        return false;
    };
    let Some(turn) = turns.iter().find(|t| t.session == message.0) else {
        return false;
    };
    let named = |body: &str| {
        local::references(ui, body)
            .iter()
            .any(|name| local::shown(ui.ctx(), files.path, name).as_deref() == Some(path))
    };
    if message.1 {
        named(&turn.answer)
            || super::viewed(super::every(&turn.steps))
                .iter()
                .any(|name| local::shown(ui.ctx(), files.path, name).as_deref() == Some(path))
    } else {
        crate::chat::steers::said(turn).any(named)
    }
}

impl Slide {
    pub fn present(&self, ui: &Ui, scope: Option<Scope<'_>>, turns: &[Turn]) -> bool {
        match &self.asset {
            Asset::Stored { id, .. } => turns.iter().any(|t| {
                t.session == self.message.0 && super::images(t).any(|ids| ids.contains(id))
            }),
            Asset::Local { path, .. } => mentioned(ui, scope, turns, self.message, path),
        }
    }
}

struct Thumbnail {
    revision: Arc<Revision>,
    texture: TextureHandle,
}
struct CachedThumb {
    frame: u64,
    thumb: Load<Thumbnail>,
}

#[derive(Default)]
pub(super) struct Media {
    frame: Option<u64>,
    owner: Option<Uuid>,
    local: HashMap<PathBuf, CachedThumb>,
    visible: Vec<Slide>,
    clicked: Option<Id>,
    opener: Option<Id>,
    restore: Option<(Id, u64)>,
    inventory: Option<Load<Vec<Attachment>>>,
    text: Option<text::Preview>,
    selected: Option<(Id, Load<Ready>)>,
    checked: Option<Uuid>,
    withdrawn: bool,
}

fn changed() -> io::Error {
    io::Error::other("The image changed. Open its thumbnail again.")
}

fn image(root: &cap_std::fs::Dir, path: &Path, revision: &Revision) -> io::Result<data::File> {
    let bytes = local::read(root, path, data::BYTES as usize)?;
    if bytes.len() > data::BYTES as usize {
        return Err(io::Error::other("This image exceeds 8 MiB."));
    }
    if Revision::read(root, path).as_ref() != Some(revision) {
        return Err(changed());
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(data::File::saved(name, bytes))
}

impl Media {
    pub fn enter(&mut self, ctx: &Context, owner: Option<Uuid>) -> bool {
        let frame = ctx.cumulative_frame_nr();
        let reset = self.owner != owner
            || self
                .frame
                .is_some_and(|last| frame > last.saturating_add(1));
        if reset {
            *self = Self::default();
        }
        if std::mem::take(&mut self.withdrawn) {
            toast::info(
                ctx,
                "Preview closed because the attachment is no longer available.",
            );
        }
        self.frame = Some(frame);
        self.owner = owner;
        self.local.retain(|_, entry| {
            entry.thumb.poll();
            matches!(entry.thumb, Load::Reading(_)) || frame.saturating_sub(entry.frame) <= 1
        });
        self.visible.clear();
        self.clicked = None;
        reset
    }

    pub fn remember(
        &mut self,
        message: (Uuid, bool),
        id: Uuid,
        existing: usize,
        response: &egui::Response,
    ) {
        self.visible.push(Slide {
            message,
            opener: response.id,
            asset: Asset::Stored { id, existing },
        });
        if response.clicked() {
            self.clicked = Some(response.id);
        }
    }

    pub fn opening(&mut self, id: Id) {
        self.opener = Some(id);
        self.selected = None;
        self.checked = None;
    }

    pub fn closed(&mut self) {
        self.restore = self.opener.take().zip(self.frame);
        self.selected = None;
        self.checked = None;
    }

    pub fn copied(&mut self) {
        self.checked = None;
        self.selected = None;
    }

    pub fn review(&mut self, id: Uuid) -> bool {
        self.selected = None;
        self.checked.replace(id) != Some(id)
    }

    pub fn local_view(
        &mut self,
        ctx: &Context,
        scope: Scope<'_>,
        opener: Id,
        path: &Path,
        revision: &Arc<Revision>,
    ) -> Option<&Load<Ready>> {
        let files = scope.files?;
        self.checked = None;
        if Revision::outdated(ctx, files, path, Some(revision)).unwrap_or(true) {
            self.local.remove(path);
            return None;
        }
        if self.selected.as_ref().is_none_or(|(id, _)| *id != opener) {
            let (draw, root, path, stamp) = (
                ctx.clone(),
                local::root(Some(files)),
                path.to_owned(),
                revision.clone(),
            );
            let job = Job::start(ctx, move || {
                Ready::new(&draw, image(&root?, &path, &stamp)?)
            });
            self.selected = Some((opener, Load::Reading(job)));
        }
        let current = &mut self.selected.as_mut()?.1;
        current.poll();
        Some(current)
    }

    pub fn show_text(
        &mut self,
        ui: &Ui,
        scope: Option<Scope<'_>>,
        turns: &[Turn],
        documents: Option<&mut crate::chat::documents::Documents>,
    ) -> bool {
        let Some(mut text) = self.text.take() else {
            return false;
        };
        if let text::Source::Local { message, path } = &text.source
            && !mentioned(ui, scope, turns, *message, path)
        {
            self.closed();
            return false;
        }
        if text.show(ui, scope, documents) {
            self.closed();
        } else {
            self.text = Some(text);
        }
        true
    }

    fn local_image(&mut self, ui: &mut Ui, scope: Scope<'_>, message: (Uuid, bool), path: PathBuf) {
        let label = format!("Open image {}", path.display());
        let (rect, response) = tile(ui, 88., &label);
        if !ui.is_rect_visible(rect) {
            return;
        }
        let frame = ui.ctx().cumulative_frame_nr();
        if !self.local.contains_key(&path) {
            if self.local.len() >= 32 {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Preview limit",
                    theme::sans(12.),
                    ui.visuals().weak_text_color(),
                );
                return;
            }
            if self
                .local
                .values()
                .filter(|p| matches!(p.thumb, Load::Reading(_)))
                .count()
                >= 2
            {
                crate::motion::Spinner::new().paint_at(ui, rect.shrink(24.));
                return;
            }
            let (draw, root, name) = (ui.ctx().clone(), local::root(scope.files), path.clone());
            let job = Job::start(ui.ctx(), move || {
                let root = root?;
                let revision = Arc::new(Revision::read(&root, &name).ok_or_else(changed)?);
                let file = image(&root, &name, &revision)?;
                let (_, texture) = file.preview(&draw)?;
                Ok(Thumbnail { revision, texture })
            });
            self.local.insert(
                path.clone(),
                CachedThumb {
                    frame,
                    thumb: Load::Reading(job),
                },
            );
        }
        let cached = self.local.get_mut(&path).unwrap();
        cached.frame = frame;
        ui.painter()
            .rect_filled(rect, 6., ui.visuals().code_bg_color);
        match &cached.thumb {
            Load::Reading(_) => crate::motion::Spinner::new().paint_at(ui, rect.shrink(24.)),
            Load::Failed(why) => {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Unavailable",
                    theme::sans(12.),
                    ui.visuals().error_fg_color,
                );
                if response.clicked() {
                    self.local.remove(&path);
                    ui.ctx().request_repaint();
                } else {
                    response.on_hover_text(why);
                }
            }
            Load::Ready(photo) => {
                let size = photo.texture.size_vec2();
                let target = egui::Rect::from_center_size(
                    rect.center(),
                    size * (rect.size() / size).min_elem(),
                );
                ui.painter_at(rect).image(
                    photo.texture.id(),
                    target,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
                if response.clicked() {
                    self.clicked = Some(response.id);
                }
                let opener = response.id;
                out::menu(&response, || {
                    let root = local::root(scope.files);
                    let (path, revision) = (path.clone(), photo.revision.clone());
                    move || image(&root?, &path, &revision)
                });
                response.on_hover_text(path.display().to_string());
                self.visible.push(Slide {
                    message,
                    opener,
                    asset: Asset::Local {
                        path,
                        revision: photo.revision.clone(),
                    },
                });
            }
        }
    }
}

impl Pictures {
    /// A hidden pane keeps the user's active draft and annotation editor,
    /// but should not retain decoded previews or background readers.
    pub fn release_hidden(&mut self, frame: u64) {
        if self.media.frame.is_some_and(|last| last < frame) {
            self.media = Default::default();
            self.saved.clear();
            self.viewer = self
                .viewer
                .take()
                .filter(|v| matches!(v.gallery, Gallery::Draft));
        }
    }

    /// Recheck only the item being inspected during the normal chat
    /// refresh. A deleted attachment must not remain available to copy.
    pub fn check_open_attachment(&mut self, chats: &ruca_sessions::chat::Chats, owner: Uuid) {
        let active = match self.media.text.as_ref().map(|p| &p.source) {
            Some(text::Source::Saved { id, .. } | text::Source::Copy { id, .. }) => Some(*id),
            _ => self.media.checked,
        };
        let Some(id) = active else {
            return;
        };
        let current = self.media.owner == Some(owner)
            && chats
                .read_attachment(owner, id, 0, 1)
                .is_ok_and(|(item, _)| {
                    if let Some(Load::Ready(photo)) =
                        self.saved.get(&(owner, id)).map(|cached| &cached.data)
                    {
                        return item.name == photo.file.name
                            && item.size == photo.file.bytes.len() as u64
                            && item.sha256 == photo.stored_sha;
                    }
                    true
                });
        if !current {
            self.saved.remove(&(owner, id));
            self.viewer = None;
            self.media.text = None;
            self.media.closed();
            self.media.withdrawn = true;
        }
    }

    pub(in crate::chat) fn open_copy(&self) -> Option<(Uuid, Uuid)> {
        match &self.media.text.as_ref()?.source {
            text::Source::Copy { owner, id, .. } => Some((*owner, *id)),
            _ => None,
        }
    }

    pub(in crate::chat) fn withdraw_copy(&mut self, copy: (Uuid, Uuid)) {
        if self.open_copy() == Some(copy) {
            self.media.text = None;
            self.media.closed();
            self.media.withdrawn = true;
        }
    }

    pub(in crate::chat) fn preview_copy(
        &mut self,
        ctx: &Context,
        opener: Id,
        scope: Scope<'_>,
        file: &ruca_sessions::chat::files::Attached,
    ) {
        self.media.opening(opener);
        self.media.text = Some(text::Preview::new(
            ctx,
            scope,
            text::Source::Copy {
                owner: scope.owner,
                id: file.id,
                name: file.name.clone(),
            },
        ));
        ctx.request_repaint();
    }

    pub fn attachment_button(&mut self, ui: &mut Ui, scope: Option<Scope<'_>>) {
        let Some(scope) = scope else {
            return;
        };
        let trigger = controls::small_icon_button(ui, Icon::named("Paperclip"), "Chat attachments");
        let mut selected = None;
        let shown = egui::Popup::menu(&trigger).show(|ui| {
            ui.set_width(300.);
            let files = self.media.inventory.get_or_insert_with(|| {
                let (store, owner) = (scope.sessions.clone(), scope.owner);
                Load::Reading(Job::start(ui.ctx(), move || {
                    let mut items = store.chats()?.attachments(owner)?;
                    items.retain(|a| a.ready && a.received == a.size);
                    Ok(items)
                }))
            });
            files.poll();
            match files {
                Load::Reading(_) => {
                    crate::motion::spinner(ui);
                }
                Load::Failed(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                }
                Load::Ready(items) if items.is_empty() => {
                    ui.label("No attachments in this chat");
                }
                Load::Ready(items) => {
                    ui.label(egui::RichText::new("Attachments in this chat").strong());
                    // This popup may have been measured with only a spinner.
                    // Give all short lists enough room for their last row.
                    let height =
                        ((28. + ui.spacing().item_spacing.y) * items.len() as f32).min(324.);
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(height)
                        .max_height(height)
                        .show_rows(ui, 28., items.len(), |ui, rows| {
                            for item in &items[rows] {
                                let picture =
                                    matches!(local::kind(Path::new(&item.name)), Some(Kind::Image));
                                let icon = if picture {
                                    Icon::named("FileImage")
                                } else {
                                    Icon::FileText
                                };
                                let button =
                                    controls::menu_row(ui, icon, item.name.clone()).truncate();
                                if ui
                                    .add_sized([ui.available_width(), 28.], button)
                                    .on_hover_text(format!("{} · {} bytes", item.name, item.size))
                                    .clicked()
                                {
                                    selected = Some((item.id, item.name.clone(), picture));
                                    ui.close();
                                }
                            }
                        });
                }
            }
        });
        if shown.is_none() || selected.is_some() {
            self.media.inventory = None;
        }
        if let Some((id, name, picture)) = selected {
            self.media.opening(trigger.id);
            if picture {
                self.viewer = Some(Viewer::new(
                    Gallery::Saved {
                        chat: scope.owner,
                        origin: super::Origin::Inventory,
                        ids: vec![id],
                        existing: 0,
                    },
                    0,
                ));
            } else {
                self.media.text = Some(text::Preview::new(
                    ui.ctx(),
                    scope,
                    text::Source::Saved { id, name },
                ));
            }
            ui.ctx().request_repaint();
        }
    }

    /// The pictures the agent opened in these steps, as they are in the workspace now. One
    /// elsewhere is only named by its step.
    pub fn viewed(
        &mut self,
        ui: &mut Ui,
        scope: Option<Scope<'_>>,
        // The turn, and the place of the first step in it.
        (turn, at): (Uuid, usize),
        steps: &[Step],
    ) {
        let Some((scope, files)) = scope.and_then(|scope| Some((scope, scope.files?))) else {
            return;
        };
        let paths: Vec<_> = super::viewed(steps)
            .into_iter()
            .filter_map(|name| local::shown(ui.ctx(), files.path, name))
            .collect();
        if paths.is_empty() {
            return;
        }
        ui.push_id(("viewed", turn, at), |ui| {
            ui.horizontal_wrapped(|ui| {
                for path in paths {
                    self.media.local_image(ui, scope, (turn, true), path);
                }
            })
        });
    }

    pub fn references(
        &mut self,
        ui: &mut Ui,
        scope: Option<Scope<'_>>,
        turn: Uuid,
        answer: bool,
        body: &str,
    ) {
        let Some(scope) = scope else {
            return;
        };
        let Some(files) = scope.files else {
            return;
        };
        if !body.contains('@') {
            return;
        }
        let references = local::references(ui, body);
        if references.is_empty() {
            return;
        }
        let ctx = ui.ctx().clone();
        let mut paths = references
            .iter()
            .filter_map(|name| local::shown(&ctx, files.path, name))
            .peekable();
        if paths.peek().is_none() {
            return;
        }
        ui.push_id(("chat-files", turn, answer), |ui| {
            ui.horizontal_wrapped(|ui| {
                for path in paths {
                    match local::kind(&path) {
                        Some(Kind::Image) => {
                            self.media.local_image(ui, scope, (turn, answer), path)
                        }
                        Some(Kind::Text) => {
                            let title = format!("Preview {}", path.display());
                            let button = controls::menu_row(ui, Icon::FileText, title).truncate();
                            let response = ui.add(button).on_hover_text(path.display().to_string());
                            if response.clicked() {
                                self.media.opening(response.id);
                                self.media.text = Some(text::Preview::new(
                                    ui.ctx(),
                                    scope,
                                    text::Source::Local {
                                        path,
                                        message: (turn, answer),
                                    },
                                ));
                                ui.ctx().request_repaint();
                            }
                        }
                        None => {}
                    }
                }
            })
        });
    }

    /// Only the actual pass contributes. Find's offscreen measurement never
    /// adds controls. A single sent message keeps its own cyclic viewer.
    pub fn finish(&mut self, ui: &Ui) {
        // The dialog still owns this pass. Restore only after its layer
        // has gone away, and never wait through an unrelated modal.
        if let Some((id, closed_at)) = self.media.restore.take() {
            let frame = ui.ctx().cumulative_frame_nr();
            if frame == closed_at || ui.memory(|m| m.top_modal_layer().is_some()) {
                if frame <= closed_at.saturating_add(1) {
                    self.media.restore = Some((id, closed_at));
                    ui.ctx().request_repaint();
                }
            } else if ui.ctx().read_response(id).is_some_and(|r| r.enabled()) {
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
        let Some(open) = self.media.clicked.take() else {
            return;
        };
        let slides = std::mem::take(&mut self.media.visible);
        let Some(index) = slides.iter().position(|s| s.opener == open) else {
            return;
        };
        let across = slides.iter().any(|s| s.message != slides[index].message);
        if across
            || slides
                .iter()
                .any(|s| matches!(s.asset, Asset::Local { .. }))
        {
            self.viewer = Some(Viewer::new(Gallery::Transcript { slides, across }, index));
            self.media.opening(open);
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn changed(&mut self, ctx: &Context) {
        self.media.closed();
        toast::info(
            ctx,
            "Preview closed because an image changed. Open a thumbnail to refresh.",
        );
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
