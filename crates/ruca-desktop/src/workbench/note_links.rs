//! The notes a `[[Note]]` can lead to: which there are in the workspace, and the list of them
//! below the caret while such a link is typed. Behind a `#` it lists the headings of the note.
use super::{Desktop, controls, egui, theme, typing::Edit};
use crate::{
    document::{self, Document},
    job::Job,
    markdown::{
        self,
        notes::{Heading, MAX_TARGET, Notes, written},
    },
    search,
};
use egui::{Context, Event, Key, Ui, text::CCursor, text_edit::TextEditOutput, vec2};
use ruca_workspace::reach;
use std::{
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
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
    headings: Headings,
}

/// The headings of the note that a link being typed leads to, read off the UI thread.
#[derive(Default)]
struct Headings {
    note: PathBuf,
    /// The note has to be read, for the first time or again.
    due: bool,
    /// As last read.
    list: Option<Arc<Vec<Heading>>>,
    reading: Option<Job<Vec<Heading>>>,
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
            let silent = listed.is_err() && reach::silent(root);
            let (notes, took) = listed.unwrap_or_default();
            if !silent || self.notes.is_none() {
                self.notes = Some(Arc::new(notes));
            }
            self.rested = Some(Instant::now() + took * REST);
        }
        if self.listing.is_none() && (self.stale || self.notes.is_none()) {
            let rested = self.rested.unwrap_or_else(Instant::now);
            let wait = rested.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                self.stale = false;
                let (disk, root) = (root, root.to_owned());
                self.listing = Some(Job::on(ctx, disk, move || {
                    let began = Instant::now();
                    let notes = search::notes(&root, &AtomicBool::default()).collect();
                    let notes = Notes::new(notes);
                    Ok((notes, began.elapsed()))
                }));
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        self.notes.clone()
    }

    /// The headings of `note`, read `anew` or as they are known. None until they are.
    fn headings(&mut self, ctx: &Context, note: &Path, anew: bool) -> Option<Arc<Vec<Heading>>> {
        let headings = &mut self.headings;
        if headings.note != note {
            *headings = Headings {
                note: note.to_owned(),
                ..Default::default()
            };
        }
        if anew || headings.list.is_none() && headings.reading.is_none() {
            headings.due = true;
            ctx.request_repaint();
        }
        headings.list.clone()
    }
}

impl Desktop {
    /// Reads the headings that a list in an editor asked for, with the note's unsaved edits.
    pub(crate) fn read_headings(&mut self, ctx: &Context) {
        let headings = &mut self.note_index.headings;
        if let Some(read) = headings.reading.as_ref().and_then(Job::poll) {
            headings.reading = None;
            // A note that cannot be read has none to choose from.
            let silent = |e: &io::Error| e.kind() == io::ErrorKind::TimedOut;
            if headings.list.is_none() || !read.as_ref().is_err_and(silent) {
                headings.list = Some(Arc::new(read.unwrap_or_default()));
            }
        }
        let Some(explorer) = self.explorer.as_ref().filter(|_| headings.due) else {
            return;
        };
        headings.due = false;
        let note = headings.note.clone();
        let mut open = explorer.documents.iter();
        let draft = open.find(|doc| doc.path == note && doc.dirty());
        let (draft, root) = (draft.map(|doc| doc.text.to_string()), explorer.root.clone());
        headings.reading = Some(Job::on(ctx, explorer.path(), move || {
            let text = match draft {
                Some(text) => text,
                None => read(&root, &note)?,
            };
            Ok(markdown::notes::headings(&text))
        }));
    }
}

/// The text of a note, as long as the editor takes it.
pub(super) fn read(root: &cap_std::fs::Dir, note: &Path) -> io::Result<String> {
    Document::decode_original(&document::read_file(root, note, document::MAX_BYTES)?)
}

/// What the list offers.
#[derive(Clone)]
struct Row {
    name: String,
    /// What tells it from others of the name.
    detail: String,
    /// What is written for it.
    with: String,
    heading: bool,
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
    /// How much of that is before the heading being typed, and the note whose headings are listed.
    before: usize,
    headed: Option<PathBuf>,
    notes: Option<Arc<Notes>>,
    headings: Option<Arc<Vec<Heading>>>,
    rows: Vec<Row>,
    /// Says how many more there are.
    more: Option<String>,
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
                let row = self.rows.swap_remove(self.marked);
                let offer = std::mem::take(self);
                // Another program may have written the file since.
                let start = begun(text, caret.start).filter(|start| Some(*start) == offer.start)?;
                if !row.heading {
                    return Some(accept(text, start, caret.end, &row.with, &['#', '|']));
                }
                let note = &offer.query[..offer.before];
                let same = text[start..caret.start].starts_with(note);
                let start = start + note.len();
                return same.then(|| accept(text, start, caret.end, &row.with, &['|']));
            }
        }
        None
    }

    /// Looks again at the target the caret is in, which is one of the document `own`. It has to
    /// be `typed` for the list to open.
    pub fn update(
        &mut self,
        ctx: &Context,
        text: &str,
        caret: Option<usize>,
        [typed, composing]: [bool; 2],
        index: &mut NoteIndex,
        [root, own]: [&Path; 2],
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
        index.stale |= fresh;
        let Some(notes) = index.get(ctx, root) else {
            return;
        };
        // One that is all heading leads to one of its own document.
        let headed = match query.strip_prefix('#') {
            Some(heading) => Some((own, heading)),
            None => notes
                .headed(query)
                .map(|(note, heading)| (&*note.path, heading)),
        };
        let headings = headed.and_then(|(note, _)| {
            let anew = self.headed.as_deref() != Some(note);
            index.headings(ctx, note, anew)
        });
        self.headed = headed.map(|(note, _)| note.to_owned());
        let same = self.query == query;
        if same
            && known(&self.notes) == Some(Arc::as_ptr(&notes))
            && known(&self.headings) == known(&headings)
        {
            return;
        }
        let heading = headed.map_or("", |(_, heading)| heading);
        let mut rows = vec![];
        let titles = headings.as_deref().map_or(0, |list| {
            let (found, total) = titled(list, heading);
            rows.extend(found);
            total
        });
        let room = ROWS - rows.len();
        let (found, named) = notes.offer(query, room);
        rows.extend(found.into_iter().map(|at| {
            let note = notes.get(at);
            Row {
                name: note.name().to_owned(),
                detail: note.shown.clone(),
                with: written(notes.link(at)),
                heading: false,
            }
        }));
        if rows.is_empty() && composing && !self.rows.is_empty() {
            // Half a syllable is in no name yet.
            return;
        }
        // The same row stays marked when only the files were listed again.
        let marked = self.rows.get(self.marked).filter(|_| same).and_then(|old| {
            let new = |row: &Row| (&row.name, &row.detail) == (&old.name, &old.detail);
            rows.iter().position(new)
        });
        self.marked = marked.unwrap_or_default();
        self.moved = true;
        self.more = if titles > ROWS {
            Some(format!("{ROWS} of {titles} headings"))
        } else {
            (named > room).then(|| format!("{room} of {named} notes"))
        };
        self.before = query.len() - heading.len();
        self.query = query.to_owned();
        (self.rows, self.notes, self.headings) = (rows, Some(notes), headings);
    }

    /// Draws the list at the target in the field `output`. Tells whether a row was pressed,
    /// which is then the marked one.
    pub fn show(&mut self, ui: &Ui, output: &TextEditOutput) -> bool {
        let caret = output.state.cursor.char_range();
        let Some(caret) = caret.filter(|_| !self.rows.is_empty()) else {
            return false;
        };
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
                    for (index, offered) in self.rows.iter().enumerate() {
                        let marked = index == self.marked;
                        let label = format!("{}, {}", offered.name, offered.detail);
                        if marked {
                            let list = output.response.id.with("notes");
                            controls::say_row(ui, list, &label, index, self.rows.len());
                        }
                        let (rect, row) = controls::row(ui, ROW, marked, true, fill, &label);
                        if marked {
                            controls::marked_edge(ui, rect);
                        }
                        let middle = rect.left_center();
                        let used = controls::text(
                            ui,
                            middle + vec2(8., 0.),
                            rect.width() * 0.6,
                            &offered.name,
                            theme::sans(13.),
                            p.foreground,
                        );
                        controls::text(
                            ui,
                            middle + vec2(18. + used, 0.),
                            rect.width() - used - 26.,
                            &offered.detail,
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
            if let Some(more) = &self.more {
                ui.horizontal(|ui| {
                    // In line with the names.
                    ui.add_space(8.);
                    let count = ui.label(egui::RichText::new(more).size(11.5).weak());
                    controls::say_label(&count, ui, more);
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

fn known<T>(list: &Option<Arc<T>>) -> Option<*const T> {
    list.as_ref().map(Arc::as_ptr)
}

/// The first of the headings for one of which `typed` is written, those that begin with it before
/// those that hold it, and how many there are in all.
fn titled(headings: &[Heading], typed: &str) -> (Vec<Row>, usize) {
    let typed = search::fold(typed.trim());
    let place = |heading: &Heading| search::fold(&heading.title).find(&typed);
    let found = headings.iter().filter_map(|h| Some((place(h)? > 0, h)));
    let mut found: Vec<_> = found.collect();
    found.sort_by_key(|(inside, _)| *inside);
    let rows = found.iter().take(ROWS).map(|(_, heading)| Row {
        name: heading.title.clone(),
        detail: format!("Heading {}", heading.level),
        with: heading.name.clone(),
        heading: true,
    });
    (rows.collect(), found.len())
}

/// Puts `target` in the place of the one from `start` on. The rest of an old one goes with it up
/// to one of `kept`: a heading or its other text. The caret goes behind the link.
fn accept(text: &str, start: usize, caret: usize, target: &str, kept: &[char]) -> Edit {
    let rest = text[caret..].split(['\n', '\r']).next().unwrap_or_default();
    let close = rest.find(['[', ']']);
    let close = close.filter(|close| rest[*close..].starts_with("]]"));
    let (end, with) = match close {
        Some(close) => {
            let old = rest[..close].find(kept).unwrap_or(close);
            // In a table the other text is behind `\|`.
            let old = old - usize::from(old < close && rest[..old].ends_with('\\'));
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
