//! Use the VT grid to align pointer targets and search highlights with the printed text.
use super::{Place, Screen};
use std::ops::Range;

/// Each grid column points at the original UTF-8 bytes. A wide cell has two
/// identical entries. Combining marks share their base character's entry.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Line {
    text: String,
    bytes: Vec<Range<usize>>,
}

impl Line {
    pub(super) fn read(screen: &Screen, row: u16, cols: u16) -> Self {
        let cols = cols.min(screen.size().1.get());
        let mut line = Self {
            text: String::with_capacity(usize::from(cols)),
            bytes: Vec::with_capacity(usize::from(cols)),
        };
        line.add(cols, |col| screen.cell(row, col));
        line
    }

    /// The whole line that a row in view is part of, where the pane's edge broke it into rows:
    /// its columns go on from row to row. With it comes how many of its rows are above.
    pub(super) fn joined(screen: &Screen, row: u16) -> (Self, usize) {
        // shortcut: 32 rows either way, read more if a path longer than that is ever printed.
        const MOST: usize = 32;
        let cols = screen.size().1.get();
        let here = screen.scrolled_rows() - screen.scrollback() + usize::from(row);
        let above = (1..=MOST.min(here))
            .take_while(|n| screen.line_wrapped(here - n).is_some())
            .count();
        let mut line = Self::default();
        for at in here - above..=here + MOST {
            let start = line.bytes.len();
            line.add(cols, |col| screen.line_cell(at, col));
            let Some(edge) = screen.line_wrapped(at) else {
                break;
            };
            while line.bytes.len() < start + usize::from(edge.min(cols)) {
                line.space();
            }
            // Nothing was printed past the edge: a wide character did not fit in the last column,
            // or the pane became wider since.
            let end = line.text.len();
            line.bytes.resize(start + usize::from(cols), end..end);
        }
        (line, above)
    }

    fn space(&mut self) {
        let byte = self.text.len();
        self.text.push(' ');
        self.bytes.push(byte..byte + 1);
    }

    /// Adds a row after what is there.
    fn add<'a>(&mut self, cols: u16, cell: impl Fn(u16) -> Option<&'a ruca_terminal::Cell>) {
        let before = self.bytes.len();
        for col in 0..cols {
            let Some(cell) = cell(col) else {
                continue;
            };
            if !cell.has_contents() || cell.is_wide_continuation() {
                continue;
            }
            // Preserve internal gaps from cursor motion without inventing
            // searchable whitespace past the end of the printed line.
            while self.bytes.len() < before + usize::from(col) {
                self.space();
            }
            let start = self.text.len();
            self.text.push_str(cell.contents());
            self.bytes.push(start..self.text.len());
            if cell.is_wide() && col + 1 < cols {
                self.bytes.push(start..self.text.len());
            }
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn byte_at(&self, column: usize) -> Option<usize> {
        self.bytes.get(column).map(|range| range.start)
    }

    pub(super) fn columns(&self, bytes: Range<usize>) -> Range<usize> {
        self.bytes.partition_point(|span| span.end <= bytes.start)
            ..self.bytes.partition_point(|span| span.start < bytes.end)
    }

    pub(super) fn matches(&self, pattern: &regex::Regex) -> Vec<Range<usize>> {
        pattern
            .find_iter(&self.text)
            .filter(|m| !m.is_empty())
            .map(|m| self.columns(m.range()))
            .collect()
    }

    #[cfg(test)]
    pub(super) fn occurrences(&self, text: &str) -> Vec<Range<usize>> {
        super::Found::new(text, false, false)
            .pattern
            .map(|re| self.matches(&re))
            .unwrap_or_default()
    }

    fn word(&self, col: usize, separators: &str) -> Option<Range<usize>> {
        // Columns left empty at the end of a wrapped row end no word.
        let part = |span: &Range<usize>| {
            self.text[span.clone()]
                .chars()
                .next()
                .is_none_or(|c| !c.is_whitespace() && !separators.contains(c))
        };
        if !part(self.bytes.get(col)?) {
            return None;
        }
        let start = self.bytes[..col]
            .iter()
            .rposition(|s| !part(s))
            .map_or(0, |i| i + 1);
        let end = self.bytes[col..]
            .iter()
            .position(|s| !part(s))
            .map_or(self.bytes.len(), |i| col + i);
        Some(start..end)
    }

    /// Double click uses inclusive selection endpoints.
    pub(super) fn word_bounds(&self, column: usize, separators: &str) -> (usize, usize) {
        if let Some(word) = self.word(column, separators) {
            (word.start, word.end - 1)
        } else if let Some(bytes) = self.bytes.get(column) {
            let cell = self.columns(bytes.clone());
            (cell.start, cell.end - 1)
        } else {
            (column, column)
        }
    }

    /// Links exclude surrounding delimiters and trailing sentence punctuation.
    pub(super) fn link_word(&self, column: usize) -> Option<(Range<usize>, &str)> {
        let span = self.word(column, "\"'`<>()[]{}")?;
        let start = self.bytes[span.start].start;
        let end = self.bytes[span.end - 1].end;
        let word = self.text[start..end].trim_end_matches(['.', ',', ';', ':']);
        if word.is_empty() {
            return None;
        }
        let columns = self.columns(start..start + word.len());
        columns.contains(&column).then_some((columns, word))
    }
}

/// Include both halves when a drag touches a wide glyph, in either direction.
pub(super) fn drag(screen: &Screen, a: Place, b: Place) -> (Place, Place) {
    let (mut first, mut last) = (a.min(b), a.max(b));
    if screen
        .line_cell(first.0, first.1)
        .is_some_and(|c| c.is_wide_continuation())
    {
        first.1 = first.1.saturating_sub(1);
    }
    if screen
        .line_cell(last.0, last.1)
        .is_some_and(|c| c.is_wide())
    {
        last.1 = last.1.saturating_add(1).min(screen.size().1.get() - 1);
    }
    (first, last)
}

#[cfg(test)]
pub(super) fn sample(text: &str) -> Line {
    use std::num::NonZeroU16;
    let mut parser = ruca_terminal::Parser::new(NonZeroU16::MIN, NonZeroU16::new(400).unwrap(), 0);
    parser.process(text.as_bytes());
    Line::read(parser.screen(), 0, 400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_and_link_include_both_halves_and_combining_marks() {
        let line = sample("한 e\u{301} (한.rs:2),");
        assert_eq!(line.word_bounds(0, ""), (0, 1));
        assert_eq!(line.word_bounds(1, ""), (0, 1));
        assert_eq!(line.word_bounds(3, ""), (3, 3));
        assert_eq!(line.link_word(6), Some((6..13, "한.rs:2")));
        assert_eq!(line.link_word(7), line.link_word(6));
        assert_eq!(line.link_word(13), None);
        let url = sample("한 https://example.org.");
        assert_eq!(url.link_word(21), Some((3..22, "https://example.org")));
        assert_eq!(url.link_word(22), None);
    }

    #[test]
    fn gaps_and_combining_marks_use_actual_grid_coordinates() {
        let line = sample("한\x1b[3Ce\u{301}=>");
        for (needle, expected) in [("  e", 3..6), ("\u{301}", 5..6), ("=>", 6..8)] {
            let found = line.occurrences(needle);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0], expected);
        }
        assert!(line.occurrences("> ").is_empty());
        // Hangul written in parts takes the cells of its syllables.
        let line = sample("한 \u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.md 한글");
        assert_eq!(line.occurrences("한글"), [3..7, 11..15]);
        assert!(line.occurrences("").is_empty());
    }

    #[test]
    fn a_line_broken_at_the_edge_of_the_pane_is_read_as_one() {
        use std::num::NonZeroU16;
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = ruca_terminal::Parser::new(n(3), n(8), 10);
        // The third wide character does not fit in the last column of the first row.
        parser.process("ab 한글글x/file.rs:12 z\r\nnext".as_bytes());
        let whole = "ab 한글글x/file.rs:12 z";
        let screen = parser.screen();
        // The first row has left the view.
        let (line, above) = Line::joined(screen, 1);
        assert_eq!((line.text(), above), (whole, 2));
        for column in 3..22 {
            let word = line.link_word(column);
            assert_eq!(word, Some((3..22, "한글글x/file.rs:12")), "{column}");
        }
        assert_eq!(line.link_word(22), None);
        assert_eq!(Line::joined(screen, 0).1, 1);
        let (next, above) = Line::joined(screen, 2);
        assert_eq!((next.text(), above), ("next", 0));
        // Text placed apart in a row that goes on keeps its gap.
        parser.process("\r\n\x1b[2Jab\x1b[4Ccde".as_bytes());
        let row = (0..3)
            .find(|row| parser.screen().row_wrapped(*row))
            .unwrap();
        assert_eq!(Line::joined(parser.screen(), row + 1).0.text(), "ab    cde");
    }

    #[test]
    fn a_broken_line_is_read_as_one_in_a_pane_that_became_wider() {
        use std::num::NonZeroU16;
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = ruca_terminal::Parser::new(n(3), n(8), 10);
        // The line of the cursor keeps its rows.
        parser.process(b"src/long-name.rs:4");
        parser.set_size(n(3), n(12));
        let (line, above) = Line::joined(parser.screen(), 1);
        assert_eq!((line.text(), above), ("src/long-name.rs:4", 1));
        // The columns of the second row begin after all of the first.
        assert_eq!(line.byte_at(12), Some(8));
        for column in [0, 7, 12, 25] {
            let word = line.link_word(column);
            assert_eq!(word, Some((0..26, "src/long-name.rs:4")), "{column}");
        }
    }

    #[test]
    fn dragging_from_or_to_the_second_half_copies_a_complete_character() {
        use std::num::NonZeroU16;
        let mut parser =
            ruca_terminal::Parser::new(NonZeroU16::MIN, NonZeroU16::new(12).unwrap(), 0);
        parser.process("한=>글".as_bytes());
        let screen = parser.screen();
        for (a, b) in [(1, 4), (4, 1), (0, 5)] {
            let (start, end) = drag(screen, (0, a), (0, b));
            assert_eq!((start, end), ((0, 0), (0, 5)));
            assert_eq!(screen.contents_between(0, start.1, 0, end.1 + 1), "한=>글");
        }
    }
}
