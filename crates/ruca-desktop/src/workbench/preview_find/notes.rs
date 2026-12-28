//! Markdown annotations use a displayed excerpt and an original-file block.
//! The preview keeps its native links, clipboard and text selection handlers.
use super::{CommonMarkCache, Content, Id, Key, Modifiers, Page, Ui, egui, layout, markdown};
use crate::diff::{Note, NoteDraft};
use crate::workbench::markdown_notes;
use egui::{Event, Galley, PointerButton, Pos2, Rect, Vec2, pos2, vec2};
use markdown::review::{Block, Projection};
use std::sync::Arc;

struct Run {
    pos: Pos2,
    galley: Arc<Galley>,
    block: usize,
    from: usize,
}

#[derive(Clone, Copy)]
struct Point {
    block: usize,
    byte: usize,
    run: usize,
    cursor: egui::text::CCursor,
    top: f32,
}

impl Run {
    fn point(&self, cursor: egui::text::CCursor) -> Point {
        let byte = egui::text_selection::text_cursor_state::byte_index_from_char_index(
            self.galley.text(),
            cursor.index,
        );
        Point {
            block: self.block,
            byte: self.from + byte,
            run: self.from,
            cursor,
            top: self.pos.y + self.galley.pos_from_cursor(cursor).top(),
        }
    }
}

// Keep at most one measured preview. Unlike persistent UI data, the
// publisher lets go of its galleys after the first inactive frame.
type ActiveMap = egui::cache::FramePublisher<(), (Id, Option<Arc<Map>>)>;

struct Map {
    blocks: Vec<Block>,
    runs: Vec<Run>,
    controls: Vec<Rect>,
}

impl Map {
    fn measure(
        ui: &Ui,
        page: Page,
        cache: &mut CommonMarkCache,
        content: &Content<'_>,
        bounds: Rect,
    ) -> Option<Self> {
        let notes = page.id.with("notes");
        let (geometry, list) = layout::measure(ui, notes, cache, content, bounds, page);
        if ui.ctx().will_discard() {
            return None;
        }
        let origin = vec2(bounds.left(), geometry.body_top);
        let button = egui::TextStyle::Button.resolve(ui.style());
        let (_, body) = content.parsed.split(content.source);
        let open = markdown::page::open_sections(ui.ctx(), page.id);
        let open = |section, asked| page.unfold || open(section, asked);
        let Projection { blocks, labels } = Projection::new(body, content.parsed.first_line, open);
        let mut labels = labels.into_iter();
        let mut runs = vec![];
        let mut controls = vec![];
        for shape in list.all_entries() {
            let egui::Shape::Text(text) = &shape.shape else {
                continue;
            };
            let pos = text.pos - origin;
            if pos.y < 0. || text.galley.text().trim().is_empty() {
                continue;
            }
            if layout::decoration(&text.galley, &button) {
                controls.push(Rect::from_min_size(pos, text.galley.size()).expand(4.));
                continue;
            }
            let label = labels.next()?;
            if text.galley.text() != &blocks[label.block].text[label.bytes.clone()] {
                // Never resynchronize by finding the next identical word.
                return None;
            }
            if blocks[label.block].annotatable {
                runs.push(Run {
                    pos,
                    galley: text.galley.clone(),
                    block: label.block,
                    from: label.bytes.start,
                });
            }
        }
        labels.next().is_none().then_some(Self {
            blocks,
            runs,
            controls,
        })
    }

    fn hit(&self, ui: &Ui, origin: Vec2, pos: Pos2) -> Option<(&Run, egui::text::CCursor)> {
        let pos = pos - origin;
        if self.controls.iter().any(|r| r.contains(pos)) {
            return None;
        }
        let (run, cursor) = self.runs.iter().find_map(|run| {
            let at = pos - run.pos;
            run.galley
                .rows
                .iter()
                .any(|row| {
                    row.rect_without_leading_space()
                        .expand(1.)
                        .contains(at.to_pos2())
                })
                .then(|| (run, run.galley.cursor_from_pos(at)))
        })?;
        // A late image load or font change can move text between passes.
        // Require the live widget at this position to agree with the map.
        let layer = ui.layer_id();
        let visible = ui.ctx().graphics(|layers| {
            layers.get(layer).is_some_and(|list| {
                list.all_entries().any(|entry| {
                    let egui::Shape::Text(text) = &entry.shape else {
                        return false;
                    };
                    text.pos.distance_sq(run.pos + origin) <= 1.0
                        && text.galley.text() == run.galley.text()
                        && entry.clip_rect.expand(1.).contains(pos + origin)
                })
            })
        });
        visible.then_some((run, cursor))
    }

    fn point(&self, ui: &Ui, origin: Vec2, pos: Pos2) -> Option<Point> {
        self.hit(ui, origin, pos)
            .map(|(run, cursor)| run.point(cursor))
    }

    fn selection(&self, ui: &Ui, origin: Vec2, anchor: Point, end: Pos2) -> Option<Selection> {
        let (run, cursor) = self.hit(ui, origin, end)?;
        let focus = run.point(cursor);
        // Use egui's own word/line boundary rules for double/triple click.
        if let Some(id) = ui.ctx().interaction_snapshot(|s| s.clicked)
            && let Some(response) = ui.ctx().read_response(id)
            && (response.double_clicked() || response.triple_clicked())
        {
            let mut state = egui::text_selection::TextCursorState::default();
            state.pointer_interaction(ui, &response, cursor, &run.galley, false);
            let [first, last] = state.char_range()?.sorted_cursors();
            return Some(Selection {
                anchor: run.point(first),
                focus: run.point(last),
            });
        }
        Some(Selection { anchor, focus })
    }

    fn note(&self, path: &str, at: Point, selected: Option<Selection>) -> Option<Note> {
        let block = self.blocks.get(at.block)?;
        let mut quote = block.text.as_str();
        if let Some(Selection { anchor, focus }) = selected.filter(|s| s.anchor.block == at.block)
            && focus.block == at.block
        {
            quote = quote.get(anchor.byte.min(focus.byte)..anchor.byte.max(focus.byte))?;
        }
        markdown_notes::note(path, block.first, block.last, quote)
    }
}

#[derive(Clone, Copy)]
struct Selection {
    anchor: Point,
    focus: Point,
}

impl Selection {
    fn nonempty(&self) -> bool {
        self.anchor.block != self.focus.block || self.anchor.byte != self.focus.byte
    }

    fn keyboard(mut self, ui: &Ui, map: &Map) -> Option<Self> {
        // Use the same movement rules as egui. Its keyboard movements
        // operate on one widget. A cross-widget edit invalidates our quote.
        let os = ui.ctx().os();
        ui.input(|input| {
            for event in &input.events {
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = event
                else {
                    continue;
                };
                let movement = matches!(
                    key,
                    Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::End
                        | Key::Home
                ) || (*key == Key::A && modifiers.command);
                if !movement {
                    continue;
                }
                if self.anchor.block != self.focus.block || self.anchor.run != self.focus.run {
                    return None;
                }
                let run = map
                    .runs
                    .iter()
                    .find(|r| r.block == self.focus.block && r.from == self.focus.run)?;
                let mut range =
                    egui::text::CCursorRange::two(self.anchor.cursor, self.focus.cursor);
                if range.on_key_press(os, &run.galley, modifiers, *key) {
                    self.anchor = run.point(range.secondary);
                    self.focus = run.point(range.primary);
                }
            }
            Some(self)
        })
    }
}

#[derive(Default, Clone)]
struct State {
    document: Option<Id>,
    hover: Option<Point>,
    frame: u64,
    drag: Option<Point>,
    selected: Option<Selection>,
    draft: Option<NoteDraft>,
    /// The editor and its text, until when that waits to be measured after a letter was typed,
    /// and whether the pointer or a key was used over it since.
    text: Option<(Id, u64)>,
    until: f64,
    used: bool,
}

fn button(origin: Vec2, at: Point) -> Rect {
    Rect::from_min_size(pos2(origin.x - 22., origin.y + at.top), Vec2::splat(20.))
}

impl State {
    fn interact(
        &mut self,
        ui: &mut Ui,
        id: Id,
        shortcut: bool,
        path: &str,
        origin: Vec2,
        map: &Map,
    ) {
        let clip = ui.clip_rect();
        let inside = |pos| clip.contains(pos) && ui.ctx().layer_id_at(pos) == Some(ui.layer_id());
        let pointer = ui
            .input(|i| i.pointer.interact_pos())
            .filter(|&pos| inside(pos));
        self.selected = self
            .selected
            .filter(|s| clip.y_range().contains(button(origin, s.anchor).center().y));
        let selected = self.selected.filter(Selection::nonempty).map(|s| s.anchor);
        let on_button = selected
            .or(self.hover)
            .filter(|&point| pointer.is_some_and(|pos| button(origin, point).contains(pos)));
        // Preserve the hover control while crossing the margin between
        // the text and its button. Do not move it underneath a press.
        self.hover = on_button.or_else(|| {
            pointer.and_then(|pos| {
                map.point(ui, origin, pos).or_else(|| {
                    self.hover
                        .filter(|&at| button(origin, at).y_range().contains(pos.y))
                })
            })
        });
        let events = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|event| match event {
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers,
                    } => Some((*pos, *pressed, *modifiers)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        for (pos, pressed, modifiers) in events {
            if pressed {
                if on_button.is_some() {
                    continue;
                }
                self.drag = if inside(pos) && !modifiers.ctrl {
                    map.point(ui, origin, pos)
                } else {
                    None
                };
                if modifiers.shift
                    && self.drag.is_some()
                    && let Some(cursor) = self.selected
                {
                    self.drag = Some(cursor.anchor);
                }
                self.selected = None;
            } else if let Some(anchor) = self.drag.take()
                && inside(pos)
            {
                self.selected = map.selection(ui, origin, anchor, pos);
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.drag = None;
        }
        if self.drag.is_some() {
            return;
        }
        if let Some(selection) = self.selected
            && super::owns(ui.ctx(), id)
            && !ui.memory(|m| m.has_focus(super::field(id)))
        {
            self.selected = selection.keyboard(ui, map);
        }
        let selected = self.selected.filter(Selection::nonempty);
        let Some(at) = selected.map(|s| s.anchor).or(self.hover) else {
            return;
        };
        let rect = button(origin, at);
        let shortcut = shortcut && selected.is_some();
        let click = markdown_notes::plus(ui, rect, "Add note", Id::new((self.document, at.block)));
        if (shortcut || click)
            && let Some(note) = map.note(path, at, selected)
        {
            self.draft = Some(NoteDraft::new(clip.clamp(rect.right_bottom()), note));
        }
    }
}

impl Content<'_> {
    pub(super) fn annotate(
        &self,
        ui: &mut Ui,
        page: Page,
        shortcut: bool,
        cache: &mut CommonMarkCache,
        bounds: Rect,
        geometry: &markdown::Geometry,
    ) -> Option<Note> {
        let id = page.id;
        // Only one preview owns a user selection.
        let key = Id::new("focused-markdown-annotation");
        let frame = ui.ctx().cumulative_frame_nr();
        let mut state = ui
            .data_mut(|d| d.remove_temp::<State>(key))
            .unwrap_or_default();
        let path = self.path?;
        if geometry.hide_front || ui.memory(|m| m.top_modal_layer().is_some()) {
            return None;
        }
        let looks = self.parsed.stamp();
        // Not the pictures: one that changes must not end a note that is being written.
        let document = Id::new((id, path, looks.0, self.front));
        if state.document != Some(document) || frame.saturating_sub(state.frame) > 1 {
            let text = (id, looks.0);
            let typed = |last: (Id, u64)| last.0 == id && last != text;
            let typed = frame.saturating_sub(state.frame) <= 1 && state.text.is_some_and(typed);
            state = State {
                document: Some(document),
                text: Some(text),
                until: ui.input(|i| if typed { i.time + 0.3 } else { 0.0 }),
                ..Default::default()
            };
        }
        state.frame = frame;
        if state.draft.is_none() {
            if egui::Popup::is_any_open(ui.ctx())
                || ui.input(|i| !i.focused || i.key_pressed(Key::Escape))
            {
                return None;
            }
            if state.selected.is_none()
                && state.drag.is_none()
                && !ui.rect_contains_pointer(ui.clip_rect())
            {
                return None;
            }
            let stamp = Id::new((
                (document, looks),
                (page.unfold, markdown::page::sections_stamp(ui.ctx(), id)),
                bounds.width().to_bits(),
                ui.min_rect().height().round().to_bits(),
                ui.ctx().pixels_per_point().to_bits(),
            ));
            let cached = ui.memory_mut(|m| {
                m.caches
                    .cache::<ActiveMap>()
                    .get(&())
                    .filter(|(key, _)| *key == stamp)
                    .map(|(_, map)| map.clone())
            });
            state.used |= shortcut
                || ui.input(|i| {
                    let used = |e: &Event| {
                        matches!(e, Event::PointerMoved(_) | Event::PointerButton { .. })
                    };
                    i.events.iter().any(used)
                });
            // While something is typed beside a pointer that only rests over the preview, all of
            // the document is not measured after every letter.
            let wait = state.until - ui.input(|i| i.time);
            if cached.is_none() && !state.used && wait > 0.0 {
                ui.ctx().request_repaint_after_secs(wait as f32);
                state.hover = None;
                ui.data_mut(|d| d.insert_temp(key, state));
                return None;
            }
            let map = cached.unwrap_or_else(|| {
                state.hover = None;
                Map::measure(ui, page, cache, self, bounds).map(Arc::new)
            });
            if !ui.ctx().will_discard() {
                ui.memory_mut(|m| m.caches.cache::<ActiveMap>().set((), (stamp, map.clone())));
            }
            if let Some(map) = map {
                state.interact(
                    ui,
                    id,
                    shortcut,
                    path,
                    vec2(bounds.left(), geometry.body_top),
                    &map,
                );
            } else if shortcut && !ui.ctx().will_discard() {
                crate::toast::info(
                    ui.ctx(),
                    "Couldn’t match this selection to the Markdown source.",
                );
            }
        }
        if let Some(draft) = &mut state.draft {
            ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::A));
            let (open, save) = draft.show(ui);
            if save || !open {
                if save || ui.input(|i| i.key_pressed(Key::Escape)) {
                    ui.memory_mut(|m| m.request_focus(super::body(id)));
                }
                return state.draft.take().filter(|_| save).map(NoteDraft::finish);
            }
        }
        ui.data_mut(|d| d.insert_temp(key, state));
        None
    }
}

#[test]
fn preview_note_mismatches_do_not_shift_duplicate_labels_to_another_block() {
    use crate::document::Text;
    use markdown::parsed::Parsed;
    use std::path::Path;
    let ctx = egui::Context::default();
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut cache = CommonMarkCache::default();
            let source = Text::from("same\n\nsecond\n\nsame");
            for (index, text) in [
                source.clone(),
                "same\n\nsame".into(),
                "same\n\nsecond\n\nchanged".into(),
                "same\n\nsecond\n\nsame\n\nsame".into(),
            ]
            .iter()
            .enumerate()
            {
                let parsed = Parsed::new(text, Path::new("/w"), Path::new("notes.md"), 1);
                let content = Content {
                    parsed: &parsed,
                    source: &source,
                    path: Some("notes.md"),
                    front: None,
                    scroll_to: None,
                };
                let measured = Map::measure(
                    ui,
                    content.page(Id::new(index), false),
                    &mut cache,
                    &content,
                    ui.available_rect_before_wrap(),
                );
                assert_eq!(measured.is_some(), index == 0);
            }
        });
    });
}

#[test]
fn preview_note_drops_the_measured_document_after_leaving_the_preview() {
    use crate::document::Text;
    use markdown::parsed::Parsed;
    use std::path::Path;
    let ctx = egui::Context::default();
    let mut cache = CommonMarkCache::default();
    let source = Text::from("# Heading\n\nSome text");
    let parsed = Parsed::new(&source, Path::new("/w"), Path::new("notes.md"), 1);
    let content = Content {
        parsed: &parsed,
        source: &source,
        path: Some("notes.md"),
        front: None,
        scroll_to: None,
    };
    let current = || {
        ctx.memory_mut(|m| {
            let (_, map) = m.caches.cache::<ActiveMap>().get(&())?;
            map.as_ref().map(Arc::downgrade)
        })
    };
    for _ in 0..2 {
        let input = egui::RawInput {
            events: vec![Event::PointerMoved(pos2(45., 45.))],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                content.show(ui, Id::new("preview"), true, &mut cache);
            });
        });
    }
    let measured = current().expect("preview under the pointer");
    assert!(measured.upgrade().is_some());
    let _ = ctx.run(Default::default(), |_| {});
    assert!(measured.upgrade().is_none());
}
