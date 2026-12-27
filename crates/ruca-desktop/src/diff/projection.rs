//! Git owns the patch, paths, counts and note targets. Only the displayed
//! row order can change when leading/trailing whitespace is ignored.
use super::{File, Line, alignment, changes, hunk_counts, ink, sections, unchanged};
use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
};

#[derive(Clone, Copy)]
struct Row {
    raw: usize,
    // A whitespace-only replacement has one modified note target. The
    // original column still shows its own, unmodified indentation.
    old: Option<usize>,
}

fn raw(index: usize) -> Row {
    Row {
        raw: index,
        old: None,
    }
}

impl Row {
    fn kind(self, kinds: &[Line]) -> Line {
        if self.old.is_some() {
            Line::Context
        } else {
            kinds[self.raw]
        }
    }
}

/// A patch with more changed text than this gets no word marks.
const MARKED_PATCH: usize = 256 * 1024;

/// The changed words of each patch line that has any, as places in its body.
pub(super) type Marks = HashMap<usize, Vec<Range<usize>>>;

#[derive(Clone)]
pub(super) struct Projection {
    pub show_whitespace: bool,
    rows: Vec<Row>,
    starts: Vec<usize>,
}

pub(super) struct Shown {
    pub raw: Vec<usize>,
    pub text: String,
    pub kinds: Vec<Line>,
    pub originals: HashMap<usize, String>,
    pub folds: Vec<unchanged::Fold>,
    /// The rows that are room for a card, each with the place of that card.
    pub rooms: Vec<(usize, usize)>,
}

impl Shown {
    pub fn fold(&self, at: usize) -> Option<&unchanged::Fold> {
        let found = self.folds.binary_search_by_key(&at, |fold| fold.at).ok()?;
        Some(&self.folds[found])
    }

    pub fn room(&self, at: usize) -> Option<usize> {
        let found = self.rooms.binary_search_by_key(&at, |room| room.0).ok()?;
        Some(self.rooms[found].1)
    }
}

// Never infer removed records from a combined conflict or the missing
// tail of a truncated hunk. Newline markers belong to the preceding row.
fn marker(lines: &[&str], at: usize) -> bool {
    lines.get(at).is_some_and(|s| s.starts_with("\\ "))
}

fn ordinary(lines: &[&str], kinds: &[Line], header: usize) -> Option<usize> {
    let mut words = lines[header].split_ascii_whitespace();
    if words.next()? != "@@" {
        return None;
    }
    for sign in ['-', '+'] {
        words
            .next()?
            .strip_prefix(sign)?
            .split(',')
            .next()?
            .parse::<u32>()
            .ok()?;
    }
    if words.next()? != "@@" {
        return None;
    }
    let (mut old, mut new) = hunk_counts(lines[header])?;
    let mut at = header + 1;
    while old != 0 || new != 0 {
        let line = *lines.get(at)?;
        if !line.ends_with('\n') || line.contains('\u{fffd}') {
            return None;
        }
        match (kinds[at], line.as_bytes()[0]) {
            (Line::Removed, b'-') => old = old.checked_sub(1)?,
            (Line::Added, b'+') => new = new.checked_sub(1)?,
            (Line::Context, b' ') => {
                old = old.checked_sub(1)?;
                new = new.checked_sub(1)?;
            }
            _ => return None,
        }
        at += 1;
        if marker(lines, at) {
            at += 1;
        }
    }
    Some(at)
}

fn replacement(
    rows: &mut Vec<Row>,
    lines: &[&str],
    old: std::ops::Range<usize>,
    new: std::ops::Range<usize>,
) {
    let key = |at: usize| {
        let body = lines[at][1..].strip_suffix('\n').expect("complete hunk");
        // Preserve line-ending changes and an added or removed final newline.
        let (text, ending) = if marker(lines, at + 1) {
            (body, "")
        } else if let Some(text) = body.strip_suffix('\r') {
            (text, "\r\n")
        } else {
            (body, "\n")
        };
        (alignment::key(text, false), ending)
    };
    let mut push = |row: Row| {
        rows.push(row);
        if marker(lines, row.raw + 1) {
            rows.push(raw(row.raw + 1));
        }
    };
    let (mut i, mut j) = (old.start, new.start);
    while i < old.end && j < new.end && key(i) == key(j) {
        push(Row {
            raw: j,
            old: Some(i),
        });
        i += 1;
        j += 1;
    }
    let mut tail = 0;
    while i + tail < old.end
        && j + tail < new.end
        && key(old.end - tail - 1) == key(new.end - tail - 1)
    {
        tail += 1;
    }
    let (stop_i, stop_j) = (old.end - tail, new.end - tail);
    let left: Vec<_> = (i..stop_i).map(key).collect();
    let right: Vec<_> = (j..stop_j).map(key).collect();
    let (base_i, base_j) = (i, j);
    for (old_at, new_at) in alignment::matches(&left, &right)
        .into_iter()
        .map(|(a, b)| (base_i + a, base_j + b))
        .chain([(stop_i, stop_j)])
    {
        for at in (i..old_at).chain(j..new_at) {
            push(raw(at));
        }
        if old_at < stop_i {
            push(Row {
                raw: new_at,
                old: Some(old_at),
            });
            i = old_at + 1;
            j = new_at + 1;
        }
    }
    for n in 0..tail {
        push(Row {
            raw: stop_j + n,
            old: Some(stop_i + n),
        });
    }
}

impl Projection {
    pub fn new(text: &str, kinds: &[Line], show_whitespace: bool) -> Self {
        let mut rows = Vec::with_capacity(kinds.len());
        if show_whitespace {
            rows.extend((0..kinds.len()).map(raw));
        } else {
            let lines: Vec<_> = text.split_inclusive('\n').collect();
            let mut end = 0;
            let mut at = 0;
            while at < lines.len() {
                if kinds[at] == Line::Hunk {
                    end = ordinary(&lines, kinds, at).unwrap_or(at);
                }
                if at < end && kinds[at] == Line::Removed {
                    let first = at;
                    while at < end && kinds[at] == Line::Removed {
                        at += 1;
                    }
                    let old = first..at;
                    if marker(&lines, at) {
                        at += 1;
                    }
                    let added = at;
                    while at < end && kinds[at] == Line::Added {
                        at += 1;
                    }
                    if added < at {
                        replacement(&mut rows, &lines, old, added..at);
                        if marker(&lines, at) {
                            at += 1;
                        }
                    } else {
                        rows.extend((first..at).map(raw));
                    }
                } else {
                    rows.push(raw(at));
                    at += 1;
                }
            }
        }
        let starts = changes(&rows.iter().map(|r| r.kind(kinds)).collect::<Vec<_>>());
        Self {
            rows,
            starts,
            show_whitespace,
        }
    }

    /// The words that differ between the lines shown as replacing each other.
    pub fn marks(&self, text: &str, kinds: &[Line]) -> Marks {
        let source: Vec<_> = text.split_inclusive('\n').collect();
        let mut combined = false;
        let mut size = 0;
        let mut lines = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let (line, mut kind) = (source[row.raw], row.kind(kinds));
            if kind == Line::Hunk {
                combined = line.starts_with("@@@");
            }
            // A conflict's lines have several markers, and no one side to compare with.
            if combined {
                kind = Line::Context;
            }
            if matches!(kind, Line::Added | Line::Removed) {
                size += line.len();
            }
            lines.push((line, kind));
        }
        if size > MARKED_PATCH {
            return Marks::default();
        }
        let mut out = Marks::default();
        for ((row, (line, _)), mut words) in self.rows.iter().zip(&lines).zip(ink::marks(&lines)) {
            // Hidden whitespace is no change at either end of a line.
            let body = ink::body(line);
            let key = alignment::key(body, self.show_whitespace);
            let start = body.find(key).unwrap_or(0);
            for word in &mut words {
                *word = word.start.max(start)..word.end.min(start + key.len());
            }
            words.retain(|word| !word.is_empty());
            if !words.is_empty() {
                out.insert(row.raw, words);
            }
        }
        out
    }

    /// The lines that are a file's own, in the order they are shown, each with the line that
    /// stands in its place on the old side.
    pub fn lines<'a>(
        &'a self,
        kinds: &'a [Line],
    ) -> impl Iterator<Item = (usize, Option<usize>)> + 'a {
        let own = |row: &&Row| {
            let kind = kinds[row.raw];
            matches!(kind, Line::Context | Line::Added | Line::Removed)
        };
        self.rows.iter().filter(own).map(|row| (row.raw, row.old))
    }

    pub fn has_changes(&self) -> bool {
        !self.starts.is_empty()
    }

    /// The run of changes next to `from`, or the first one in this direction, by its first line
    /// and by one two lines above, for what leads up to it.
    pub fn next(&self, from: Option<usize>, forward: bool) -> Option<(usize, usize)> {
        let position = from.and_then(|raw| {
            self.rows
                .iter()
                .position(|row| row.raw == raw || row.old == Some(raw))
        });
        let next = match (position, forward) {
            (Some(at), true) => self.starts.iter().find(|&&i| i > at),
            (Some(at), false) => self.starts.iter().rev().find(|&&i| i < at),
            (None, true) => self.starts.first(),
            (None, false) => self.starts.last(),
        }?;
        Some((self.rows[*next].raw, self.rows[next.saturating_sub(2)].raw))
    }

    /// The same, starting over past either end.
    pub fn step(&self, from: Option<usize>, forward: bool) -> Option<(usize, usize)> {
        self.next(from, forward)
            .or_else(|| self.next(None, forward))
    }

    /// `opened` holds the unchanged lines shown again; `None` folds none at all. `cards` are
    /// the lines below which there is to be room for one.
    pub fn visible(
        &self,
        text: &str,
        lines: &[Line],
        files: &[File],
        folded: &BTreeSet<usize>,
        opened: Option<&[Range<usize>]>,
        cards: &[usize],
    ) -> Shown {
        let mut below: HashMap<usize, Vec<usize>> = HashMap::new();
        for (card, line) in cards.iter().enumerate() {
            below.entry(*line).or_default().push(card);
        }
        let mut rooms = vec![];
        let source: Vec<_> = text.split_inclusive('\n').collect();
        let runs = opened.map_or_else(Vec::new, |opened| {
            // A line changed only in its whitespace still says why the file is here, and one
            // that something was said about is shown.
            let anchor = |at: usize| {
                let row = self.rows[at];
                row.old.is_some()
                    || matches!(lines[row.raw], Line::Added | Line::Removed)
                    || below.contains_key(&row.raw)
            };
            let quiet = |at: usize| !anchor(at) && lines[self.rows[at].raw] == Line::Context;
            unchanged::runs(self.rows.len(), anchor, quiet, |at| {
                opened.iter().any(|o| o.contains(&self.rows[at].raw))
            })
        });
        let mut runs = runs.into_iter().peekable();
        let mut folds = vec![];
        let mut number = None;
        let mut kept = vec![];
        let mut shown = String::new();
        let mut kinds = vec![];
        let mut originals = HashMap::new();
        let mut skipping = false;
        let mut headers = files.iter().peekable();
        for (at, &row) in self.rows.iter().enumerate() {
            let kind = row.kind(lines);
            let new_line = number;
            match kind {
                Line::Hunk => number = unchanged::new_start(kind, source[row.raw]),
                Line::Added | Line::Context => number = number.map(|n: u32| n.saturating_add(1)),
                _ => {}
            }
            if headers.peek().is_some_and(|file| file.0 == row.raw) {
                headers.next();
                skipping = folded.contains(&row.raw);
            } else if skipping {
                continue;
            }
            while runs.peek().is_some_and(|run| run.end <= at) {
                runs.next();
            }
            if let Some(run) = runs.peek().filter(|run| run.contains(&at)) {
                if run.start == at {
                    let label = unchanged::label(run.len(), new_line);
                    shown.push_str(&label);
                    folds.push(unchanged::Fold {
                        at: kept.len(),
                        raw: row.raw..row.raw + run.len(),
                        label,
                    });
                    kept.push(row.raw);
                    kinds.push(Line::Meta);
                }
                continue;
            }
            let line = source[row.raw];
            if let Some(old) = row.old {
                originals.insert(kept.len(), format!(" {}", &source[old][1..]));
                shown.push(' ');
                shown.push_str(&line[1..]);
            } else if kind == Line::Meta
                && let Some(label) = sections::index_label(line)
            {
                shown.push_str(&label);
            } else {
                shown.push_str(line);
            }
            kept.push(row.raw);
            kinds.push(kind);
            if skipping || below.is_empty() {
                continue;
            }
            for line in [Some(row.raw), row.old].into_iter().flatten() {
                for card in below.get(&line).into_iter().flatten() {
                    if !shown.ends_with('\n') {
                        shown.push('\n');
                    }
                    rooms.push((kept.len(), *card));
                    shown.push_str(" \n");
                    kept.push(row.raw);
                    kinds.push(Line::Room);
                }
            }
        }
        Shown {
            raw: kept,
            text: shown,
            kinds,
            originals,
            folds,
            rooms,
        }
    }
}
