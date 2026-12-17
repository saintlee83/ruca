//! Draft images own bounded byte snapshots. Saved images are fetched from
//! their own conversation only when a tile or its viewer is visible.

mod data;
mod mark;
mod viewer;

use super::{Job, Store, Uuid, controls, theme};
use crate::icons::Icon;
pub(super) use data::File;
use eframe::egui::{self, Color32, Context, TextureHandle, Ui, Vec2, vec2};
use mark::Note;
use std::{collections::HashMap, io, path::PathBuf};
use viewer::{Gallery, Viewer};

pub(super) use data::deliver;
pub(super) const MAX: usize = 4;
#[cfg(target_os = "macos")]
pub(super) const TYPES: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff", "heic", "heif"];
#[cfg(not(target_os = "macos"))]
pub(super) const TYPES: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff"];

enum Load<T> {
    Reading(Job<T>),
    Ready(T),
    Failed(String),
}

impl<T: Send + 'static> Load<T> {
    fn poll(&mut self) {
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
}

impl Ready {
    fn new(ctx: &Context, file: File) -> io::Result<Self> {
        let (size, thumb) = file.preview(ctx)?;
        Ok(Self { file, size, thumb })
    }
}

struct Draft {
    data: Load<Ready>,
    notes: Vec<Note>,
}

struct Cached {
    frame: u64,
    data: Load<Ready>,
}

#[derive(Default)]
pub(super) struct Pictures {
    draft: Vec<Draft>,
    parked: HashMap<Option<Uuid>, Vec<Draft>>,
    saved: HashMap<(Uuid, Uuid), Cached>,
    viewer: Option<Viewer>,
}

impl Pictures {
    pub fn switch(&mut self, old: Option<Uuid>, new: Option<Uuid>) {
        self.viewer = None;
        self.saved.clear();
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
                return Err(io::Error::other(
                    "A message can include at most four images.",
                ));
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
                data: Load::Reading(job),
                notes: Vec::new(),
            });
        }
        Ok(())
    }

    pub fn has_notes(&self) -> bool {
        self.draft.iter().any(|p| !p.notes.is_empty())
    }
    pub fn is_empty(&self) -> bool {
        self.draft.is_empty()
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

    pub fn begin(&mut self, ui: &mut Ui, sessions: &Store, can_copy: bool) -> bool {
        let frame = ui.ctx().cumulative_frame_nr();
        for picked in &mut self.draft {
            picked.data.poll();
        }
        self.saved.retain(|_, cached| {
            cached.data.poll();
            matches!(cached.data, Load::Reading(_)) || frame.saturating_sub(cached.frame) <= 1
        });
        let Some(mut viewer) = self.viewer.take() else {
            return false;
        };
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
            Gallery::Saved {
                chat,
                ids,
                existing,
            } => {
                let id = ids[viewer.index];
                let existing = *existing;
                let available = can_copy && self.room();
                let data = self.saved_image(ui.ctx(), sessions, *chat, id);
                let closed = viewer.show(ui, data, count, None, 0, available);
                if available
                    && viewer.copy
                    && let Load::Ready(ready) = data
                {
                    let mut picked = ready.clone();
                    picked.file.existing = existing;
                    copy = Some(picked);
                }
                closed
            }
        };
        if let Some(picked) = copy {
            viewer = Viewer::new(Gallery::Draft, self.draft.len());
            self.draft.push(Draft {
                data: Load::Ready(picked),
                notes: Vec::new(),
            });
            ui.ctx().request_repaint();
        }
        if !closed {
            self.viewer = Some(viewer);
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
                let (name, _, bytes) =
                    sessions
                        .chats()?
                        .attachment_preview(chat, id, data::BYTES)?;
                Ready::new(
                    &draw,
                    File {
                        name,
                        existing: 0,
                        bytes: bytes.into(),
                    },
                )
            }));
            Cached { frame, data }
        });
        cached.frame = frame;
        &cached.data
    }

    pub fn saved_row(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        chat: Option<Uuid>,
        ids: &[Uuid],
        prompt: &str,
        size: f32,
    ) {
        let Some(chat) = chat.filter(|_| !ids.is_empty()) else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            for (index, &id) in ids.iter().enumerate() {
                let (rect, response) = tile(ui, size, &format!("Open image {}", index + 1));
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
                    egui::Spinner::new().paint_at(ui, rect.shrink(12.0));
                    continue;
                }
                let photo = self.saved_image(ui.ctx(), sessions, chat, id);
                paint_tile(ui, rect, &response, photo, index + 1, 0);
                if response.clicked() {
                    self.viewer = Some(Viewer::new(
                        Gallery::Saved {
                            chat,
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
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Unavailable",
                theme::sans(10.0),
                p.destructive,
            );
            response.clone().on_hover_text(why);
        }
        Load::Reading(_) => egui::Spinner::new().paint_at(ui, rect.shrink(16.0)),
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
