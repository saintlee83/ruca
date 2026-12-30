//! A document of the workspace as its preview keeps it from frame to frame. It is parsed once
//! for each change of its text and cut into parts. All of them are laid out once, which tells
//! how tall the document is; after that only those in view are, and the others take the room
//! they had.
use super::{
    Section, events,
    html::{self, Events},
    link_pictures,
    page::Page,
    sections, split_front_matter,
};
use crate::{
    document::Text,
    image_decode::{Link, Revision},
};
use eframe::egui::{self, Context, Galley, Id, Key, Rect, Sense, Ui, Vec2, WidgetInfo, WidgetType};
use egui_commonmark::CommonMarkCache;
use pulldown_cmark::{Event, Tag, TagEnd};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// How many bytes of a section stand in one part at least. A part is laid out as a whole.
const PART: usize = 1024;

/// A document that is not drawn any more is gone a frame later.
type Cache = egui::cache::FramePublisher<Id, Arc<Parsed>>;

#[cfg(test)]
thread_local! {
    /// How many documents were parsed, and how many parts were laid out.
    pub(crate) static PARSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static LAID_OUT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) struct Parsed {
    /// The stamp of the text it is of, and the workspace and the path that its pictures were
    /// looked up by.
    text: u64,
    workspace: PathBuf,
    path: PathBuf,
    /// The same for the same text, which can have another stamp: after a save that failed, or
    /// when the file is opened again.
    content: u64,
    front: Option<Range<usize>>,
    /// Where the body begins, and in which line.
    body: usize,
    pub first_line: usize,
    pub sections: Vec<Section>,
    /// Whether it can have links to notes.
    pub notes: bool,
    /// The pictures of the workspace in it, by the address that they are drawn under.
    pictures: BTreeMap<String, PathBuf>,
    parts: Vec<Part>,
    rooms: Mutex<Rooms>,
}

struct Part {
    section: usize,
    events: Events<'static>,
    /// How many `<details>` and tables of the document come before it.
    details: usize,
    tables: usize,
    /// Its size can change by itself, as a picture comes later.
    moves: bool,
    /// The section goes on after it.
    goes_on: bool,
}

/// What is known of the parts from when they were drawn last.
#[derive(Default)]
struct Rooms {
    look: Option<Look>,
    /// The size of each, and whether it was the same twice: a table finds its own at the second
    /// time.
    sizes: Vec<Option<(Vec2, bool)>>,
    /// The part with the keyboard, which egui takes from what is not drawn.
    focused: Option<usize>,
    /// All are drawn up to this pass.
    all_until: u64,
    /// How many pictures were read for it.
    read: usize,
}

/// What the size of a part depends on besides its text. A `<details>` that is clicked is in
/// view, and laid out for that.
struct Look {
    unfold: bool,
    width: f32,
    scale: f32,
    fonts: BTreeMap<egui::TextStyle, egui::FontId>,
    spacing: egui::Spacing,
    /// A character that egui lays out anew once it has other fonts.
    probe: Arc<Galley>,
}

impl Look {
    fn of(ui: &Ui, unfold: bool) -> Self {
        let font = egui::TextStyle::Body.resolve(ui.style());
        Self {
            unfold,
            width: ui.available_width(),
            scale: ui.pixels_per_point(),
            fonts: ui.style().text_styles.clone(),
            spacing: ui.spacing().clone(),
            probe: ui.fonts(|fonts| {
                fonts.layout_no_wrap("0".to_owned(), font, egui::Color32::PLACEHOLDER)
            }),
        }
    }

    fn is(&self, other: &Self) -> bool {
        self.unfold == other.unfold
            && (self.width - other.width).abs() < 0.1
            && self.scale == other.scale
            && self.fonts == other.fonts
            && self.spacing == other.spacing
            && Arc::ptr_eq(&self.probe, &other.probe)
    }
}

/// The document `path` of `workspace`, which the editor `id` shows: the one of the last frame
/// unless its text is another now.
pub(crate) fn kept(
    ctx: &Context,
    id: Id,
    text: &Text,
    workspace: &Path,
    path: &Path,
) -> Arc<Parsed> {
    let old = ctx.memory_mut(|m| m.caches.cache::<Cache>().get(&id).cloned());
    let same = |old: &Arc<Parsed>| {
        old.text == text.stamp() && old.workspace == workspace && old.path == path
    };
    let parsed = old.clone().filter(same).unwrap_or_else(|| {
        let new = Parsed::new(text, workspace, path, PART);
        if let Some(old) = &old {
            new.take_rooms(old, ctx.cumulative_pass_nr());
        }
        Arc::new(new)
    });
    ctx.memory_mut(|m| m.caches.cache::<Cache>().set(id, parsed.clone()));
    parsed
}

/// Whether a part can end with this event, and the next begin with that one: blocks that stand
/// in lines of their own.
fn can_cut(last: &Event, next: &Event) -> bool {
    matches!(
        last,
        Event::Rule
            | Event::End(
                TagEnd::Paragraph
                    | TagEnd::CodeBlock
                    | TagEnd::List(_)
                    | TagEnd::Table
                    | TagEnd::BlockQuote(_)
            )
    ) && matches!(
        next,
        Event::Rule
            | Event::Start(
                Tag::Paragraph
                    | Tag::CodeBlock(_)
                    | Tag::List(_)
                    | Tag::Table(_)
                    | Tag::BlockQuote(_)
            )
    )
}

impl Parsed {
    /// `part` is how many bytes a part has at least.
    pub(crate) fn new(text: &Text, workspace: &Path, path: &Path, part: usize) -> Self {
        #[cfg(test)]
        PARSED.set(PARSED.get() + 1);
        let (front, body) = split_front_matter(text);
        let begins = text.len() - body.len();
        let first_line = text[..begins].lines().count() + 1;
        let front = front.map(|front| {
            let at = front.as_ptr() as usize - text.as_ptr() as usize;
            at..at + front.len()
        });
        let events = events(body).into_iter();
        let mut events: Events = events.map(|(e, span)| (e.into_static(), span)).collect();
        let dir = path.parent().unwrap_or(Path::new(""));
        let pictures = link_pictures(&mut events, workspace, dir);
        let sections = sections(body, &events, first_line);
        let parts = cut(events, &sections, part);
        let sizes = vec![None; parts.len()];
        Self {
            text: text.stamp(),
            workspace: workspace.to_owned(),
            path: path.to_owned(),
            content: Id::new(text.as_str()).value(),
            front,
            body: begins,
            first_line,
            sections,
            notes: body.contains("[["),
            pictures,
            parts,
            rooms: Mutex::new(Rooms {
                sizes,
                ..Default::default()
            }),
        }
    }

    /// The front matter and the body of the text that this is of.
    pub(crate) fn split<'a>(&self, text: &'a str) -> (Option<&'a str>, &'a str) {
        let front = self.front.clone().map(|front| &text[front]);
        (front, &text[self.body..])
    }

    /// Another one when the document looks different at the same size: for another text, and
    /// for a picture that came or changed.
    pub(crate) fn stamp(&self) -> (u64, usize) {
        (self.content, self.rooms.lock().unwrap().read)
    }

    /// An edit changes few parts. The others keep the size they had.
    fn take_rooms(&self, old: &Self, pass: u64) {
        // Which `<details>` are open is known by their number.
        let same = |(a, b): &(&Part, &Part)| {
            let words = [a, b].map(|part| part.events.iter().map(|(event, _)| event));
            let [one, other] = words;
            a.details == b.details && one.eq(other)
        };
        let (now, then) = (self.parts.len(), old.parts.len());
        let head = self.parts.iter().zip(&old.parts);
        let head = head.take_while(same).count();
        let tail = self.parts.iter().rev().zip(old.parts.iter().rev());
        let tail = tail.take(now.min(then) - head).take_while(same).count();
        let mut rooms = self.rooms.lock().unwrap();
        let mut old = old.rooms.lock().unwrap();
        rooms.sizes[..head].copy_from_slice(&old.sizes[..head]);
        rooms.sizes[now - tail..].copy_from_slice(&old.sizes[then - tail..]);
        rooms.look = old.look.take();
        rooms.read = old.read;
        // Which part has the keyboard now shows once all were drawn.
        rooms.all_until = match old.focused {
            Some(_) => pass,
            None => old.all_until,
        };
    }

    /// Reads the pictures that are not `given` yet, and keeps the others there. `read` gives the
    /// bytes of one by its path. One that cannot be read is remembered without its state, so
    /// that it is read once there is a file.
    pub(crate) fn give_pictures(
        &self,
        ctx: &Context,
        given: &mut HashMap<String, Link>,
        read: impl Fn(&Path) -> Option<(Vec<u8>, Option<Revision>)>,
    ) {
        let seen = ctx.cumulative_pass_nr();
        for (uri, path) in &self.pictures {
            if let Some(link) = given.get_mut(uri) {
                link.seen = seen;
                continue;
            }
            #[cfg(test)]
            crate::watch::ASKED.set(crate::watch::ASKED.get() + 1);
            let revision = read(path).and_then(|(bytes, revision)| {
                ctx.include_bytes(uri.clone(), bytes);
                revision
            });
            let path = path.clone();
            let link = Link {
                path,
                revision,
                seen,
            };
            given.insert(uri.clone(), link);
            self.rooms.lock().unwrap().read += 1;
        }
    }

    /// Draws the document and tells where each section stands. Scrolls to the one that
    /// `scroll_to` names.
    pub(super) fn draw(
        &self,
        ui: &mut Ui,
        page: Page,
        cache: &mut CommonMarkCache,
        scroll_to: Option<usize>,
    ) -> Vec<Rect> {
        let mut rooms = self.rooms.lock().unwrap();
        // Find and the notes measure it somewhere else, all of it.
        let measured = page.measured(ui);
        let all = measured || rooms.need_all(ui, page);
        let gap = ui.spacing().item_spacing.y;
        let mut stand = vec![Rect::NOTHING; self.sections.len()];
        let mut rects = Vec::with_capacity(self.parts.len());
        for (at, part) in self.parts.iter().enumerate() {
            let from = ui.cursor().min;
            let known = rooms.sizes[at].filter(|(_, settled)| *settled && !part.moves);
            let held = rooms.focused == Some(at);
            let away = known
                .map(|(size, _)| Rect::from_min_size(from, size))
                .filter(|rect| !all && !held && !ui.clip_rect().intersects(*rect));
            let rect = if let Some(rect) = away {
                // What is drawn after it gets the IDs it would have had.
                ui.advance_cursor_after_rect(rect);
                // A screen reader still finds what the document says, and can scroll there.
                let id = ui.id().with(("markdown-part", at));
                let words = ui.interact(rect, id, Sense::hover());
                words.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, part.words()));
                rect
            } else {
                let page = Page {
                    first: part.details,
                    ..page
                };
                let drawn = page.show_events(ui, cache, part.events.clone(), part.tables);
                #[cfg(test)]
                LAID_OUT.set(LAID_OUT.get() + 1);
                if !measured {
                    let size = drawn.rect.size();
                    let same = |(last, _): (Vec2, _)| (last - size).abs().max_elem() < 0.1;
                    rooms.sizes[at] = Some((size, rooms.sizes[at].is_some_and(same)));
                }
                drawn.rect
            };
            if part.goes_on {
                // They are lines of one section, not two of them.
                ui.add_space(-gap);
            }
            if scroll_to == Some(part.section) && stand[part.section] == Rect::NOTHING {
                let line = Rect::from_x_y_ranges(ui.max_rect().x_range(), from.y..=from.y + 40.0);
                ui.scroll_to_rect(line, Some(egui::Align::TOP));
            }
            stand[part.section] = stand[part.section].union(rect);
            rects.push(rect);
        }
        if !measured {
            rooms.hold(ui, &rects);
        }
        stand
    }
}

fn cut(events: Events<'static>, sections: &[Section], size: usize) -> Vec<Part> {
    let (mut details, mut tables) = (0, 0);
    let mut parts = vec![];
    let ends = sections.iter().skip(1).map(|section| section.first);
    let ends: Vec<usize> = ends.chain([events.len()]).collect();
    let (mut events, mut taken) = (events.into_iter(), 0);
    for (number, (section, end)) in sections.iter().zip(ends).enumerate() {
        let begin = |details, tables| Part {
            section: number,
            events: vec![],
            details,
            tables,
            moves: false,
            goes_on: false,
        };
        let mut part = begin(details, tables);
        let (mut depth, mut from) = (0, section.at);
        let mut own = events.by_ref().take(end - taken).peekable();
        taken = end;
        while let Some((event, span)) = own.next() {
            depth += html::step(&event);
            details += usize::from(html::section(&event).is_some());
            tables += usize::from(matches!(event, Event::Start(Tag::Table(_))));
            part.moves |= matches!(event, Event::Start(Tag::Image { .. }))
                || matches!(&event, Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(lang))) if super::diagrams::fence(Some(lang)));
            let next = own
                .peek()
                .filter(|(next, _)| depth == 0 && span.end >= from + size && can_cut(&event, next));
            let goes_on = next.is_some();
            let to = span.end;
            part.events.push((event, span));
            if goes_on {
                // Nothing to draw: only the last block of a document leaves its line open.
                let nothing = [Event::Start(Tag::Emphasis), Event::End(TagEnd::Emphasis)];
                part.events.extend(nothing.map(|event| (event, to..to)));
                part.goes_on = true;
                parts.push(std::mem::replace(&mut part, begin(details, tables)));
                from = to;
            }
        }
        parts.push(part);
    }
    parts
}

impl Part {
    fn words(&self) -> String {
        let words = self.events.iter().filter_map(|(event, _)| match event {
            Event::Text(text) | Event::Code(text) => Some(&**text),
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableCell,
            ) => Some(" "),
            _ => None,
        });
        words.collect::<String>().trim().to_owned()
    }
}

impl Rooms {
    /// Whether this frame needs the parts out of view, too, for the keyboard to go to what they
    /// hold. A selection does not: egui ends one when an end of it is scrolled out of view.
    fn need_all(&mut self, ui: &Ui, page: Page) -> bool {
        let look = Look::of(ui, page.unfold);
        if !self.look.as_ref().is_some_and(|last| last.is(&look)) {
            self.sizes.fill(None);
        }
        self.look = Some(look);
        let (tab, arrow) = ui.input(|i| {
            let arrows = [
                Key::ArrowUp,
                Key::ArrowDown,
                Key::ArrowLeft,
                Key::ArrowRight,
            ];
            let arrow = arrows.into_iter().any(|key| i.key_pressed(key));
            (i.key_pressed(Key::Tab), arrow)
        });
        // In the source it is a character.
        let tab = tab && !ui.memory(|m| m.has_focus(page.id.with("source")));
        let pass = ui.ctx().cumulative_pass_nr();
        if tab || arrow && self.focused.is_some() {
            // egui says where an arrow leads in the next frame.
            self.all_until = pass + 2;
        }
        pass <= self.all_until
    }

    /// Notes which of the parts, that stand at `rects`, has the keyboard.
    fn hold(&mut self, ui: &Ui, rects: &[Rect]) {
        let focused = ui.memory(|m| m.focused());
        // Its response is not asked for, as that takes the keyboard away while a button is
        // pressed.
        let focused = focused.and_then(|id| {
            let ctx = ui.ctx();
            ctx.viewport(|viewport| viewport.this_pass.widgets.get(id).copied())
        });
        self.focused = focused
            .filter(|focused| focused.layer_id == ui.layer_id())
            .and_then(|focused| {
                let at = focused.rect.center();
                rects.iter().position(|rect| rect.contains(at))
            });
    }
}

#[cfg(test)]
mod tests;
