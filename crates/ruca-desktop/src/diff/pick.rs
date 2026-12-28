//! Pick lines of a single-file patch, as a GitHub review comment addresses them: a deleted
//! line by its old number, every other line of a hunk by its new number.
use super::{DiffView, Line, ranges::Surface};
use eframe::egui::{Key, PointerButton, Ui};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Position {
    pub line: u32,
    pub left: bool,
}

/// One line, or all from a first to a last one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lines {
    pub start: Option<Position>,
    pub end: Position,
}

impl Lines {
    pub fn name(self, path: &str) -> String {
        format!("{path}:{}", self.numbers())
    }

    pub fn numbers(self) -> String {
        let one = |at: Position| {
            let deleted = if at.left { " (deleted line)" } else { "" };
            format!("{}{deleted}", at.line)
        };
        let Self { start, end } = self;
        match start {
            None => one(end),
            Some(start) if start.left == end.left => {
                let deleted = if end.left { " (deleted lines)" } else { "" };
                format!("{}-{}{deleted}", start.line, end.line)
            }
            Some(start) => format!("{} to {}", one(start), one(end)),
        }
    }
}

struct Drag {
    anchor: usize,
    to: usize,
    side: Option<bool>,
}

#[derive(Default)]
pub(super) struct Picker {
    path: String,
    /// The old and the new number of each line of the patch.
    numbers: Vec<[Option<u32>; 2]>,
    drag: Option<Drag>,
    /// The lines a comment is being written for.
    pub chosen: Option<Lines>,
}

fn numbers(text: &str, kinds: &[Line]) -> Vec<[Option<u32>; 2]> {
    // The next old and new line numbers, unknown outside an ordinary hunk.
    let mut next = None;
    text.lines()
        .zip(kinds)
        .map(|(line, kind)| {
            let (old, new) = match kind {
                Line::Hunk => {
                    let start = |range: &str, sign| {
                        let range = range.strip_prefix(sign)?;
                        range.split(',').next()?.parse::<u32>().ok()
                    };
                    let mut ranges = line.strip_prefix("@@ ").unwrap_or_default().split(' ');
                    next = ranges
                        .next()
                        .and_then(|range| start(range, '-'))
                        .zip(ranges.next().and_then(|range| start(range, '+')));
                    return [None; 2];
                }
                Line::Meta | Line::Room => return [None; 2],
                _ => match &mut next {
                    Some(next) => next,
                    None => return [None; 2],
                },
            };
            let count = |number: &mut u32, on: bool| {
                on.then(|| std::mem::replace(number, number.saturating_add(1)))
            };
            [
                count(old, *kind != Line::Added),
                count(new, *kind != Line::Removed),
            ]
        })
        .collect()
}

/// The line of the patch at each number of either side.
fn by_position(numbers: &[[Option<u32>; 2]]) -> HashMap<Position, usize> {
    let numbered = |at, side: usize, line: Option<u32>| {
        let left = side == 0;
        Some((Position { line: line?, left }, at))
    };
    let lines = numbers.iter().enumerate();
    lines
        .flat_map(|(at, pair)| [numbered(at, 0, pair[0]), numbered(at, 1, pair[1])])
        .flatten()
        .collect()
}

/// The same for a patch that has no view yet.
pub(super) fn places(text: &str, kinds: &[Line]) -> HashMap<Position, usize> {
    by_position(&numbers(text, kinds))
}

impl DiffView {
    /// Offers a comment on the lines of this patch of `path`. The choice is left in `picked`.
    pub(super) fn commentable(&mut self, path: &str) {
        self.picker = Some(Picker {
            path: path.to_owned(),
            numbers: numbers(&self.text, &self.lines),
            ..Default::default()
        });
    }
}

impl Picker {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn places(&self) -> HashMap<Position, usize> {
        by_position(&self.numbers)
    }

    fn position(&self, at: usize) -> Option<Position> {
        let (line, left) = match *self.numbers.get(at)? {
            [_, Some(new)] => (new, false),
            [Some(old), None] => (old, true),
            [None, None] => return None,
        };
        Some(Position { line, left })
    }

    /// The comment's lines between two lines of the patch, whichever comes first.
    fn lines(&self, a: usize, b: usize) -> Option<Lines> {
        let first = a.min(b);
        let end = self.position(a.max(b))?;
        let mut start = self.position(first)?;
        // An unchanged line has an old number too, so that both ends are on one side.
        if let ([Some(line), Some(_)], true) = (self.numbers[first], end.left) {
            start = Position { line, left: true };
        }
        let start = (start != end).then_some(start);
        Some(Lines { start, end })
    }

    /// The last line on the way from one to another before the hunk, or this side of it, ends.
    fn reach(&self, from: usize, to: usize, side: Option<bool>, kinds: &[Line]) -> usize {
        let (mut last, mut at) = (from, from);
        while at != to {
            at = if at < to { at + 1 } else { at - 1 };
            if kinds.get(at).is_none_or(|kind| *kind == Line::Hunk) {
                break;
            }
            if (self.position(at)).is_some_and(|at| side.is_none_or(|left| at.left == left)) {
                last = at;
            }
        }
        last
    }

    fn chosen(&self) -> Option<(usize, usize)> {
        let place = |at: Position| {
            let side = usize::from(!at.left);
            (self.numbers.iter()).position(|pair| pair[side] == Some(at.line))
        };
        let Lines { start, end } = self.chosen?;
        let last = place(end)?;
        Some((start.map_or(Some(last), place)?, last))
    }

    /// Offers the lines of one column, `side` telling whether it is the old one of two.
    pub fn show(
        &mut self,
        ui: &Ui,
        surface: &Surface,
        side: Option<bool>,
        kinds: &[Line],
    ) -> Option<Lines> {
        let mut picked = None;
        for band in surface.lines() {
            let Some((at, end)) = (band.index).and_then(|at| Some((at, self.position(at)?))) else {
                continue;
            };
            let label = format!("Comment on {}", Lines { start: None, end }.name(&self.path));
            let response = surface.add_button(ui, band, ("comment-on-line", at), label);
            let tip = "Add a review comment. For several lines drag over them, or hold Shift and choose the last one.";
            let response = response.on_hover_text(tip);
            if response.clicked() {
                let extends = ui.input(|i| i.modifiers.shift);
                let from = self.chosen().filter(|_| extends).map(|(first, _)| first);
                let from = from.filter(|from| self.reach(at, *from, side, kinds) == *from);
                picked = self.lines(from.unwrap_or(at), at);
            }
            if response.drag_started_by(PointerButton::Primary) {
                let (anchor, to) = (at, at);
                self.drag = Some(Drag { anchor, to, side });
            }
        }
        let mut shown = self.chosen();
        let one_side = |lines: Lines| lines.start.is_none_or(|start| start.left == lines.end.left);
        // Of two columns, only the one whose lines were chosen.
        if (self.chosen.zip(side)).is_some_and(|(c, left)| one_side(c) && c.end.left != left) {
            shown = None;
        }
        if let Some(mut drag) = self.drag.take() {
            shown = None;
            if drag.side != side {
                self.drag = Some(drag);
            } else {
                let (pointer, down, released, cancel) = ui.input(|i| {
                    let pointer = &i.pointer;
                    let cancel = !i.focused || i.key_pressed(Key::Escape);
                    let released = pointer.primary_released();
                    (
                        pointer.interact_pos(),
                        pointer.primary_down(),
                        released,
                        cancel,
                    )
                });
                // Once its file is scrolled away, the lines are those chosen until then.
                if let Some((to, _)) = pointer.and_then(|at| surface.endpoint(at)) {
                    drag.to = self.reach(drag.anchor, to, side, kinds);
                }
                if released && !cancel {
                    picked = self.lines(drag.anchor, drag.to);
                } else if down && !cancel {
                    shown = Some((drag.anchor, drag.to));
                    if let Some(pointer) = pointer {
                        surface.auto_scroll(ui, pointer);
                    }
                    self.drag = Some(drag);
                }
            }
        }
        if let Some((from, to)) = shown {
            let span = from.min(to)..=from.max(to);
            surface.highlight(ui, |at| span.contains(&at) && self.position(at).is_some());
        }
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::classify;

    fn picker(patch: &str) -> (Picker, Vec<Line>) {
        let kinds = classify(patch);
        let picker = Picker {
            numbers: numbers(patch, &kinds),
            ..Default::default()
        };
        (picker, kinds)
    }

    fn at(line: u32, left: bool) -> Position {
        Position { line, left }
    }

    #[test]
    fn only_hunk_lines_have_a_side_and_the_number_counted_on_it() {
        let (picker, kinds) = picker(
            "@@ -10,3 +20,3 @@ fn main() {\n same\n-gone\n+here\n last\n\\ No newline at end of file\n@@ -40 +50,0 @@\n-tail\n@@ -0,0 +60 @@\n+new\n",
        );
        let positions: Vec<_> = (0..kinds.len()).map(|at| picker.position(at)).collect();
        let some = |line, left| Some(at(line, left));
        assert_eq!(
            positions,
            [
                None,
                some(20, false),
                some(11, true),
                some(21, false),
                some(22, false),
                None,
                None,
                some(40, true),
                None,
                some(60, false),
            ]
        );
        // A comment from GitHub's old column names an unchanged line by its old number.
        let places = picker.places();
        assert_eq!((places[&at(10, true)], places[&at(20, false)]), (1, 1));
        assert_eq!((places[&at(12, true)], places[&at(22, false)]), (4, 4));
        let combined = "@@@ -1 -1 +1 @@@\n++both\n";
        assert_eq!(numbers(combined, &classify(combined)), [[None; 2]; 2]);
    }

    #[test]
    fn several_lines_have_both_ends_with_their_sides_and_stay_in_one_hunk() {
        let (picker, kinds) = picker(
            "@@ -10,4 +20,4 @@\n same\n-gone\n-too\n+here\n+there\n last\n@@ -40 +50 @@\n-a\n+b\n",
        );
        let lines = |a, b| picker.lines(a, b).unwrap();
        let several = |start, end| Lines {
            start: Some(start),
            end,
        };
        assert_eq!(lines(4, 6), several(at(21, false), at(23, false)));
        assert_eq!(lines(6, 4), lines(4, 6));
        assert_eq!(lines(2, 5), several(at(11, true), at(22, false)));
        assert_eq!(lines(1, 3), several(at(10, true), at(12, true)));
        assert_eq!(lines(5, 5).start, None);
        assert_eq!(lines(4, 6).name("f"), "f:21-23");
        assert_eq!(lines(2, 5).name("f"), "f:11 (deleted line) to 22");
        assert_eq!(lines(1, 3).name("f"), "f:10-12 (deleted lines)");
        assert_eq!(picker.reach(2, 9, None, &kinds), 6);
        assert_eq!(picker.reach(2, 9, Some(true), &kinds), 3);
        assert_eq!(picker.reach(9, 1, None, &kinds), 8);
        assert_eq!(picker.reach(4, 6, Some(false), &kinds), 6);
    }
}
