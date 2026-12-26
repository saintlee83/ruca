//! The notes a `[[Note]]` can lead to: which there are in the workspace, and the list of them
//! below the caret while such a link is typed.
use super::{controls, egui, theme, typing::Edit};
use crate::{
    job::Job,
    markdown::{self, notes::MAX_TARGET, notes::Notes},
    search,
};
use egui::{Context, Event, Key, Ui, text::CCursor, text_edit::TextEditOutput, vec2};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// The rows of the list. Typing on finds the others.
const ROWS: usize = 50;
const ROW: f32 = 26.;
/// The pause after the files were listed, in times of how long that took.
const REST: u32 = 20;

/// The notes of the open workspace, listed off the UI thread once a document needs them.
#[derive(Default)]
pub(crate) struct NoteIndex {
    root: PathBuf,
    notes: Option<Arc<Notes>>,
    /// Files may have come or gone since.
    stale: bool,
    listing: Option<Job<(Notes, Duration)>>,
    rested: Option<Instant>,
}

impl NoteIndex {
    pub fn changed(&mut self) {
        self.stale = true;
    }

    /// The notes below `root` as last listed. None until that was done once.
    pub fn get(&mut self, ctx: &Context, root: &Path) -> Option<Arc<Notes>> {
        if self.root != root {
            *self = Self {
                root: root.to_owned(),
                ..Default::default()
            };
        }
        if let Some(listed) = self.listing.as_ref().and_then(Job::poll) {
            self.listing = None;
            let (notes, took) = listed.unwrap_or_default();
            self.notes = Some(Arc::new(notes));
            self.rested = Some(Instant::now() + took * REST);
        }
        if self.listing.is_none() && (self.stale || self.notes.is_none()) {
            let rested = self.rested.unwrap_or_else(Instant::now);
            let wait = rested.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                self.stale = false;
                let root = root.to_owned();
                self.listing = Some(Job::start(ctx, move || {
                    let began = Instant::now();
                    let notes = Notes::new(search::notes(&root));
                    Ok((notes, began.elapsed()))
                }));
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        self.notes.clone()
    }
}

/// The list below the caret.
#[derive(Clone, Default)]
pub(super) struct Offer {
    /// Where the target begins behind its `[[`, while the caret is in it.
    start: Option<usize>,
    /// How many characters of it are written before the caret.
    chars: usize,
    /// It is not one to a note, or the list was closed with Escape.
    off: bool,
    /// What the rows are for.
    query: String,
    notes: Option<Arc<Notes>>,
    rows: Vec<usize>,
    /// How many notes there are for it in all.
    total: usize,
    marked: usize,
    /// The marked row may be out of view.
    moved: bool,
    /// The caret is in view. Without it there is no list, which takes no keys then.
    in_view: bool,
}

/// Where the target begins that is being written before `caret`: behind the last `[[` of the
/// line if nothing has ended it.
fn begun(text: &str, caret: usize) -> Option<usize> {
    let line = &text[text[..caret].rfind('\n').map_or(0, |newline| newline + 1)..caret];
    let (before, target) = line.rsplit_once("[[")?;
    let slashes = before.len() - before.trim_end_matches('\\').len();
    let open = !target.contains(['[', ']', '|']) && target.len() <= MAX_TARGET;
    (open && slashes % 2 == 0).then_some(caret - target.len())
}

/// Whether the byte `at` of a Markdown file is in its front matter or in code.
fn literal(text: &str, at: usize) -> bool {
    let (_, body) = markdown::split_front_matter(text);
    let at = at.checked_sub(text.len() - body.len());
    at.is_none_or(|at| markdown::is_code(body, at))
}

impl Offer {
    pub fn is_open(&self) -> bool {
        self.start.is_some()
    }

    pub fn is_shown(&self) -> bool {
        self.in_view && !self.rows.is_empty()
    }

    /// A key that is for the list and not for the text.
    pub fn takes(&self, event: &Event) -> Option<Key> {
        let Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        let own = matches!(
            key,
            Key::ArrowUp | Key::ArrowDown | Key::Enter | Key::Tab | Key::Escape
        );
        (own && self.is_shown() && modifiers.is_none()).then_some(*key)
    }

    /// Does one of these keys, and tells what it changes in the text.
    pub fn press(&mut self, key: Key, text: &str, caret: Range<usize>) -> Option<Edit> {
        let count = self.rows.len();
        self.moved = true;
        match key {
            Key::ArrowDown => self.marked = (self.marked + 1) % count,
            Key::ArrowUp => self.marked = (self.marked + count - 1) % count,
            Key::Escape => {
                self.rows.clear();
                self.off = true;
            }
            _ => {
                let (notes, note) = (self.notes.take()?, self.rows[self.marked]);
                // Another program may have written the file since.
                let start = begun(text, caret.start).filter(|start| Some(*start) == self.start);
                *self = Self::default();
                return Some(accept(text, start?, caret.end, notes.link(note)));
            }
        }
        None
    }

    /// Looks again at the target the caret is in. It has to be `typed` for the list to open.
    pub fn update(
        &mut self,
        text: &str,
        caret: Option<usize>,
        typed: bool,
        composing: bool,
        notes: impl FnOnce(bool) -> Option<Arc<Notes>>,
    ) {
        let begun = caret.and_then(|caret| Some((begun(text, caret)?, caret)));
        let fresh = begun.map(|(start, _)| start) != self.start;
        let Some((start, caret)) = begun.filter(|_| typed || !fresh) else {
            *self = Self::default();
            return;
        };
        if fresh {
            *self = Self {
                start: Some(start),
                off: literal(text, start - 1),
                ..Default::default()
            };
        }
        if self.off {
            return;
        }
        let query = &text[start..caret];
        self.chars = query.chars().count();
        let Some(notes) = notes(fresh) else {
            return;
        };
        let known = self.notes.as_ref();
        let same = self.query == query;
        if same && known.is_some_and(|known| Arc::ptr_eq(known, &notes)) {
            return;
        }
        let (rows, total) = notes.offer(query, ROWS);
        if rows.is_empty() && composing && !self.rows.is_empty() {
            // Half a syllable is in no name yet.
            return;
        }
        // The same note stays marked when only the files were listed again.
        let marked = known
            .filter(|_| same && !self.rows.is_empty())
            .and_then(|known| {
                let path = &known.get(self.rows[self.marked]).path;
                rows.iter().position(|row| notes.get(*row).path == *path)
            });
        self.marked = marked.unwrap_or_default();
        self.moved = true;
        self.query = query.to_owned();
        (self.rows, self.total, self.notes) = (rows, total, Some(notes));
    }

    /// Draws the list at the target in the field `output`. Tells whether a row was pressed,
    /// which is then the marked one.
    pub fn show(&mut self, ui: &Ui, output: &TextEditOutput) -> bool {
        let (Some(notes), Some(caret)) = (&self.notes, output.state.cursor.char_range()) else {
            return false;
        };
        if self.rows.is_empty() {
            return false;
        }
        let place = |at: usize| {
            let at = output.galley.pos_from_cursor(CCursor::new(at));
            at.translate(output.galley_pos.to_vec2())
        };
        let end = caret.sorted_cursors()[1].index;
        let mut at = place(end);
        // The target can go on in the next row.
        let start = place(end.saturating_sub(self.chars));
        if start.top() == at.top() {
            at = start;
        }
        self.in_view = ui.clip_rect().contains(at.center());
        if !self.in_view {
            return false;
        }
        let p = theme::palette(ui.ctx());
        let fill = controls::RowFill {
            hover: p.hover(p.popover),
            current: p.accent,
        };
        let moved = std::mem::take(&mut self.moved);
        let mut pressed = None;
        let list = egui::Popup::new(
            output.response.id.with("notes"),
            ui.ctx().clone(),
            at,
            ui.layer_id(),
        )
        .open(true)
        .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
        .show(|ui| {
            ui.set_width(380.);
            ui.spacing_mut().item_spacing.y = 1.;
            egui::ScrollArea::vertical()
                .max_height(8. * (ROW + 1.))
                .show(ui, |ui| {
                    for (index, note) in self.rows.iter().map(|at| notes.get(*at)).enumerate() {
                        let marked = index == self.marked;
                        let label = format!("{}, {}", note.name(), note.shown);
                        let (rect, row) = controls::row(ui, ROW, marked, true, fill, &label);
                        let middle = rect.left_center();
                        let used = controls::text(
                            ui,
                            middle + vec2(8., 0.),
                            rect.width() * 0.6,
                            note.name(),
                            theme::sans(13.),
                            p.foreground,
                        );
                        controls::text(
                            ui,
                            middle + vec2(18. + used, 0.),
                            rect.width() - used - 26.,
                            &note.shown,
                            theme::sans(11.5),
                            p.muted_foreground,
                        );
                        if marked && moved {
                            row.scroll_to_me(None);
                        }
                        // On the press: the field gives up the keyboard with it.
                        let down = row.is_pointer_button_down_on()
                            && ui.input(|i| i.pointer.primary_pressed());
                        if down || row.clicked() {
                            pressed = Some(index);
                        }
                    }
                });
            if self.total > self.rows.len() {
                let more = format!("{} of {} notes", self.rows.len(), self.total);
                ui.horizontal(|ui| {
                    // In line with the names.
                    ui.add_space(8.);
                    ui.label(egui::RichText::new(more).size(11.5).weak());
                });
            }
        });
        // A press on it, also on its scroll bar, took the keyboard from the field.
        let on = |i: &egui::InputState| {
            let at = i.pointer.interact_pos().filter(|_| i.pointer.any_pressed());
            list.zip(at)
                .is_some_and(|(list, at)| list.response.rect.contains(at))
        };
        if ui.input(on) {
            ui.memory_mut(|m| m.request_focus(output.response.id));
        }
        self.marked = pressed.unwrap_or(self.marked);
        pressed.is_some()
    }
}

/// Puts `target` in the place of the one from `start` on. The rest of an old one goes with it,
/// but not its heading or its other text. The caret goes behind the link.
fn accept(text: &str, start: usize, caret: usize, target: &str) -> Edit {
    let rest = text[caret..].split(['\n', '\r']).next().unwrap_or_default();
    let close = rest.find(['[', ']']);
    let close = close.filter(|close| rest[*close..].starts_with("]]"));
    let (end, with) = match close {
        Some(close) => {
            let old = rest[..close].find(['#', '|']).unwrap_or(close);
            (
                caret + close + 2,
                format!("{target}{}]]", &rest[old..close]),
            )
        }
        None => (caret, format!("{target}]]")),
    };
    let behind = start + with.len();
    Edit {
        range: start..end,
        with,
        select: behind..behind,
    }
}
