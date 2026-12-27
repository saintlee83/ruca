//! Review targets use original patch lines, never wrapped galley rows or
//! padded split-view rows. Only contiguous lines in the modified hunk can
//! form a range. Existing single-line and whole-file context actions remain.
use super::{File, Line, Note, locate};
use crate::{
    controls,
    icons::{self, Icon},
    theme,
};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Rect, Ui, pos2, vec2};

pub(super) const GUTTER: f32 = 26.0;
/// The room beside it for the button that edits a line.
pub(super) const PENCIL: f32 = 18.0;

#[derive(Clone, Copy)]
struct Point {
    file: usize,
    hunk: usize,
    number: u32,
}

fn index(text: &str, kinds: &[Line], files: &[File]) -> Vec<Option<Point>> {
    let mut points = vec![None; kinds.len()];
    let mut next = files.iter().enumerate().peekable();
    let mut file = None;
    let mut hunk = None;
    for (at, (line, kind)) in text.lines().zip(kinds).enumerate() {
        if next.peek().is_some_and(|(_, file)| file.0 == at) {
            file = next.next().map(|(index, _)| index);
            hunk = None;
        }
        match kind {
            Line::Hunk => {
                // A combined hunk names one old range for each parent.
                hunk = line
                    .split(' ')
                    .find_map(|range| range.strip_prefix('+'))
                    .and_then(|range| range.split(',').next()?.parse::<u32>().ok())
                    .filter(|&number| number > 0)
                    .map(|number| (at, number));
            }
            Line::Added | Line::Context => {
                if let (Some(file), Some((hunk, number))) = (file, &mut hunk) {
                    points[at] = Some(Point {
                        file,
                        hunk: *hunk,
                        number: *number,
                    });
                    *number = number.saturating_add(1);
                }
            }
            Line::Meta if line.starts_with("diff --") => hunk = None,
            _ => {}
        }
    }
    points
}

/// The lines on the new side, each with its number.
pub(super) fn numbered(text: &str, kinds: &[Line], files: &[File]) -> Vec<(usize, String)> {
    let points = index(text, kinds, files);
    let lines = text.split_inclusive('\n').zip(points);
    let lines = lines.filter_map(|(line, point)| {
        // Where a patch was cut off, its last line can be half of one.
        let line = bare(line.strip_suffix('\n')?.get(1..).unwrap_or_default());
        Some((point?.number as usize, line.to_owned()))
    });
    lines.collect()
}

/// A line without what the editor keeps apart from the text.
pub(super) fn bare(line: &str) -> &str {
    line.trim_start_matches('\u{feff}').trim_end_matches('\r')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    first: usize,
    last: usize,
}

impl Span {
    fn contains(self, line: usize) -> bool {
        (self.first..=self.last).contains(&line)
    }
}

#[derive(Clone, Copy)]
struct Drag {
    anchor: usize,
    gutter: bool,
    at_line_start: bool,
}

impl Drag {
    fn span(self, mut to: usize, ends_at_start: bool, points: &[Option<Point>]) -> Option<Span> {
        let mut from = self.anchor;
        // A text selection ending before the first character of a new
        // line does not include that line. A gutter drag includes both ends.
        if !self.gutter {
            if from < to && ends_at_start {
                to -= 1;
            } else if to < from && self.at_line_start {
                from -= 1;
                while from > to && points.get(from)?.is_none() {
                    from -= 1;
                }
            }
        }
        let anchor = points.get(from)?.as_ref()?;
        let original = points.get(self.anchor)?.as_ref()?;
        if original.hunk != anchor.hunk || original.file != anchor.file {
            return None;
        }
        let mut last = from;
        let mut at = from;
        while at != to {
            at = if at < to { at + 1 } else { at - 1 };
            let Some(point) = points.get(at)?.as_ref() else {
                continue;
            };
            if point.file != anchor.file || point.hunk != anchor.hunk {
                break;
            }
            last = at;
        }
        Some(Span {
            first: from.min(last),
            last: from.max(last),
        })
    }
}

pub(super) struct Band {
    pub index: Option<usize>,
    rect: Rect,
    first: bool,
}

/// Screen-space mapping of the visible modified column. The surrounding
/// vertical scroll area owns edge scrolling even for a horizontal child.
pub(super) struct Surface {
    clip: Rect,
    text_left: f32,
    rows: Vec<Band>,
}

impl Surface {
    pub fn new(clip: Rect, text_left: f32) -> Self {
        Self {
            clip,
            text_left,
            rows: Vec::new(),
        }
    }

    pub fn row(&mut self, index: Option<usize>, first: bool, top: f32, bottom: f32) {
        if bottom > self.clip.top() && top < self.clip.bottom() {
            self.rows.push(Band {
                index,
                rect: Rect::from_x_y_ranges(self.clip.x_range(), top..=bottom),
                first,
            });
        }
    }

    /// The bands that start a line, without the rest of a wrapped one.
    pub fn lines(&self) -> impl Iterator<Item = &Band> {
        self.rows.iter().filter(|band| band.first)
    }

    /// The plus in the gutter, painted while its line or the button is pointed at.
    pub fn add_button(
        &self,
        ui: &Ui,
        band: &Band,
        id: impl std::hash::Hash,
        label: String,
    ) -> egui::Response {
        let p = theme::palette(ui.ctx());
        let rect = self.gutter(band);
        let response = ui.interact(rect, ui.id().with(id), egui::Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.clone())
        });
        if response.hovered() || response.has_focus() || ui.rect_contains_pointer(band.rect) {
            let plus = Rect::from_center_size(rect.center(), vec2(14.0, 14.0));
            ui.painter().rect_filled(plus, 2.0, p.primary);
            icons::paint(
                ui.painter(),
                plus.shrink(1.0),
                Icon::Plus,
                p.primary_foreground,
            );
        }
        response
    }

    /// The pencil beside it, painted while its line is pointed at.
    fn edit_button(&self, ui: &Ui, band: &Band, at: usize, label: &str) -> bool {
        let p = theme::palette(ui.ctx());
        let left = self.gutter(band).right();
        let rect = Rect::from_x_y_ranges(left..=left + PENCIL, band.rect.y_range());
        // Tab would stop at every line twice. Enter does the same for a change.
        let hit = ui.interact(
            rect,
            ui.id().with(("edit-diff-line", at)),
            egui::Sense::CLICK,
        );
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        if ui.rect_contains_pointer(band.rect) {
            let ink = if hit.hovered() {
                p.foreground
            } else {
                p.muted_foreground
            };
            let place = Rect::from_center_size(rect.center(), vec2(12.0, 12.0));
            icons::paint(ui.painter(), place, Icon::Pencil, ink);
        }
        hit.on_hover_text("Edit this line in the editor").clicked()
    }

    fn hit(&self, pos: Pos2) -> Option<&Band> {
        self.clip
            .contains(pos)
            .then(|| self.rows.iter().find(|band| band.rect.contains(pos)))
            .flatten()
    }

    fn gutter(&self, band: &Band) -> Rect {
        Rect::from_min_max(
            band.rect.min,
            pos2(band.rect.left() + GUTTER - 3.0, band.rect.bottom()),
        )
    }

    pub fn endpoint(&self, pos: Pos2) -> Option<(usize, bool)> {
        let band = self
            .rows
            .iter()
            .find(|band| pos.y <= band.rect.bottom())
            .or_else(|| self.rows.last())?;
        let index = band.index.or_else(|| {
            self.rows
                .iter()
                .rev()
                .find(|row| row.rect.bottom() <= band.rect.top() && row.index.is_some())?
                .index
        })?;
        Some((index, band.first && pos.x <= self.text_left + 1.0))
    }

    pub fn auto_scroll(&self, ui: &Ui, pos: Pos2) {
        let distance = if pos.y < self.clip.top() + 14.0 {
            self.clip.top() + 14.0 - pos.y
        } else if pos.y > self.clip.bottom() - 14.0 {
            self.clip.bottom() - 14.0 - pos.y
        } else {
            return;
        };
        let step = distance.clamp(-42.0, 42.0) * ui.input(|i| i.stable_dt.min(0.05)) * 30.0;
        ui.scroll_with_delta(vec2(0.0, step));
        ui.ctx().request_repaint();
    }

    /// Tints the chosen ones of the lines in view.
    pub fn highlight(&self, ui: &Ui, chosen: impl Fn(usize) -> bool) {
        let tint = theme::palette(ui.ctx()).link.gamma_multiply(0.13);
        for row in self
            .rows
            .iter()
            .filter(|row| row.index.is_some_and(&chosen))
        {
            ui.painter()
                .rect_filled(row.rect.intersect(self.clip), 0, tint);
        }
    }
}

/// The note body is a draft until submission, including during an edit.
/// Escape can therefore leave both the old body and its Sent mark intact.
#[derive(Clone, Default)]
pub(crate) struct Editor {
    pub text: String,
    first_frame: bool,
    composing: bool,
}

#[derive(PartialEq)]
pub(crate) enum Edit {
    Pending,
    Submit,
    Cancel,
    Blurred,
}

impl Editor {
    pub fn new(text: String) -> Self {
        Self {
            text,
            first_frame: true,
            composing: false,
        }
    }

    pub fn show(&mut self, ui: &mut Ui, input: egui::Id, width: f32) -> Edit {
        let owns =
            self.first_frame || ui.memory(|m| m.has_focus(input) || m.had_focus_last_frame(input));
        let ime = controls::ime_navigation(ui, &mut self.composing, owns);
        let cancel = !ime && owns && ui.input(|i| i.key_pressed(Key::Escape));
        let submit = !ime
            && owns
            && ui.input_mut(|i| {
                let mods = i.events.iter().find_map(|event| match event {
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some(*modifiers),
                    _ => None,
                });
                mods.is_some_and(|m| {
                    !m.alt && (!m.shift || m.command || m.ctrl) && i.consume_key(m, Key::Enter)
                })
            });
        let field = ui.add(
            egui::TextEdit::multiline(&mut self.text)
                .id(input)
                .desired_rows(2)
                .desired_width(width)
                .hint_text("Note for the agent"),
        );
        if std::mem::take(&mut self.first_frame) {
            field.request_focus();
        }
        controls::keep_ime_focus(&field, self.composing);
        if cancel {
            Edit::Cancel
        } else if submit {
            Edit::Submit
        } else if field.lost_focus() && !self.composing {
            Edit::Blurred
        } else {
            Edit::Pending
        }
    }
}

#[derive(Clone)]
pub(crate) struct Draft {
    id: egui::Id,
    at: Pos2,
    note: Note,
    /// The lines it is about, which find their place again in another patch.
    quoted: Vec<String>,
    editor: Editor,
}

impl Draft {
    pub fn new(at: Pos2, note: Note) -> Self {
        Self {
            id: egui::Id::new(ruca_sessions::Uuid::new_v4()),
            at,
            note,
            quoted: vec![],
            editor: Editor::new(String::new()),
        }
    }

    pub fn finish(mut self) -> Note {
        self.note.text = self.editor.text.trim().to_owned();
        self.note
    }

    pub fn show(&mut self, ui: &Ui) -> (bool, bool) {
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Popup::new(self.id, ui.ctx().clone(), self.at, ui.layer_id())
            .open_bool(&mut open)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(300.0);
                ui.label(egui::RichText::new(self.note.location()).font(theme::mono(12.0)));
                if let Some(quote) = self.note.quote() {
                    ui.weak("Selected text");
                    ui.add(egui::Label::new(quote).wrap());
                }
                let edit = self.editor.show(ui, self.id.with("body"), f32::INFINITY);
                let submit = edit == Edit::Submit;
                cancel = edit == Edit::Cancel;
                ui.horizontal(|ui| {
                    let ready = !self.editor.composing && !self.editor.text.trim().is_empty();
                    save = (controls::primary_button(ui, ready, "Add note").clicked() || submit)
                        && ready;
                    cancel |= controls::ghost_button(ui, true, "Cancel").clicked();
                    if cancel || save {
                        ui.close();
                    }
                });
            });
        // Like Orca, a click elsewhere only closes a note without text.
        (open || (!save && !cancel && self.typed()), save)
    }

    fn typed(&self) -> bool {
        !self.editor.text.trim().is_empty()
    }
}

#[derive(Default)]
pub(super) struct State {
    points: Vec<Option<Point>>,
    drag: Option<Drag>,
    secondary: Option<usize>,
    selected: Option<Span>,
    draft: Option<Draft>,
    frame: Option<u64>,
    /// Whether the lines can be edited, and the one asked for.
    pub edits: bool,
    pub edited: Option<usize>,
}

impl State {
    /// Ends a selection. A note with text stays until it is added or cancelled.
    pub fn reset(&mut self) {
        self.drag = None;
        self.secondary = None;
        if !self.noting() {
            self.selected = None;
            self.draft = None;
        }
    }

    /// Whether a note being written has text to lose.
    pub fn noting(&self) -> bool {
        self.draft.as_ref().is_some_and(Draft::typed)
    }

    /// The note being written, once it has text.
    pub fn unfinished(&self) -> Option<Note> {
        let draft = self.draft.as_ref().filter(|draft| draft.typed())?;
        Some(draft.clone().finish())
    }

    #[cfg(test)]
    pub fn begin(&mut self, note: Note) {
        let mut draft = Draft::new(Pos2::ZERO, note);
        draft.editor.text.clone_from(&draft.note.text);
        self.draft = Some(draft);
    }

    /// The first line the note being written is on.
    pub fn noted(&self) -> Option<usize> {
        self.draft.as_ref()?;
        Some(self.selected?.first)
    }

    /// Goes on with the note of the patch before, whose file moved between these lines.
    pub fn resume(&mut self, old: &Self, from: usize, to: usize) {
        self.draft.clone_from(&old.draft);
        self.selected = old.selected.map(|span| Span {
            first: span.first - from + to,
            last: span.last - from + to,
        });
    }

    /// Takes over a note with text from another patch. It moves with its lines while they
    /// are in the same file exactly once, and otherwise keeps the place it was written for.
    pub fn carry(&mut self, old: &Self, text: &str, kinds: &[Line], files: &[File]) {
        if !old.noting() {
            return;
        }
        self.draft.clone_from(&old.draft);
        self.frame = old.frame;
        let Some(draft) = old.draft.as_ref().filter(|d| !d.quoted.is_empty()) else {
            return;
        };
        let count = draft.quoted.len();
        let lines: Vec<_> = text.lines().collect();
        let Some(file) = files.iter().position(|file| file.1 == draft.note.path) else {
            return;
        };
        let end = files.get(file + 1).map_or(lines.len(), |next| next.0);
        let section = &lines[files[file].0..end];
        let mut found =
            (section.windows(count).enumerate()).filter(|(_, lines)| *lines == draft.quoted);
        let (Some((at, _)), None) = (found.next(), found.next()) else {
            return;
        };
        let first = files[file].0 + at;
        let span = Span {
            first,
            last: first + count - 1,
        };
        self.points = index(text, kinds, files);
        if let Some(place) = self.target(span, text, kinds, files)
            && let Some(draft) = &mut self.draft
        {
            draft.note.start_line = place.start_line;
            draft.note.line = place.line;
            self.selected = Some(span);
        }
    }

    fn target(&self, span: Span, text: &str, kinds: &[Line], files: &[File]) -> Option<Note> {
        let (path, start_line, line) =
            if let (Some(start), Some(end)) = (self.points[span.first], self.points[span.last]) {
                if start.file != end.file || start.hunk != end.hunk {
                    return None;
                }
                (
                    files[start.file].1.clone(),
                    (start.number < end.number).then_some(start.number),
                    end.number,
                )
            } else {
                // A right click still offers whole-file and deleted-line notes.
                let literal = files
                    .iter()
                    .rev()
                    .find(|file| file.0 <= span.first)
                    .map(|file| file.1.as_str());
                let header = text.lines().nth(span.first)?.starts_with("diff --");
                let (path, line) = if header {
                    (literal?.to_owned(), 0)
                } else {
                    locate(text, kinds, span.first, literal)?
                };
                (path, None, line)
            };
        Some(Note {
            path,
            start_line,
            selected_text: None,
            line,
            source: None,
            text: String::new(),
            sent: false,
        })
    }

    fn highlight(&self, ui: &Ui, surface: &Surface) {
        let Some(span) = self.selected else { return };
        if self.draft.is_none() && !self.drag.is_some_and(|d| d.gutter) {
            return;
        }
        surface.highlight(ui, |at| span.contains(at) && self.points[at].is_some());
    }

    fn begin_frame(&mut self, ui: &Ui, active: bool) {
        let frame = ui.ctx().cumulative_frame_nr();
        if self.frame.is_some_and(|old| frame.saturating_sub(old) > 1) || !active {
            self.reset();
            if let Some(draft) = &mut self.draft {
                draft.editor.first_frame = true;
            }
        }
        self.frame = Some(frame);
    }

    /// A dedicated file tab temporarily hides its patch during a refresh.
    /// Retain only an existing composer while the target is revalidated.
    pub(super) fn waiting(&mut self, ui: &Ui, active: bool) {
        self.begin_frame(ui, active);
        self.drag = None;
        self.secondary = None;
        if let Some(draft) = &mut self.draft {
            // Someone typing elsewhere meanwhile keeps the keyboard.
            let field = draft.id.with("body");
            draft.editor.first_frame |= ui.memory(|m| m.has_focus(field));
        } else {
            self.selected = None;
        }
    }

    pub fn interact(
        &mut self,
        ui: &mut Ui,
        surface: Surface,
        active: bool,
        text: &str,
        kinds: &[Line],
        files: &[File],
    ) -> Option<Note> {
        self.begin_frame(ui, active);
        if self.points.is_empty() {
            self.points = index(text, kinds, files);
        }
        let mut request = None;
        for band in surface.lines() {
            let Some(at) = band.index else { continue };
            let Some(point) = self.points[at] else {
                continue;
            };
            let label = format!("Add note on {}:{}", files[point.file].1, point.number);
            let response = surface.add_button(ui, band, ("add-diff-note", at), label);
            if response.clicked() && !ui.input(|i| i.pointer.primary_released()) {
                request = Some((
                    Span {
                        first: at,
                        last: at,
                    },
                    surface.gutter(band).right_bottom(),
                ));
            }
            response.on_hover_text("Click or drag to add a review note");
            if self.edits {
                let label = format!("Edit {}:{}", files[point.file].1, point.number);
                if surface.edit_button(ui, band, at, &label) {
                    self.edited = Some(at);
                }
            }
        }
        if !active || !ui.is_enabled() || ui.memory(|m| m.top_modal_layer().is_some()) {
            return None;
        }
        if self.draft.is_none() {
            let (pressed, released, right_press, right, pointer, down, cancel) = ui.input(|i| {
                let button = |which, pressed| {
                    i.events.iter().rev().find_map(|event| match event {
                        Event::PointerButton {
                            pos,
                            button,
                            pressed: now,
                            modifiers,
                        } if *button == which && *now == pressed => Some((*pos, *modifiers)),
                        _ => None,
                    })
                };
                (
                    button(PointerButton::Primary, true),
                    button(PointerButton::Primary, false),
                    button(PointerButton::Secondary, true),
                    button(PointerButton::Secondary, false),
                    i.pointer.interact_pos(),
                    i.pointer.primary_down(),
                    !i.focused || i.key_pressed(Key::Escape),
                )
            });
            if cancel {
                self.reset();
                return None;
            }
            let owns = |pos| ui.ctx().layer_id_at(pos) == Some(ui.layer_id());
            if let Some((pos, modifiers)) = pressed {
                self.selected = None;
                self.drag = None;
                if !modifiers.ctrl
                    && owns(pos)
                    && let Some(band) = surface.hit(pos)
                    && let Some(at) = band.index
                    && self.points[at].is_some()
                {
                    self.drag = Some(Drag {
                        anchor: at,
                        gutter: surface.gutter(band).contains(pos),
                        at_line_start: band.first && pos.x <= surface.text_left + 1.0,
                    });
                }
            }
            if let Some(drag) = self.drag {
                if let Some(pos) = released.map(|pair| pair.0).or(pointer) {
                    // Once its file is scrolled away, the lines are those chosen until then.
                    let end = surface.endpoint(pos);
                    if let Some((at, zero)) = end {
                        self.selected = drag.span(at, zero, &self.points);
                    }
                    if released.is_some()
                        && drag.gutter
                        && let Some(span) = self.selected
                    {
                        request = Some((span, end.map_or(pos, |_| surface.clip.clamp(pos))));
                    } else if down && drag.gutter && end.is_some() {
                        surface.auto_scroll(ui, pos);
                    }
                }
                if released.is_some() || !down {
                    self.drag = None;
                }
            }
            if let Some((pos, _)) = right_press {
                self.secondary = surface
                    .hit(pos)
                    .filter(|_| owns(pos))
                    .and_then(|band| band.index);
            }
            if let Some((pos, _)) = right
                && let Some(pressed) = self.secondary.take()
                && owns(pos)
                && let Some(at) = surface.hit(pos).and_then(|band| band.index)
                && pressed == at
            {
                let span = self.selected.filter(|s| s.contains(at)).unwrap_or(Span {
                    first: at,
                    last: at,
                });
                request = Some((span, pos));
            }
            if let Some(span) = self.selected
                && self.drag.is_none()
                && !ui.ctx().wants_keyboard_input()
                && !egui::Popup::is_any_open(ui.ctx())
                && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::A))
            {
                let pos = surface
                    .rows
                    .iter()
                    .find(|band| band.index == Some(span.last))
                    .map_or(surface.clip.center(), |band| {
                        pos2(surface.text_left, band.rect.bottom())
                    });
                request = Some((span, pos));
            }
            if let Some((span, pos)) = request
                && let Some(note) = self.target(span, text, kinds, files)
            {
                self.selected = Some(span);
                let quoted = text.lines().skip(span.first);
                let quoted = quoted.take(span.last - span.first + 1).map(str::to_owned);
                self.draft = Some(Draft {
                    quoted: quoted.collect(),
                    ..Draft::new(pos, note)
                });
            }
        }
        self.highlight(ui, &surface);
        if self.draft.is_some() {
            ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::A));
        }
        self.compose(ui)
    }

    fn compose(&mut self, ui: &Ui) -> Option<Note> {
        let (open, save) = self.draft.as_mut()?.show(ui);
        if save || !open {
            let draft = self.draft.take()?;
            self.reset();
            if save {
                return Some(draft.finish());
            }
        }
        None
    }

    /// Goes on with a note whose lines are not here to be drawn.
    pub fn compose_alone(&mut self, ui: &Ui, active: bool) -> Option<Note> {
        self.begin_frame(ui, active);
        if !active || !ui.is_enabled() || ui.memory(|m| m.top_modal_layer().is_some()) {
            return None;
        }
        self.compose(ui)
    }

    /// Whether a note or a selection of lines would end if this was not drawn.
    pub fn held(&self) -> bool {
        self.draft.is_some() || self.drag.is_some() || self.selected.is_some()
    }
}
