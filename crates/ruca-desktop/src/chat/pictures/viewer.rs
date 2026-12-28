use super::{
    Job, Load, Ready, Uuid, controls,
    mark::{Mark, Note},
    out, theme,
};
use crate::icons::Icon;
use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rect, TextureHandle, Ui, Vec2, vec2};

pub(super) enum Origin {
    Queue,
    Message(Uuid),
    Inventory,
}

pub(super) enum Gallery {
    Draft,
    Transcript {
        slides: Vec<super::media::Slide>,
        across: bool,
    },
    Saved {
        chat: Uuid,
        origin: Origin,
        ids: Vec<Uuid>,
        existing: usize,
    },
}

struct Editor {
    editing: Option<usize>,
    note: Note,
    focus: bool,
}

pub(super) struct Viewer {
    pub gallery: Gallery,
    pub index: usize,
    pub pending_index: Option<usize>,
    pub copy: bool,
    full: Option<Load<TextureHandle>>,
    zoom: f32,
    pan: Vec2,
    annotate: bool,
    drag: Option<Pos2>,
    edit: Option<Editor>,
}

impl Viewer {
    pub fn new(gallery: Gallery, index: usize) -> Self {
        Self {
            gallery,
            index,
            pending_index: None,
            copy: false,
            full: None,
            zoom: 1.0,
            pan: Vec2::ZERO,
            annotate: false,
            drag: None,
            edit: None,
        }
    }

    pub fn count(&self, draft: usize) -> usize {
        match &self.gallery {
            Gallery::Draft => draft,
            Gallery::Transcript { slides, .. } => slides.len(),
            Gallery::Saved { ids, .. } => ids.len(),
        }
    }

    fn can_step(&self, count: usize, forward: bool) -> bool {
        let from = self.pending_index.unwrap_or(self.index);
        !matches!(self.gallery, Gallery::Transcript { across: true, .. })
            || if forward { from + 1 < count } else { from > 0 }
    }

    /// Do not abandon a decoder and spawn another on every key repeat.
    /// Keep only the final requested position until the current job settles.
    fn select(&mut self, count: usize, direction: Option<bool>, loading: bool) -> bool {
        let mut target = self.pending_index.unwrap_or(self.index);
        if let Some(forward) = direction
            && self.can_step(count, forward)
        {
            target = if forward {
                (target + 1) % count
            } else {
                (target + count - 1) % count
            };
        }
        self.pending_index = None;
        if target == self.index {
            return false;
        }
        if loading && matches!(self.gallery, Gallery::Transcript { .. }) {
            self.pending_index = Some(target);
            return false;
        }
        self.index = target;
        self.full = None;
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.annotate = false;
        self.drag = None;
        self.edit = None;
        true
    }

    pub fn show(
        &mut self,
        host: &Ui,
        photo: &Load<Ready>,
        count: usize,
        mut notes: Option<&mut Vec<Note>>,
        after: usize,
        can_copy: bool,
    ) -> bool {
        let ctx = host.ctx();
        let theme = theme::palette(ctx);
        let editing = self.edit.is_some();
        // The keys go to the picture's menu while that is open.
        let menu = egui::Popup::is_any_open(ctx);
        let escape = !menu && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let mut close = false;
        let mut navigate = None;
        if !editing && !menu && count > 1 {
            navigate = ctx.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    Some(false)
                } else if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    Some(true)
                } else {
                    None
                }
            });
        }
        let room = ctx.screen_rect().size();
        let dialog = egui::Modal::new(host.id().with("chat-picture"))
            .frame(controls::dialog_frame(ctx).inner_margin(14))
            .show(ctx, |ui| {
                ui.set_width((room.x - 54.0).clamp(220.0, 1100.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                controls::strip(ui, 28.0, 0.0, |ui| {
                    let title = match photo {
                        Load::Ready(p) => format!(
                            "{}   ·   {} × {}   ·   {} KiB",
                            p.file.name,
                            p.size[0],
                            p.size[1],
                            p.file.bytes.len().div_ceil(1024)
                        ),
                        Load::Reading(_) => "Loading image…".into(),
                        Load::Failed(_) => "Image unavailable".into(),
                    };
                    ui.label(
                        egui::RichText::new(format!("Image {} of {count}", self.index + 1))
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled_ui(!editing, |ui| {
                            close = controls::small_icon_button_tip(
                                ui,
                                Icon::Close,
                                "Close preview",
                                "Close preview (Esc)",
                            )
                            .clicked();
                            if count > 1 {
                                for (forward, icon, label) in [
                                    (true, Icon::ArrowRight, "Next image"),
                                    (false, Icon::ArrowLeft, "Previous image"),
                                ] {
                                    let step = ui
                                        .add_enabled_ui(self.can_step(count, forward), |ui| {
                                            controls::small_icon_button(ui, icon, label)
                                        });
                                    if step.inner.clicked() {
                                        navigate = Some(forward);
                                    }
                                }
                            }
                        });
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(&title).weak()).truncate())
                                .on_hover_text(&title);
                        });
                    });
                });
                let ready = matches!(photo, Load::Ready(_));
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(ready, |ui| {
                        if controls::small_icon_button(ui, Icon::Minus, "Zoom out").clicked() {
                            self.zoom = (self.zoom / 1.25).max(1.0);
                        }
                        if controls::small_icon_button(ui, Icon::Plus, "Zoom in").clicked() {
                            self.zoom = (self.zoom * 1.25).min(8.0);
                        }
                        if controls::ghost_button(ui, true, "Fit").clicked() {
                            self.zoom = 1.0;
                            self.pan = Vec2::ZERO;
                        }
                        ui.label(
                            egui::RichText::new(format!("{:.0}%", self.zoom * 100.0))
                                .small()
                                .weak(),
                        );
                        out::buttons(ui, photo);
                    });
                    if notes.is_none() && can_copy {
                        ui.separator();
                        let settled = ready && self.pending_index.is_none() && navigate.is_none();
                        self.copy =
                            controls::ghost_button(ui, settled, "Add copy to draft").clicked();
                    }
                    if notes.is_some() {
                        ui.separator();
                        if controls::ghost_button(
                            ui,
                            ready && !editing,
                            if self.annotate { "Pan" } else { "Annotate" },
                        )
                        .clicked()
                        {
                            self.annotate = !self.annotate;
                        }
                        ui.label(
                            egui::RichText::new(if self.annotate {
                                "Click to pin or drag a box."
                            } else {
                                "Zoom in to pan."
                            })
                            .small()
                            .weak(),
                        );
                    }
                });
                let has_notes = notes.as_deref().is_some_and(|ns| !ns.is_empty());
                let reserved = if editing {
                    210.0
                } else if has_notes {
                    140.0
                } else {
                    112.0
                };
                let height = (room.y - reserved - 44.0).clamp(80.0, 700.0);
                let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), height),
                    egui::Sense::click_and_drag(),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Image, true, "Image preview")
                });
                out::held(&response, photo);
                ui.painter().rect_filled(rect, 7.0, theme.wash(0.045));
                match photo {
                    Load::Failed(error) => {
                        let (text, gone) = super::failure(error);
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            text,
                            theme::sans(13.0),
                            match gone {
                                true => theme.muted_foreground,
                                false => theme.destructive,
                            },
                        );
                    }
                    Load::Reading(_) => crate::motion::Spinner::new()
                        .paint_at(ui, Rect::from_center_size(rect.center(), Vec2::splat(32.0))),
                    Load::Ready(p) => {
                        if self.full.is_none() && self.pending_index.is_none() && navigate.is_none()
                        {
                            let file = p.file.clone();
                            let draw = ctx.clone();
                            self.full =
                                Some(Load::Reading(Job::start(ctx, move || file.full(&draw))));
                        }
                        if let Some(full) = &mut self.full {
                            full.poll();
                        }
                        let texture = match &self.full {
                            Some(Load::Ready(texture)) => texture.clone(),
                            _ => p.thumb.clone(),
                        };
                        let all = notes.as_deref().map_or(&[][..], Vec::as_slice);
                        self.canvas(ui, &response, &texture, all, after);
                        if let Some(Load::Failed(why)) = &self.full {
                            ui.colored_label(theme.destructive, why);
                        }
                    }
                }
                if let Some(notes) = notes.as_mut() {
                    self.notes(ui, notes, after);
                }
            });
        if editing {
            if escape {
                self.edit = None;
            }
            return false;
        }
        let loading =
            matches!(photo, Load::Reading(_)) || matches!(self.full, Some(Load::Reading(_)));
        if self.select(count, navigate, loading) {
            ctx.request_repaint();
        }
        close || escape || (self.edit.is_none() && dialog.should_close())
    }

    fn canvas(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        texture: &TextureHandle,
        notes: &[Note],
        after: usize,
    ) {
        let rect = response.rect;
        let painter = ui.painter_at(rect);
        let size = texture.size_vec2();
        let scaled = size * (rect.size() / size).min_elem() * self.zoom;
        if !self.annotate && response.dragged() {
            self.pan += response.drag_delta();
        }
        let limit = ((scaled - rect.size()) * 0.5).max(Vec2::ZERO);
        self.pan = self.pan.clamp(-limit, limit);
        let image = Rect::from_center_size(rect.center() + self.pan, scaled);
        painter.image(
            texture.id(),
            image,
            Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0)),
            Color32::WHITE,
        );
        for (n, note) in notes.iter().enumerate() {
            if self.edit.as_ref().and_then(|e| e.editing) != Some(n) {
                note.mark.paint(&painter, image, after + n + 1);
            }
        }
        if let Some(edit) = &self.edit {
            edit.note.mark.paint(
                &painter,
                image,
                after + edit.editing.unwrap_or(notes.len()) + 1,
            );
            return;
        }
        if response.hovered() && (self.annotate || self.zoom > 1.0) {
            ui.ctx().set_cursor_icon(if self.annotate {
                egui::CursorIcon::Crosshair
            } else {
                egui::CursorIcon::Grab
            });
        }
        if !self.annotate {
            return;
        }
        let relative = |p: Pos2| ((p - image.min) / image.size()).to_pos2();
        if response.drag_started() {
            self.drag = ui
                .input(|i| i.pointer.press_origin())
                .filter(|p| image.contains(*p))
                .map(relative);
        }
        if let Some(point) = response.interact_pointer_pos() {
            let here = relative(point);
            let mark = if response.clicked() && image.contains(point) {
                Some(Mark::from_drag(here, here))
            } else if response.drag_stopped() {
                self.drag.take().map(|from| Mark::from_drag(from, here))
            } else {
                if let Some(start) = self.drag {
                    Mark::from_drag(start, here).paint(&painter, image, after + notes.len() + 1);
                }
                None
            };
            if let Some(mark) = mark {
                self.edit = Some(Editor {
                    editing: None,
                    note: Note {
                        mark,
                        text: String::new(),
                    },
                    focus: true,
                });
            }
        }
    }

    fn notes(&mut self, ui: &mut Ui, notes: &mut Vec<Note>, after: usize) {
        if let Some(edit) = &mut self.edit {
            let number = after + edit.editing.unwrap_or(notes.len()) + 1;
            let mut done = false;
            ui.horizontal(|ui| {
                ui.strong(format!("Note {number}"));
                ui.label(
                    egui::RichText::new(format!("{} / 2000", edit.note.text.chars().count()))
                        .weak()
                        .small(),
                );
            });
            let field = ui.add(
                egui::TextEdit::singleline(&mut edit.note.text)
                    .id_salt(("picture-note", number))
                    .hint_text("Describe this part of the image")
                    .char_limit(2000)
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut edit.focus) {
                field.request_focus();
            }
            ui.horizontal(|ui| {
                let clean = super::super::hidden::strip(&edit.note.text, None, None).0;
                let words = clean.trim();
                if controls::primary_button(ui, !words.is_empty(), "Save note").clicked() {
                    let note = Note {
                        mark: edit.note.mark,
                        text: words.to_owned(),
                    };
                    if let Some(at) = edit.editing {
                        notes[at] = note;
                    } else {
                        notes.push(note);
                    }
                    done = true;
                }
                if controls::ghost_button(ui, true, "Cancel note").clicked() {
                    done = true;
                }
                if let Some(at) = edit.editing
                    && controls::ghost_button(ui, true, "Delete note").clicked()
                {
                    notes.remove(at);
                    done = true;
                }
            });
            if done {
                self.edit = None;
            }
        } else if !notes.is_empty() {
            egui::ScrollArea::horizontal()
                .max_height(32.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (i, note) in notes.iter().enumerate() {
                            let label = format!("Note {}", after + i + 1);
                            let text = note.text.chars().take(38).collect::<String>();
                            let button = ui.button(format!("{label} · {text}"));
                            button.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    format!("Edit {label}"),
                                )
                            });
                            if button.on_hover_text(&note.text).clicked() {
                                self.edit = Some(Editor {
                                    editing: Some(i),
                                    note: note.clone(),
                                    focus: true,
                                });
                            }
                        }
                    });
                });
        }
    }
}

#[test]
fn repeated_steps_wait_for_the_current_decode_and_keep_only_the_requested_destination() {
    let mut viewer = Viewer::new(
        Gallery::Transcript {
            slides: vec![],
            across: true,
        },
        0,
    );
    for _ in 0..100 {
        assert!(!viewer.select(4, Some(true), true));
    }
    assert_eq!(viewer.index, 0);
    assert_eq!(viewer.pending_index, Some(3));
    assert!(!viewer.select(4, Some(false), true));
    assert!(viewer.select(4, None, false));
    assert_eq!(viewer.index, 2);
    assert_eq!(viewer.pending_index, None);
    assert!(!viewer.select(4, None, false));
    // A queued image already has a verified thumbnail. Its existing
    // message-local controls switch immediately, even during full decode.
    let mut queued = Viewer::new(
        Gallery::Saved {
            chat: Uuid::new_v4(),
            origin: Origin::Queue,
            ids: vec![Uuid::new_v4(), Uuid::new_v4()],
            existing: 0,
        },
        1,
    );
    assert!(queued.select(2, Some(false), true));
    assert_eq!(queued.index, 0);
    assert_eq!(queued.pending_index, None);
    let mut draft = Viewer::new(Gallery::Draft, 1);
    assert!(draft.select(2, Some(true), true));
    assert_eq!(draft.index, 0);
}
