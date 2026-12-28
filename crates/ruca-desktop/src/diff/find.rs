//! Find in a diff, on both of its sides: in the tab of one file, or in all files of a page. The
//! bar, its options and its keys are the editor's. A worker thread searches, some files at a
//! time and those next to the view first, so the window stays fluid with thousands of them.
use super::{Card, DiffView, Line, classify, pick, preferences, projection::Projection};
use crate::{
    controls,
    find::{self, Ask, Find, Step, drawn::InCard},
    job::Job,
    theme,
};
use eframe::egui::{
    self, Context, Id, Key, Modifiers, Popup, Pos2, Rangef, Rect, ScrollArea, Shape, Ui,
    epaint::text::PlacedRow,
};
use std::{
    collections::HashMap,
    io,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// shortcut: a query that finds more ends here, as Monaco's does. Count the rest without their
/// places to lift it.
const MOST: usize = 100_000;
/// The text searched at a time. Between two the window says how far the search is.
const BATCH: usize = 2 * 1024 * 1024;
/// shortcut: past this much text the files read for a search are read again for the next query.
/// Search them where Git keeps them to lift it.
const KEPT: usize = 32 * 1024 * 1024;

/// A patch as it is searched.
pub(super) struct Source {
    id: Id,
    text: String,
    /// Only a part of the file's diff.
    truncated: bool,
    whitespace: bool,
    rows: Vec<Row>,
}

/// A line of the file, in the order they are shown.
struct Row {
    line: u32,
    /// Its bytes without the marker, which is one character or none.
    body: Range<usize>,
    marker: u32,
    kind: Line,
    /// Of a line that only its indentation changed: how wide that is now, and was before.
    indented: Option<[u32; 2]>,
    /// The line of the patch that such a one was before.
    old: Option<u32>,
}

impl Source {
    /// What a worker does with a patch, before it can be searched.
    pub fn new(text: String, truncated: bool, whitespace: bool) -> Self {
        let kinds = classify(&text);
        let mut ends = 0;
        let lines: Vec<_> = (text.split_inclusive('\n'))
            .map(|line| {
                ends += line.len();
                (ends - line.len(), line)
            })
            .collect();
        let indent = |line: &str| {
            let body = super::ink::body(line);
            body.chars().take_while(|c| c.is_whitespace()).count() as u32
        };
        let rows = Projection::new(&text, &kinds, whitespace)
            .lines(&kinds)
            .map(|(at, old)| {
                let (start, line) = lines[at];
                let marker = u32::from(line.starts_with(['+', '-', ' ']));
                let start = start + marker as usize;
                Row {
                    line: at as u32,
                    body: start..start + super::ink::body(line).len(),
                    marker,
                    kind: old.map_or(kinds[at], |_| Line::Context),
                    indented: old.map(|old| [indent(line), indent(lines[old].1)]),
                    old: old.map(|old| old as u32),
                }
            })
            .collect();
        Self {
            id: Id::new(&text),
            truncated,
            whitespace,
            rows,
            text,
        }
    }

    /// The cards in the order they are shown: each with the row it stands below, counted from
    /// one, and the line of the patch that is. Those with neither stand above all lines.
    fn placed<'a>(&self, cards: &'a [Card]) -> Vec<(u32, u32, &'a Card)> {
        if cards.is_empty() {
            return vec![];
        }
        let places = pick::places(&self.text, &classify(&self.text));
        let mut placed: Vec<_> = (cards.iter())
            .map(|card| {
                let line = card.under.and_then(|at| places.get(&at)).copied();
                let line = line.unwrap_or(0) as u32;
                let row = |row: &Row| row.line == line || row.old == Some(line);
                let row = self.rows.iter().position(row).map_or(0, |at| at as u32 + 1);
                (row, line, card)
            })
            .collect();
        // Those below the line as it was come after those below the same line as it is.
        placed.sort_by_key(|(row, line, _)| {
            let shown = row.checked_sub(1).map(|at| self.rows[at as usize].line);
            (*row, shown.is_some_and(|shown| shown != *line))
        });
        placed
    }

    /// Finds at most `room` matches, in the lines and in what is said between them.
    fn search(&self, pattern: &regex::Regex, turn: u64, room: usize, cards: &[Card]) -> Found {
        let mut hits = vec![];
        let mut lines = HashMap::new();
        let mut cards = (1..).zip(self.placed(cards)).peekable();
        let mut said = |hits: &mut Vec<Hit>, below: u32| {
            while let Some((order, (row, line, card))) = cards.next_if(|(_, card)| card.0 <= below)
            {
                let found = card.said.iter().flat_map(|text| pattern.find_iter(text));
                let found = found.filter(|m| !m.is_empty()).take(room - hits.len());
                hits.extend((0..).zip(found).map(|(at, _)| Hit {
                    row,
                    line,
                    old: None,
                    new: None,
                    len: 0,
                    said: Some(Said {
                        order,
                        key: card.key,
                        at,
                    }),
                }));
            }
        };
        said(&mut hits, 0);
        for (at, row) in self.rows.iter().enumerate() {
            let body = &self.text[row.body.clone()];
            let (first, mut byte, mut column) = (hits.len(), 0, row.marker);
            let left = room - first;
            for m in pattern.find_iter(body).filter(|m| !m.is_empty()).take(left) {
                column += body[byte..m.start()].chars().count() as u32;
                let old = match (row.kind, row.indented) {
                    (Line::Added, _) => None,
                    // What was indented otherwise is not the same text.
                    (_, Some([now, was])) => (column - row.marker)
                        .checked_sub(now)
                        .map(|at| at + was + 1),
                    _ => Some(column),
                };
                let len = m.as_str().chars().count() as u32;
                hits.push(Hit {
                    row: at as u32 + 1,
                    line: row.line,
                    old,
                    new: (row.kind != Line::Removed).then_some(column),
                    len,
                    said: None,
                });
                (byte, column) = (m.end(), column + len);
            }
            if hits.len() > first {
                lines.insert(row.line as usize, first..hits.len());
            }
            said(&mut hits, at as u32 + 1);
            if hits.len() == room {
                break;
            }
        }
        Found {
            id: self.id,
            turn,
            truncated: self.truncated,
            hits,
            lines,
        }
    }
}

/// A match in a card below a line.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Said {
    /// The card's place among those of the file, from one on.
    order: u32,
    key: u64,
    /// The match's place in it.
    at: u32,
}

/// A match, in one line of the patch or in what is said below it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Hit {
    /// Its line's place among those of the file, from one on. Zero is above them all.
    row: u32,
    pub line: u32,
    /// The character it starts at on each side that has it, counted with the marker.
    old: Option<u32>,
    new: Option<u32>,
    len: u32,
    said: Option<Said>,
}

/// A place in a file: that of a line among its own ones, then of a card below it or zero for the
/// line itself, and that of a character or of a match in the card.
type Point = (u32, u32, u32);

impl Hit {
    fn key(&self) -> Point {
        match self.said {
            Some(said) => (self.row, said.order, said.at),
            None => (self.row, 0, self.new.or(self.old).unwrap_or(0)),
        }
    }

    /// The card it is in.
    pub fn card(&self) -> Option<u64> {
        self.said.map(|said| said.key)
    }

    /// The characters of it on the old side, on the new side, or where one column has both.
    fn chars(&self, side: Option<usize>) -> Option<Range<usize>> {
        let start = match side {
            Some(0) => self.old,
            Some(_) => self.new,
            None => self.new.or(self.old),
        }?;
        Some(start as usize..(start + self.len) as usize)
    }
}

/// A match to go to, and the text it was found in.
#[derive(Clone, Copy)]
pub(super) struct Spot {
    pub hit: Hit,
    pub text: Id,
}

/// What one search found in one file.
pub(super) struct Found {
    id: Id,
    turn: u64,
    truncated: bool,
    hits: Vec<Hit>,
    /// Those of each line of the patch.
    lines: HashMap<usize, Range<usize>>,
}

/// What there is to search of a file.
pub(super) enum Text<'a> {
    /// Its patch as it is shown, that view's ID of it, and whether it is only a part.
    Shown(&'a str, Id, bool),
    /// It is read when its turn comes.
    Unread,
    /// It is read only when the user asks for it, or it could not be.
    Withheld,
    /// No line of its is in this diff.
    Nothing,
}

#[derive(Default)]
struct Part {
    source: Option<Arc<Source>>,
    found: Option<Arc<Found>>,
    failed: bool,
}

enum Input {
    Text(String, bool),
    Source(Arc<Source>),
}

/// The files a worker has in hand, as long as they are on the page and stay the same, and what
/// it makes of them.
type Work<T> = (Vec<Option<usize>>, Job<Vec<T>>);

/// How far a search is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tally {
    current: Option<usize>,
    total: usize,
    /// The files whose turn is still to come.
    left: usize,
    withheld: usize,
    /// Those searched as far as they are shown.
    truncated: usize,
    /// There are more files than the page lists, nobody knows how many.
    cut: bool,
}

enum Next {
    At(usize, Hit),
    /// This file has to be searched first.
    Waits(usize),
    Nowhere,
}

/// The search of a page of diffs.
#[derive(Default)]
pub(super) struct Search {
    find: Find,
    open: bool,
    /// The field is to get the keyboard.
    enter: bool,
    composing: bool,
    /// The query with its options, and whether white space at the ends of lines is shown.
    asked: Option<((String, [bool; 4]), bool)>,
    /// None while there is nothing to search for.
    pattern: Option<regex::Regex>,
    /// Counts the questions. A worker that sees a newer one stops.
    turn: Arc<AtomicU64>,
    parts: Vec<Part>,
    job: Option<Work<(Arc<Source>, Found)>>,
    reads: Vec<Work<io::Result<Source>>>,
    /// The match gone to last, and its file.
    at: Option<(usize, Hit)>,
    /// Without one, the place to go on from.
    from: Option<(usize, Point)>,
    /// The steps that wait for a file.
    steps: isize,
    /// The match gone to is to be brought into view sideways.
    pub sideways: bool,
    /// The match gone to is in a card, which is not drawn yet with it.
    pub going: bool,
    /// Nothing had the keyboard in the last frame.
    free: bool,
    /// The files of the comparison that the page does not list, and whether there are others
    /// that nobody counted.
    pub unlisted: (usize, bool),
}

/// The field of the bar drawn by `ui`.
pub(super) fn field(ui: &Ui) -> Id {
    ui.id().with("find-in-diff")
}

fn front() -> Id {
    Id::new("find-in-front-diff")
}

/// Notes that the bar with this field is open in the diff in front, in this frame, and whether
/// nothing has the keyboard.
pub(crate) fn note_open(ctx: &Context, field: Id, free: bool) {
    let mark = (field, free, ctx.cumulative_pass_nr());
    ctx.data_mut(|d| d.insert_temp(front(), mark));
}

fn noted(ctx: &Context) -> Option<(Id, bool)> {
    let (field, free, pass) = ctx.data(|d| d.get_temp::<(Id, bool, u64)>(front()))?;
    (pass + 1 >= ctx.cumulative_pass_nr()).then_some((field, free))
}

/// The field of the open bar in the diff in front, for the keys that are read before that is
/// drawn.
pub(crate) fn open_field(ctx: &Context) -> Option<Id> {
    noted(ctx).map(|(field, _)| field)
}

/// Whether Escape closes that bar, for what is drawn before it and closes by the key as well.
pub(crate) fn takes_escape(ctx: &Context) -> bool {
    let had = |field| ctx.memory(|m| m.had_focus_last_frame(field));
    noted(ctx).is_some_and(|(field, free)| free || had(field))
}

impl Search {
    /// For a page that takes the place of this one.
    pub fn again(self) -> Self {
        Self {
            find: self.find,
            open: self.open,
            composing: self.composing,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn busy(&self) -> bool {
        self.job.is_some() || !self.reads.is_empty() || self.steps != 0
    }

    /// How many files are kept to be searched again.
    #[cfg(test)]
    pub fn kept(&self) -> usize {
        let kept = self.parts.iter().filter(|part| part.source.is_some());
        kept.count()
    }

    /// Drops the steps that wait for a file.
    pub fn stop(&mut self) {
        (self.steps, self.going) = (0, false);
    }

    /// Other things are said between the lines of a file than those that were searched.
    pub fn cards_changed(&mut self, i: usize) {
        if let Some(part) = self.parts.get_mut(i) {
            part.found = None;
        }
        for file in self.job.iter_mut().flat_map(|(files, _)| files) {
            *file = file.filter(|file| *file != i);
        }
    }

    /// What a card of a file is to mark in its texts.
    pub fn in_card(&self, i: usize, key: u64) -> Option<InCard> {
        let pattern = self.pattern.clone().filter(|_| self.open)?;
        let at = self.at.filter(|(at, _)| *at == i);
        let said = at.and_then(|(_, hit)| hit.said);
        let current = said.filter(|said| said.key == key);
        let asked = Id::new(self.find.asked());
        Some(InCard::new(
            pattern,
            asked,
            current.map(|said| said.at as usize),
            self.going,
        ))
    }

    fn turn(&self) -> u64 {
        self.turn.load(Ordering::Relaxed)
    }

    /// What was found in a file, if this is still what is asked for.
    fn found(&self, i: usize) -> Option<&Arc<Found>> {
        let found = self.parts.get(i)?.found.as_ref()?;
        (self.pattern.is_some() && found.turn == self.turn()).then_some(found)
    }

    /// How many matches there are in the files before `i`.
    fn count(&self, i: usize) -> usize {
        let found = (0..i).filter_map(|i| self.found(i));
        found.map(|found| found.hits.len()).sum()
    }

    /// The matches of a file for its view, if they were found in the text `id` that it has, and
    /// the current one.
    pub fn matches(&self, i: usize, id: Id) -> Matches {
        let found = self.found(i).filter(|found| self.open && found.id == id);
        let found = found.cloned();
        let current = found.as_ref().and_then(|found| self.current(i, found));
        Matches {
            sideways: self.sideways && current.is_some(),
            found,
            current,
        }
    }

    fn current(&self, i: usize, found: &Found) -> Option<usize> {
        let (_, hit) = self.at.filter(|(at, _)| *at == i)?;
        let at = found.hits.binary_search_by_key(&hit.key(), Hit::key).ok()?;
        (found.hits[at] == hit).then_some(at)
    }

    /// Whether a file is still going to be searched.
    fn pending(&self, i: usize, text: &Text, full: bool) -> bool {
        let part = &self.parts[i];
        self.pattern.is_some()
            && self.found(i).is_none()
            && !part.failed
            && !full
            && (part.source.is_some() || matches!(text, Text::Shown(..) | Text::Unread))
    }

    fn tally<'a>(&self, text: &impl Fn(usize) -> Text<'a>) -> Tally {
        let total = self.count(self.parts.len());
        let mut tally = Tally {
            total,
            withheld: self.unlisted.0,
            cut: self.unlisted.1,
            ..Default::default()
        };
        if self.pattern.is_none() {
            return tally;
        }
        if let Some((i, _)) = self.at
            && let Some(at) = self.found(i).and_then(|found| self.current(i, found))
        {
            tally.current = Some(self.count(i) + at);
        }
        for i in 0..self.parts.len() {
            match self.found(i) {
                Some(found) => tally.truncated += usize::from(found.truncated),
                None if self.pending(i, &text(i), total >= MOST) => tally.left += 1,
                None => tally.withheld += usize::from(!matches!(text(i), Text::Nothing)),
            }
        }
        tally
    }

    /// Takes the keys of a frame, and draws the bar while it is open. `ui` gives the whole width
    /// of the page. Reports whether there is something to search for.
    pub fn show<'a>(
        &mut self,
        ui: &mut Ui,
        active: bool,
        count: usize,
        text: &impl Fn(usize) -> Text<'a>,
    ) -> bool {
        let (ctx, input) = (ui.ctx().clone(), field(ui));
        let ask = active.then(|| find::asked(&ctx, input)).flatten();
        // What an input method composes would be lost with another selection.
        let ask = ask.filter(|_| !self.composing);
        let waited = self.steps;
        match ask {
            Some(Ask::Step(steps)) if !self.find.query.is_empty() => self.steps += steps,
            Some(_) => self.enter = true,
            None => {}
        }
        self.open |= ask.is_some();
        if !self.open {
            return false;
        }
        self.parts.resize_with(count, Default::default);
        self.collect(text);
        if !active {
            ctx.memory_mut(|m| m.surrender_focus(input));
            self.composing = false;
        } else if std::mem::take(&mut self.enter) {
            find::enter(&ctx, input, &self.find.query);
        }
        let keyboard =
            active && ctx.memory(|m| m.top_modal_layer().is_none()) && !Popup::is_any_open(&ctx);
        let focused = ctx.memory(|m| m.focused());
        // The key that ends a drag over the lines is not for the bar, and egui has taken the
        // keyboard from another field already when it gets here.
        let free = keyboard && focused.is_none() && !ui.input(|i| i.pointer.any_down());
        let unused = std::mem::replace(&mut self.free, free) && free;
        let typing = keyboard
            && (focused == Some(input) || free && ctx.memory(|m| m.had_focus_last_frame(input)));
        let composing = controls::ime_navigation(ui, &mut self.composing, typing);
        let mut close = (typing || unused)
            && !composing
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if typing && !composing {
            if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter)) {
                self.steps -= 1;
            } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                self.steps += 1;
            }
        }
        let tally = self.tally(text);
        let valid = self.pattern.is_some();
        let fill = theme::palette(&ctx).card;
        controls::bar(ui, 30.0, 8.0, fill, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let (field, pressed) = self.find.row(ui, input, "Find in diff", |find| {
                match tally {
                    _ if find.query.is_empty() => String::new(),
                    _ if !valid && find.regex && find.pattern().is_err() => find::INVALID.into(),
                    Tally {
                        current: Some(at),
                        total,
                        ..
                    } => format!("{} of {total}", at + 1),
                    // Never while a file is left out.
                    Tally {
                        total: 0,
                        left: 0,
                        withheld: 0,
                        truncated: 0,
                        cut: false,
                        ..
                    } if valid => "No results".into(),
                    Tally { total, .. } => format!("{total} found"),
                }
            });
            controls::keep_ime_focus(&field, self.composing);
            match pressed {
                Some(Step::Next) => self.steps += 1,
                Some(Step::Previous) => self.steps -= 1,
                Some(_) => close = true,
                None => {}
            }
            // One file is searched in a moment.
            let slow = count > 1 || tally.left == 0;
            if let Some((said, why)) = tally.missing().filter(|_| valid && slow) {
                let said = egui::RichText::new(said).size(12.0).weak();
                let label = ui.add(egui::Label::new(said).truncate().selectable(false));
                label.on_hover_text(why);
            }
        });
        if close {
            // Nothing has the keyboard then, as before.
            ctx.memory_mut(|m| m.surrender_focus(input));
            self.turn.fetch_add(1, Ordering::Relaxed);
            let find = std::mem::take(&mut self.find);
            (*self, self.find) = (Self::default(), find);
            ctx.request_repaint();
            return false;
        }
        if active {
            note_open(&ctx, input, self.free);
        }
        let asked = Some((self.find.asked(), preferences::show_whitespace(&ctx)));
        if self.asked != asked {
            self.asked = asked;
            self.turn.fetch_add(1, Ordering::Relaxed);
            let pattern = self.find.pattern().ok();
            self.pattern = pattern.filter(|_| !self.find.query.is_empty());
            // It goes on from there, where the match may still be one.
            let from = self.at.take().map(|(i, hit)| (i, hit.key()));
            self.from = from.or(self.from);
            self.steps -= waited;
            ctx.request_repaint();
            for part in &mut self.parts {
                part.found = None;
            }
        }
        if self.pattern.is_none() {
            self.steps = 0;
        }
        self.pattern.is_some()
    }

    /// Takes what the workers have done, unless a file is shown with another text by now.
    fn collect<'a>(&mut self, text: &impl Fn(usize) -> Text<'a>) {
        let holds = |i, id| !matches!(text(i), Text::Shown(_, shown, _) if shown != id);
        self.reads.retain(|(files, job)| {
            let Some(result) = job.poll() else {
                return true;
            };
            let mut sources = result.unwrap_or_default().into_iter();
            for i in files {
                let source = sources.next();
                match (i, source) {
                    (Some(i), Some(Ok(source))) if holds(*i, source.id) => {
                        self.parts[*i].source = Some(Arc::new(source));
                    }
                    (None, _) | (_, Some(Ok(_))) => {}
                    (Some(i), _) => self.parts[*i].failed = true,
                }
            }
            false
        });
        let Some((files, job)) = &self.job else {
            return;
        };
        let Some(result) = job.poll() else {
            return;
        };
        let Ok(done) = result else {
            // The worker died in one of them.
            for i in files.iter().flatten() {
                self.parts[*i].failed = true;
            }
            self.job = None;
            return;
        };
        let done = files.clone().into_iter().zip(done);
        self.job = None;
        let kept = self.parts.iter().filter_map(|part| part.source.as_ref());
        let kept: usize = kept.map(|source| source.text.len()).sum();
        for (i, (source, found)) in done {
            let Some(i) = i.filter(|i| holds(*i, source.id)) else {
                continue;
            };
            // The cards before the match gone to can be others now, or its own one is gone.
            if let Some((_, hit)) = self.at.filter(|(at, _)| *at == i)
                && let Some(said) = hit.said
            {
                let same = |hit: &&Hit| {
                    let other = hit.said.map(|said| (said.key, said.at));
                    other == Some((said.key, said.at))
                };
                self.from = Some((i, hit.key()));
                self.at = found.hits.iter().find(same).map(|hit| (i, *hit));
            }
            let part = &mut self.parts[i];
            part.source = (kept <= KEPT).then_some(source);
            part.found = Some(Arc::new(found));
        }
    }

    /// Has the next files searched, in this order.
    pub fn work<'a>(
        &mut self,
        ctx: &Context,
        order: impl Iterator<Item = usize>,
        text: &impl Fn(usize) -> Text<'a>,
        cards: &impl Fn(usize) -> Vec<Card>,
    ) {
        let total = self.count(self.parts.len());
        let (Some(pattern), None) = (&self.pattern, &self.job) else {
            return;
        };
        let (mut size, mut batch) = (0, vec![]);
        for i in order {
            let known = text(i);
            if size >= BATCH || !self.pending(i, &known, total >= MOST) {
                continue;
            }
            let input = match (&self.parts[i].source, known) {
                (Some(source), _) => Input::Source(source.clone()),
                (None, Text::Shown(text, _, truncated)) => Input::Text(text.to_owned(), truncated),
                _ => continue,
            };
            size += match &input {
                Input::Text(text, _) => text.len(),
                Input::Source(source) => source.text.len(),
            };
            batch.push((Some(i), (input, cards(i))));
        }
        if batch.is_empty() {
            return;
        }
        let (files, batch): (Vec<_>, Vec<_>) = batch.into_iter().unzip();
        let (pattern, turn, now) = (pattern.clone(), self.turn.clone(), self.turn());
        let whitespace = preferences::show_whitespace(ctx);
        let job = Job::start(ctx, move || {
            let mut room = MOST - total;
            let mut done = vec![];
            for (input, cards) in batch {
                if turn.load(Ordering::Relaxed) != now || room == 0 {
                    break;
                }
                let source = match input {
                    Input::Text(text, cut) => Arc::new(Source::new(text, cut, whitespace)),
                    Input::Source(source) if source.whitespace == whitespace => source,
                    Input::Source(source) => {
                        let text = source.text.clone();
                        Arc::new(Source::new(text, source.truncated, whitespace))
                    }
                };
                let found = source.search(&pattern, now, room, &cards);
                room -= found.hits.len();
                done.push((source, found));
            }
            Ok(done)
        });
        self.job = Some((files, job));
    }

    /// The next files to read for the search, in this order, at most `count`.
    pub fn unread<'a>(
        &self,
        order: impl Iterator<Item = usize>,
        text: &impl Fn(usize) -> Text<'a>,
        count: usize,
    ) -> Vec<usize> {
        let full = self.count(self.parts.len()) >= MOST;
        let wanted = |i: &usize| {
            let known = text(*i);
            matches!(known, Text::Unread)
                && self.parts[*i].source.is_none()
                && self.pending(*i, &known, full)
                && !self
                    .reads
                    .iter()
                    .any(|(files, _)| files.contains(&Some(*i)))
        };
        order.filter(wanted).take(count).collect()
    }

    pub fn reads(&mut self, files: Vec<usize>, job: Job<Vec<io::Result<Source>>>) {
        self.reads
            .push((files.into_iter().map(Some).collect(), job));
    }

    /// The file a step waits for, and whether it goes forward.
    pub fn waits<'a>(&self, text: &impl Fn(usize) -> Text<'a>) -> Option<(usize, bool)> {
        let forward = self.steps > 0;
        match self.next(self.from.filter(|_| self.steps != 0)?, forward, text) {
            Next::Waits(i) => Some((i, forward)),
            _ => None,
        }
    }

    fn next<'a>(
        &self,
        (section, key): (usize, Point),
        forward: bool,
        text: &impl Fn(usize) -> Text<'a>,
    ) -> Next {
        let count = self.parts.len();
        let full = self.count(count) >= MOST;
        // The last is the file it began in, for what is on the other side of that place.
        for step in 0..=count {
            let back = count - step % count;
            let i = (section + if forward { step } else { back }) % count;
            let Some(found) = self.found(i) else {
                if self.pending(i, &text(i), full) {
                    return Next::Waits(i);
                }
                continue;
            };
            let hits = &found.hits;
            let hit = match (step, forward) {
                (0, true) => {
                    let current = self.at.is_some_and(|(at, hit)| at == i && hit.key() == key);
                    let behind = |hit: &Hit| hit.key() < key || current && hit.key() == key;
                    hits.get(hits.partition_point(behind))
                }
                (0, false) => hits[..hits.partition_point(|hit| hit.key() < key)].last(),
                (_, true) => hits.first(),
                (_, false) => hits.last(),
            };
            if let Some(hit) = hit {
                return Next::At(i, *hit);
            }
        }
        Next::Nowhere
    }

    /// Takes the steps asked for, up to a file that has to be searched first. `top` is the place
    /// at the top of the view, where the first of them begins. Reports the match gone to.
    pub fn step<'a>(
        &mut self,
        top: impl FnOnce() -> (usize, Point),
        text: &impl Fn(usize) -> Text<'a>,
    ) -> Option<(usize, Spot)> {
        if self.steps == 0 || self.parts.is_empty() {
            return None;
        }
        let at = self.at.map(|(i, hit)| (i, hit.key())).or(self.from);
        let mut from = at.unwrap_or_else(top);
        let mut gone = None;
        while self.steps != 0 {
            match self.next(from, self.steps > 0, text) {
                Next::At(i, hit) => {
                    self.steps -= self.steps.signum();
                    from = (i, hit.key());
                    (self.at, gone) = (Some((i, hit)), Some((i, hit)));
                }
                Next::Waits(_) => break,
                Next::Nowhere => self.steps = 0,
            }
        }
        self.from = Some(from);
        self.sideways |= gone.is_some();
        let (i, hit) = gone?;
        self.going = hit.said.is_some();
        let text = self.found(i)?.id;
        Some((i, Spot { hit, text }))
    }

    /// The files have other places in the list, and some other lines.
    pub fn moved(&mut self, to: impl Fn(&usize) -> Option<usize>, same: impl Fn(&usize) -> bool) {
        let count = self.parts.len();
        let now = |i: usize| to(&i).filter(|_| same(&i));
        let mut parts: Vec<Part> = vec![];
        for (i, part) in std::mem::take(&mut self.parts).into_iter().enumerate() {
            let Some(now) = now(i) else {
                continue;
            };
            if parts.len() <= now {
                parts.resize_with(now + 1, Default::default);
            }
            parts[now] = part;
        }
        self.parts = parts;
        let job = self.job.iter_mut().map(|(files, _)| files);
        for files in job.chain(self.reads.iter_mut().map(|(files, _)| files)) {
            for file in files {
                *file = file.and_then(now);
            }
        }
        // Without its file the search goes on from the next one that is left.
        let next = |i: usize| (i..count).find_map(|i| to(&i));
        self.from = (self.at.map(|(i, hit)| (i, hit.key())).or(self.from))
            .and_then(|(i, key)| Some((next(i)?, if to(&i).is_some() { key } else { (0, 0, 0) })));
        self.at = self.at.and_then(|(i, hit)| Some((to(&i)?, hit)));
    }

    /// Everything is read again, as it may have changed.
    pub fn outdate(&mut self) {
        (self.parts, self.job, self.reads) = (vec![], None, vec![]);
    }

    /// A file is shown with this text now. What was found in another one no longer holds.
    pub fn shown(&mut self, i: usize, text: Id) {
        if let Some(part) = self.parts.get_mut(i) {
            let id = part.found.as_ref().map(|found| found.id);
            let id = id.or(part.source.as_ref().map(|source| source.id));
            if part.failed || id.is_some_and(|id| id != text) {
                *part = Part::default();
            }
        }
    }
}

impl Tally {
    /// What a bar says of the files that are not searched, and why they are not.
    fn missing(&self) -> Option<(String, &'static str)> {
        let files = |count: usize| match count {
            1 => "1 file".to_owned(),
            count => format!("{count} files"),
        };
        if self.total >= MOST {
            return Some((
                format!("Only the first {MOST} matches are listed"),
                "Search for a longer text to see the others.",
            ));
        }
        if self.left > 0 {
            return Some((
                format!("{} not searched yet", files(self.left)),
                "The files are read one after the other.",
            ));
        }
        if self.withheld > 0 {
            return Some((
                format!("{} not searched", files(self.withheld)),
                "These are not listed, or their diff is not shown. Load it to search it.",
            ));
        }
        if self.cut {
            return Some((
                "Only the listed files are searched".to_owned(),
                "There are more changed files than this page lists.",
            ));
        }
        (self.truncated > 0).then(|| {
            (
                format!("{} searched in part", files(self.truncated)),
                "Only the first 256 KiB of a file's diff are shown and searched.",
            )
        })
    }
}

/// The matches a view paints.
#[derive(Default)]
pub(super) struct Matches {
    found: Option<Arc<Found>>,
    current: Option<usize>,
    /// The current one is to be brought into view sideways.
    pub sideways: bool,
}

impl Matches {
    /// Paints those in a row of the line `raw`, on one side or where one column has both. Beside
    /// the row are the characters of the line in the rows above it, and `clip` is what is seen.
    /// Reports where the current one is, in view or not.
    pub fn paint(
        &self,
        shapes: &mut Vec<Shape>,
        row: (&PlacedRow, usize),
        origin: Pos2,
        clip: Rect,
        (raw, side): (Option<usize>, Option<usize>),
    ) -> Option<Rect> {
        let found = self.found.as_ref()?;
        let line = found.lines.get(&raw?)?.clone();
        let hits = &found.hits[line.clone()];
        for (at, place) in find::in_view(row, origin, clip, hits, |hit| hit.chars(side)) {
            find::mark(shapes, place, self.current == Some(line.start + at));
        }
        let current = hits.get(self.current?.checked_sub(line.start)?)?;
        find::place(row, origin, &current.chars(side)?)
    }

    /// Scrolls the area around the lines sideways, as far as it takes to see the current match.
    pub fn follow(&self, ui: &Ui, current: Option<Rect>) {
        if let Some(rect) = current.filter(|_| self.sideways) {
            // For egui this height is in view however far the page is scrolled.
            let still = Rangef::point(ui.clip_rect().center().y);
            let place = Rect::from_x_y_ranges(rect.x_range().expand(30.0), still);
            ui.scroll_to_rect_animation(place, None, egui::style::ScrollAnimation::none());
        }
    }
}

impl DiffView {
    /// Where a line of the patch stands among those of the file, for what is found from there on.
    pub(super) fn row_of(&self, line: usize) -> Point {
        let rows = || self.projection.lines(&self.lines);
        let at = rows().position(|(raw, old)| raw == line || old == Some(line));
        match at {
            Some(at) => (at as u32 + 1, 0, 0),
            None if line == 0 => (0, 0, 0),
            // Another line stands below those before it, and what is said there.
            None => {
                let before = rows().filter(|(raw, _)| *raw < line).count();
                (before as u32, u32::MAX, 0)
            }
        }
    }

    /// How far down a match was laid out.
    pub(super) fn spot(&self, hit: &Hit) -> Option<f32> {
        let top = self.place(hit.line as usize)?;
        if self.split {
            return Some(top);
        }
        // A wrapped line has several rows.
        let rows = &self.galley.as_ref()?.3.rows;
        let first = rows.partition_point(|row| row.pos.y < top);
        let mut left = hit.chars(None)?.start;
        for row in rows.get(first..)? {
            if left < row.row.glyphs.len() || row.row.ends_with_newline {
                return Some(row.pos.y);
            }
            left -= row.row.glyphs.len();
        }
        Some(top)
    }

    /// The bar of a tab with one file, and the search in it. It goes to a match once the lines
    /// are laid out, and waits while they are not `shown`.
    pub(super) fn find(&mut self, ui: &mut Ui, active: bool, shown: bool) {
        self.gone = None;
        let (patch, id, cut) = (&self.text, self.id, self.truncated);
        let text = |_: usize| Text::Shown(patch, id, cut);
        let mut search = std::mem::take(&mut self.search);
        if search.show(ui, active, 1, &text) {
            search.work(ui.ctx(), 0..1, &text, &|_| vec![]);
            let top = || {
                let (_, offset) = self.place.unwrap_or_default();
                let line = self.line_at(offset - 8.0).map_or(0, |(line, _)| line);
                (0, self.row_of(line))
            };
            if shown {
                self.gone = search.step(top, &text).map(|(_, spot)| spot.hit);
            }
        }
        self.matches = search.matches(0, id);
        search.sideways = false;
        self.search = search;
    }

    /// Shows the line of the match gone to, whatever hid it.
    pub(super) fn show_match(&mut self, ui: &Ui, width: f32) {
        let Some(hit) = self.gone else { return };
        // F7 goes on from there, too.
        self.at = Some(hit.line as usize);
        if let Some(&(header, ..)) = self.files.first() {
            self.fold(header, false);
        }
        self.prepare(ui, width);
        if self.uncover(hit.line as usize) {
            self.prepare(ui, width);
        }
    }

    /// Goes on with the search of the patch before, in a tab of one file.
    pub(crate) fn keep_search(&mut self, old: &mut Self) {
        self.search = std::mem::take(&mut old.search);
        self.search.shown(0, self.id);
    }

    /// Scrolls the lines, which are `content` high, for the match gone to if it is out of view:
    /// to the middle.
    pub(super) fn at_match(&self, ui: &Ui, area: ScrollArea, content: f32) -> ScrollArea {
        let (row, offset) = self.place.unwrap_or_default();
        let height = ui.available_height();
        let spot = self.gone.as_ref().and_then(|hit| self.spot(hit));
        let Some(top) = spot.map(|spot| spot + 8.0) else {
            return area;
        };
        if (offset..=offset + height - row).contains(&top) {
            return area;
        }
        // Past the end it would show for one frame and then jump back.
        let end = (content + 16.0 - height).max(0.0);
        area.vertical_scroll_offset((top - height / 2.0).clamp(0.0, end))
    }
}

#[cfg(test)]
mod tests;
