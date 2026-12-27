//! The formatting a Markdown field's menu offers, as edits of its source.
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mark {
    Bold,
    Italic,
    Strike,
    Code,
    CodeBlock,
    Quote,
    Line(Line),
    Link,
    Image,
    Divider,
}

/// What a line is, by the marker it starts with.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Line {
    Body,
    Heading(u8),
    Bullet,
    Number,
    Task,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Group {
    Format,
    Insert,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Self::Format => "Format",
            Self::Insert => "Insert",
        }
    }

    /// Orca's entries and their names.
    pub fn marks(self) -> &'static [(Mark, &'static str)] {
        match self {
            Self::Format => &[
                (Mark::Bold, "Bold"),
                (Mark::Italic, "Italic"),
                (Mark::Strike, "Strike"),
                (Mark::Code, "Inline code"),
                (Mark::CodeBlock, "Code block"),
                (Mark::Quote, "Quote"),
                (Mark::Line(Line::Body), "Body text"),
                (Mark::Line(Line::Heading(1)), "Heading 1"),
                (Mark::Line(Line::Heading(2)), "Heading 2"),
                (Mark::Line(Line::Heading(3)), "Heading 3"),
                (Mark::Line(Line::Heading(4)), "Heading 4"),
                (Mark::Line(Line::Heading(5)), "Heading 5"),
                (Mark::Line(Line::Bullet), "Bullet list"),
                (Mark::Line(Line::Number), "Numbered list"),
                (Mark::Line(Line::Task), "Checklist"),
            ],
            Self::Insert => &[
                (Mark::Link, "Link"),
                (Mark::Image, "Image"),
                (Mark::Divider, "Divider"),
            ],
        }
    }
}

/// One replacement in the source, in bytes, and the selection in the text it leaves.
#[derive(Debug, PartialEq)]
pub(super) struct Edit {
    pub range: Range<usize>,
    pub with: String,
    pub select: Range<usize>,
}

/// `None` when the text already is what was asked for.
pub(super) fn edit(text: &str, selection: Range<usize>, mark: Mark) -> Option<Edit> {
    let Range { start, end } = selection.clone();
    // The selection where the edits do not carry it along by themselves.
    let mut select = None;
    let parts = match mark {
        Mark::Bold | Mark::Italic | Mark::Strike | Mark::Code => {
            if start == end && !on(mark, &text[..start], &text[end..]) {
                let marker = marker(mark, "");
                select = Some(start + marker.len()..start + marker.len());
                vec![(start..end, marker.repeat(2))]
            } else {
                inline(text, selection.clone(), mark)
            }
        }
        Mark::Line(kind) => lines(text, &selection, kind),
        Mark::Quote => {
            let rows = rows(text, &selection);
            let quoted = rows.iter().all(|(_, row)| row.starts_with('>'));
            rows.into_iter()
                .map(|(at, row)| match (quoted, row.starts_with("> ")) {
                    (true, spaced) => (at..at + 1 + usize::from(spaced), String::new()),
                    (false, _) => (at..at, "> ".to_owned()),
                })
                .collect()
        }
        Mark::CodeBlock => {
            let rows = rows(text, &selection);
            let (first, row) = rows[0];
            let (last, tail) = rows[rows.len() - 1];
            let last = last + tail.len();
            let lead = &row[..lead(row)];
            let fence = "`".repeat(longest(&text[first..last], '`').max(2) + 1);
            let open = format!("{lead}{fence}\n");
            select = Some(start + open.len()..end + open.len());
            vec![
                (first..first, open),
                (last..last, format!("\n{lead}{fence}")),
            ]
        }
        Mark::Link | Mark::Image => {
            let open = if mark == Mark::Image { "![" } else { "[" };
            let chosen = &text[selection.clone()];
            let address = ["https://", "http://"]
                .iter()
                .any(|s| chosen.starts_with(s))
                && !chosen.contains(char::is_whitespace);
            // The caret goes where the text or the address is still missing.
            let at = if address || chosen.is_empty() {
                start + open.len()
            } else {
                end + open.len() + 2
            };
            select = Some(at..at);
            if address {
                vec![(start..start, format!("{open}](")), (end..end, ")".into())]
            } else {
                vec![(start..start, open.into()), (end..end, "]()".into())]
            }
        }
        Mark::Divider => {
            let at = end + text[end..].find('\n').unwrap_or(text.len() - end);
            // Right under a line of text, the dashes would make it a heading.
            let gap = match &text[..at] {
                "" => "",
                before if before.ends_with("\n\n") => "",
                before if before.ends_with('\n') => "\n",
                _ => "\n\n",
            };
            let end = if at == text.len() { "\n" } else { "" };
            let rule = format!("{gap}---{end}");
            let after = at + rule.len() + usize::from(at < text.len());
            select = Some(after..after);
            vec![(at..at, rule)]
        }
    };
    join(text, parts, selection, select)
}

/// Joins edits given in the order of the text into one, and carries the selection along.
fn join(
    text: &str,
    parts: Vec<(Range<usize>, String)>,
    selection: Range<usize>,
    select: Option<Range<usize>>,
) -> Option<Edit> {
    let range = parts.first()?.0.start..parts.last()?.0.end;
    // Text put in at the selection's start goes before it, at its end after it.
    let moved = |at: usize, past: bool| {
        let (mut added, mut removed) = (0, 0);
        for (part, with) in &parts {
            if part.end < at || (part.end == at && (past || !part.is_empty())) {
                added += with.len();
                removed += part.len();
            } else if part.start < at {
                return part.start + added + with.len() - removed;
            }
        }
        at + added - removed
    };
    let select = select.unwrap_or_else(|| {
        moved(selection.start, true)..moved(selection.end, selection.is_empty())
    });
    let mut with = String::new();
    let mut at = range.start;
    for (part, new) in &parts {
        with.push_str(&text[at..part.start]);
        with.push_str(new);
        at = part.end;
    }
    (with != text[range.clone()]).then_some(Edit {
        range,
        with,
        select,
    })
}

fn sign(mark: Mark) -> char {
    match mark {
        Mark::Strike => '~',
        Mark::Code => '`',
        _ => '*',
    }
}

/// The longest run of `sign` in `text`.
pub(crate) fn longest(text: &str, sign: char) -> usize {
    text.split(|c| c != sign).map(str::len).max().unwrap_or(0)
}

/// What goes around `inner`: inline code needs more backticks than it holds.
fn marker(mark: Mark, inner: &str) -> String {
    match mark {
        Mark::Bold => "**".into(),
        Mark::Strike => "~~".into(),
        Mark::Code => "`".repeat(longest(inner, '`') + 1),
        _ => "*".into(),
    }
}

/// How many signs `before` ends and `after` starts with.
fn around(mark: Mark, before: &str, after: &str) -> usize {
    let sign = sign(mark);
    let before = before.len() - before.trim_end_matches(sign).len();
    before.min(after.len() - after.trim_start_matches(sign).len())
}

/// Whether the text between `before` and `after` has the mark: `***` is bold and italic.
fn on(mark: Mark, before: &str, after: &str) -> bool {
    let count = around(mark, before, after);
    match mark {
        Mark::Italic => count % 2 == 1,
        Mark::Code => count > 0,
        _ => count > 1,
    }
}

/// Marks each line's part of the selection, or takes the mark off when every part has it.
fn inline(text: &str, selection: Range<usize>, mark: Mark) -> Vec<(Range<usize>, String)> {
    let mut parts = vec![];
    for (at, row) in rows(text, &selection) {
        // Signs next to a space, or before a list's marker, mark nothing.
        let (lead, marker, _) = parse(row);
        let start = selection.start.max(at + lead + marker);
        let end = selection.end.min(at + row.len());
        if selection.is_empty() {
            parts.push(selection.clone());
        } else if start < end {
            let part = &text[start..end];
            let start = start + part.len() - part.trim_start().len();
            let end = start + part.trim().len();
            if start < end {
                parts.push(start..end);
            }
        }
    }
    // The signs may be outside the selection, inside it, or one of each on a line it ends on.
    let core = |part: &Range<usize>| {
        let inner = text[part.clone()].trim_end_matches(sign(mark));
        let end = part.start + inner.len();
        end - inner.trim_start_matches(sign(mark)).len()..end
    };
    let marked = |part: &Range<usize>| {
        let core = core(part);
        // A caret between signs, or signs alone, have no text of their own.
        (part.is_empty() || !core.is_empty()) && on(mark, &text[..core.start], &text[core.end..])
    };
    let off = parts.iter().all(marked);
    let mut edits = vec![];
    for part in parts {
        if off {
            let core = core(&part);
            let size = match mark {
                Mark::Code => around(mark, &text[..core.start], &text[core.end..]),
                _ => marker(mark, "").len(),
            };
            edits.push((core.start - size..core.start, String::new()));
            edits.push((core.end..core.end + size, String::new()));
        } else if !marked(&part) {
            let inner = &text[part.clone()];
            let marker = marker(mark, inner);
            // Backticks of the code's own need a space from the ones around it.
            let ticks = mark == Mark::Code && (inner.starts_with('`') || inner.ends_with('`'));
            let space = if ticks { " " } else { "" };
            edits.push((part.start..part.start, format!("{marker}{space}")));
            edits.push((part.end..part.end, format!("{space}{marker}")));
        }
    }
    edits
}

/// The lines the selection touches, with where they start. One it only reaches the start of
/// is not selected.
fn rows<'a>(text: &'a str, selection: &Range<usize>) -> Vec<(usize, &'a str)> {
    let mut at = text[..selection.start].rfind('\n').map_or(0, |i| i + 1);
    let mut rows = vec![];
    for row in text[at..].split('\n') {
        if !rows.is_empty() && at >= selection.end {
            break;
        }
        rows.push((at, row));
        at += row.len() + 1;
    }
    rows
}

/// The indentation and quote signs a line starts with.
fn lead(row: &str) -> usize {
    row.len() - row.trim_start_matches([' ', '\t', '>']).len()
}

/// The lengths of a line's lead and of its marker, and what the marker makes it.
fn parse(row: &str) -> (usize, usize, Line) {
    let lead = lead(row);
    let body = &row[lead..];
    let hashes = body.len() - body.trim_start_matches('#').len();
    let digits = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (marker, kind) = if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
        (hashes + 1, Line::Heading(hashes as u8))
    } else if ["- ", "* ", "+ "].iter().any(|m| body.starts_with(m)) {
        let task = ["[ ] ", "[x] ", "[X] "];
        if task.iter().any(|m| body[2..].starts_with(m)) {
            (6, Line::Task)
        } else {
            (2, Line::Bullet)
        }
    } else if (1..=9).contains(&digits)
        && [". ", ") "].iter().any(|m| body[digits..].starts_with(m))
    {
        (digits + 2, Line::Number)
    } else {
        (0, Line::Body)
    };
    (lead, marker, kind)
}

/// Makes the selected lines `kind`, or body text when all of them are it already.
fn lines(text: &str, selection: &Range<usize>, kind: Line) -> Vec<(Range<usize>, String)> {
    let mut rows = rows(text, selection);
    if rows.len() > 1 {
        rows.retain(|(_, row)| !row.trim().is_empty());
    }
    let kind = if rows.iter().all(|(_, row)| parse(row).2 == kind) {
        Line::Body
    } else {
        kind
    };
    // The number each level of the list has reached, by its indentation.
    let mut counts: Vec<(usize, usize)> = vec![];
    rows.into_iter()
        .map(|(at, row)| {
            let (lead, marker, _) = parse(row);
            counts.retain(|(level, _)| *level <= lead);
            if counts.last().is_none_or(|(level, _)| *level < lead) {
                counts.push((lead, 0));
            }
            let count = counts.last_mut().map_or(1, |(_, count)| {
                *count += 1;
                *count
            });
            let new = match kind {
                Line::Body => String::new(),
                Line::Heading(level) => format!("{} ", "#".repeat(level.into())),
                Line::Bullet => "- ".into(),
                Line::Number => format!("{count}. "),
                Line::Task => "- [ ] ".into(),
            };
            (at + lead..at + lead + marker, new)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies `mark` to a source whose selection is between the bars, and shows the same.
    fn apply(source: &str, mark: Mark) -> String {
        let start = source.find('|').unwrap();
        let end = source.rfind('|').unwrap();
        let mut text = source.replace('|', "");
        let end = if end > start { end - 1 } else { end };
        if let Some(edit) = edit(&text, start..end, mark) {
            text.replace_range(edit.range, &edit.with);
            text.insert(edit.select.end, '|');
            text.insert(edit.select.start, '|');
        } else {
            text.insert(end, '|');
            text.insert(start, '|');
        }
        text
    }

    #[test]
    fn inline_marks_keep_the_selection_and_come_off_again() {
        for (mark, plain, marked) in [
            (Mark::Bold, "a |굵은 글| b", "a **|굵은 글|** b"),
            (Mark::Italic, "a |b| c", "a *|b|* c"),
            (Mark::Italic, "**|b|**", "***|b|***"),
            (Mark::Bold, "*|b|*", "***|b|***"),
            (Mark::Strike, "|b|", "~~|b|~~"),
            (Mark::Code, "a |b| c", "a `|b|` c"),
            (Mark::Bold, "- |one\n- two|\n", "- **|one**\n- **two|**\n"),
            (Mark::Bold, "a || b", "a **||** b"),
        ] {
            assert_eq!(apply(plain, mark), marked);
            assert_eq!(apply(marked, mark), plain);
        }
        // Signs that are selected themselves, spaces around the words, and backticks.
        assert_eq!(apply("|**b**|", Mark::Bold), "|b|");
        assert_eq!(apply("a| b |c", Mark::Bold), "a| **b** |c");
        assert_eq!(apply("|a`b|", Mark::Code), "``|a`b|``");
        assert_eq!(apply("|- one|", Mark::Bold), "|- **one|**");
    }

    #[test]
    fn line_marks_replace_one_another_and_leave_quotes_and_indentation() {
        let line = Mark::Line;
        assert_eq!(apply("|one|", line(Line::Heading(2))), "## |one|");
        assert_eq!(apply("## |one|", line(Line::Heading(1))), "# |one|");
        assert_eq!(apply("# |one|", line(Line::Heading(1))), "|one|");
        assert_eq!(apply("o||ne", line(Line::Bullet)), "- o||ne");
        assert_eq!(apply("||", line(Line::Task)), "- [ ] ||");
        assert_eq!(
            apply("|- a\n  - b\n  - c\n\n- d|\ne", line(Line::Number)),
            "|1. a\n  1. b\n  2. c\n\n2. d|\ne"
        );
        assert_eq!(apply("> - [x] |a|", line(Line::Body)), "> |a|");
        // A line the selection only reaches the start of is not part of it.
        assert_eq!(apply("|a\n|b", line(Line::Bullet)), "- |a\n|b");
        assert_eq!(apply("|a\n\nb|", Mark::Quote), "> |a\n> \n> b|");
        assert_eq!(apply("> |a\n> \n> b|", Mark::Quote), "|a\n\nb|");
        assert_eq!(apply("x\n|a|\ny", Mark::CodeBlock), "x\n```\n|a|\n```\ny");
        assert_eq!(apply("|```|", Mark::CodeBlock), "````\n|```|\n````");
    }

    #[test]
    fn inserts_leave_the_caret_where_something_is_missing() {
        assert_eq!(apply("a |b| c", Mark::Link), "a [b](||) c");
        assert_eq!(apply("||", Mark::Link), "[||]()");
        assert_eq!(apply("|https://a.b/c|", Mark::Link), "[||](https://a.b/c)");
        assert_eq!(apply("|b|", Mark::Image), "![b](||)");
        assert_eq!(apply("one||\ntwo", Mark::Divider), "one\n\n---\n||two");
        assert_eq!(apply("one\n\n||", Mark::Divider), "one\n\n---\n||");
        assert_eq!(apply("||", Mark::Divider), "---\n||");
    }
}
