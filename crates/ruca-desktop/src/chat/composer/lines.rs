//! Markdown line edits use byte offsets. Only the bridge to egui converts
//! character selections, so CJK text and emoji stay on character boundaries.

use eframe::egui::Key;
use std::ops::Range;

fn leading(text: &str) -> &str {
    &text[..text.len() - text.trim_start_matches([' ', '\t']).len()]
}

fn columns(s: &str) -> usize {
    s.bytes().fold(0, |col, c| {
        if c == b'\t' {
            col + 4 - col % 4
        } else {
            col + 1
        }
    })
}

pub(super) fn rule(line: &str) -> bool {
    // A marker indented four columns is nested, not a top-level rule.
    if columns(leading(line)) > 3 {
        return false;
    }
    let mut chars = line.bytes().filter(|c| !matches!(c, b' ' | b'\t'));
    let Some(first @ (b'*' | b'-' | b'_')) = chars.next() else {
        return false;
    };
    chars.next() == Some(first) && chars.next() == Some(first) && chars.all(|c| c == first)
}

#[derive(Clone, Copy)]
pub(super) struct Item<'a> {
    indent: &'a str,
    number: Option<(usize, usize)>,
    delimiter: char,
    column: usize,
    pub marker: (usize, usize),
    pub task: Option<usize>,
    content: usize,
}

impl<'a> Item<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let indent = leading(line);
        let mut body = &line[indent.len()..];
        let digits = body.bytes().take_while(u8::is_ascii_digit).count();
        let number = match digits {
            0 => None,
            1..=9 => Some((body[..digits].parse().ok()?, digits)),
            _ => return None,
        };
        let delimiter = body[digits..].chars().next()?;
        if number.is_some() {
            if !matches!(delimiter, '.' | ')') {
                return None;
            }
        } else if !matches!(delimiter, '-' | '*' | '+') || rule(line) {
            return None;
        }
        body = &body[digits + 1..];
        let gap = leading(body);
        if gap.is_empty() {
            return None;
        }
        let marker_end = indent.len() + digits + 1;
        let start = marker_end + gap.len();
        let text = &line[start..];
        let task = matches!(
            text.as_bytes(),
            [b'[', b' ' | b'x' | b'X', b']'] | [b'[', b' ' | b'x' | b'X', b']', b' ' | b'\t', ..]
        )
        .then_some(start);
        let content = task.map_or(start, |at| at + 3 + leading(&text[3..]).len());
        let marker_column = columns(&line[..marker_end]);
        let padded = columns(&line[..start]);
        let column = if padded > marker_column + 4 {
            marker_column + 1
        } else {
            padded
        };
        Some(Self {
            indent,
            number,
            delimiter,
            column,
            marker: (indent.len(), marker_end),
            task,
            content,
        })
    }

    fn width(self) -> usize {
        columns(self.indent)
    }

    fn next(self) -> String {
        let n = self
            .number
            .map_or_else(String::new, |(n, width)| format!("{:0width$}", n + 1));
        let box_ = if self.task.is_some() { "[ ] " } else { "" };
        format!("{}{n}{} {box_}", self.indent, self.delimiter)
    }
}

/// Consume at most the opening quote's depth. A further `>` on a code
/// line is source, even if that line otherwise looks like a closing fence.
fn quotes(line: &str, limit: usize) -> (&str, usize) {
    let mut remaining = line;
    let mut depth = 0;
    while depth < limit {
        let Some(after) = remaining.trim_start_matches([' ', '\t']).strip_prefix('>') else {
            break;
        };
        remaining = after.strip_prefix([' ', '\t']).unwrap_or(after);
        depth += 1;
    }
    (&line[..line.len() - remaining.len()], depth)
}

#[derive(Clone, Copy)]
pub(super) struct Fence<'a> {
    pub open: usize,
    /// The rest of its line, which names the language.
    pub info: &'a str,
    marker: &'a str,
    quote: &'a str,
    depth: usize,
    outer: usize,
    column: usize,
    container: usize,
}

impl<'a> Fence<'a> {
    fn start(
        index: usize,
        text: &'a str,
        item: Option<Item<'_>>,
        container: usize,
    ) -> Option<Self> {
        let base = item
            .filter(|item| item.task.is_none())
            .map_or(0, |item| item.content);
        let (quote, depth) = quotes(&text[base..], usize::MAX);
        let (text, item, outer, container) = if depth > 0 {
            let rest = &text[base + quote.len()..];
            let nested = Item::parse(rest);
            (
                rest,
                nested,
                columns(&text[..base]),
                nested.map_or(0, |item| item.column),
            )
        } else {
            (text, item, 0, container)
        };
        let pos = item
            .filter(|item| item.task.is_none())
            .map_or_else(|| leading(text).len(), |item| item.content);
        let info = &text[pos..];
        let ch = *info.as_bytes().first()?;
        if !matches!(ch, b'`' | b'~') {
            return None;
        }
        let length = info.bytes().take_while(|c| *c == ch).count();
        if length < 3 || (ch == b'`' && info[length..].contains('`')) {
            return None;
        }
        let column = columns(&text[..pos]);
        // A Python traceback may underline a call with tildes and carets.
        if ch == b'~'
            && column >= container + 4
            && info[length..].starts_with('^')
            && info[length..]
                .trim_end()
                .bytes()
                .all(|c| matches!(c, b'^' | b'~'))
        {
            return None;
        }
        Some(Self {
            open: index,
            info: &info[length..],
            marker: &info[..length],
            quote,
            depth,
            outer,
            column,
            container,
        })
    }

    /// The code of a line in the block.
    pub fn body(self, line: &str) -> Option<&str> {
        let (prefix, depth) = quotes(line, self.depth);
        if depth != self.depth || columns(leading(line)) < self.outer {
            return None;
        }
        let body = &line[prefix.len()..];
        (body.trim().is_empty() || columns(leading(body)) >= self.container).then_some(body)
    }

    fn continuation(self) -> String {
        format!("{}{}", " ".repeat(self.outer), self.quote)
    }

    fn closes(self, line: &str) -> bool {
        let Some(line) = self.body(line) else {
            return false;
        };
        let fence = line.trim_matches([' ', '\t']);
        columns(leading(line)) <= self.column.max(self.container + 3)
            && fence.len() >= self.marker.len()
            && fence.bytes().all(|c| c == self.marker.as_bytes()[0])
    }
}

pub(super) struct Line<'a> {
    pub at: usize,
    pub text: &'a str,
    pub item: Option<Item<'a>>,
    pub fence: Option<Fence<'a>>,
    pub closing: bool,
}

impl Line<'_> {
    pub fn end(&self) -> usize {
        self.at + self.text.len()
    }
    fn inside(&self, index: usize) -> bool {
        self.fence.is_some_and(|f| f.open != index)
    }
}

/// A fence can belong to a list. Dedenting past that list ends the block
/// even without a matching closer. An opening delimiter itself is inside.
pub(super) fn scan(text: &str) -> Vec<Line<'_>> {
    let mut block: Option<Fence<'_>> = None;
    let mut containers: Vec<Item<'_>> = Vec::new();
    let mut paragraph = false;
    let mut at = 0;
    let mut lines = Vec::new();
    for (index, text) in text.split('\n').enumerate() {
        let blank = text.trim().is_empty();
        let indent = columns(leading(text));
        if block.is_some_and(|b| b.body(text).is_none()) {
            block = None;
        }
        let mut item = None;
        let closing;
        if let Some(open) = block {
            closing = open.closes(text);
            paragraph = false;
        } else {
            closing = false;
            item = Item::parse(text);
            if !blank {
                let same_list = containers.iter().rev().any(|item| item.width() == indent);
                while containers.last().is_some_and(|p| p.column > indent) {
                    containers.pop();
                }
                if let Some(list) = item {
                    let interrupt = !paragraph
                        || same_list
                        || list.number.is_none_or(|(n, _)| n == 1)
                            && !text[list.content..].trim().is_empty();
                    if interrupt {
                        containers.push(list);
                    }
                }
            }
            let container = containers.last().map_or(0, |p| p.column);
            block = Fence::start(index, text, item, container);
            paragraph = !blank
                && item.is_none()
                && block.is_none()
                && !rule(text)
                && !text.trim_start().starts_with('#');
        }
        lines.push(Line {
            at,
            text,
            item,
            fence: block,
            closing,
        });
        if closing {
            block = None;
        }
        at += text.len() + 1;
    }
    lines
}

#[derive(Default)]
pub(super) struct Edit(Vec<(Range<usize>, String)>);

impl Edit {
    pub(super) fn single(range: Range<usize>, replacement: String) -> Self {
        Self(vec![(range, replacement)])
    }

    /// Map both ends of a selection through the same non-overlapping edits.
    pub fn apply(mut self, text: &mut String, selection: Range<usize>) -> Range<usize> {
        self.0.sort_unstable_by_key(|(range, _)| range.start);
        let map = |mut at: usize| {
            for (r, replacement) in self.0.iter().rev() {
                if at >= r.start {
                    at = r.start + replacement.len() + at.saturating_sub(r.end);
                }
            }
            at
        };
        let after = map(selection.start)..map(selection.end);
        for (range, replacement) in self.0.into_iter().rev() {
            text.replace_range(range, &replacement);
        }
        after
    }

    fn shift(&mut self, line: &Line<'_>, delta: isize) {
        let old = leading(line.text);
        let shifted = columns(old).saturating_add_signed(delta);
        if !line.text.is_empty() && delta != 0 {
            self.0
                .push((line.at..line.at + old.len(), " ".repeat(shifted)));
        }
    }

    /// Change the indentation and optional number, then measure how far
    /// nested text should move. A tab may absorb a change in marker width.
    fn rewrite(
        &mut self,
        line: &Line<'_>,
        item: Item<'_>,
        indent: &str,
        number: Option<usize>,
        pad: bool,
    ) -> usize {
        let digits = item.number.map_or(0, |(_, d)| d);
        let old = item.indent.len() + digits;
        let n = match number {
            Some(n) if pad => format!("{n:0digits$}"),
            Some(n) => n.to_string(),
            None => line.text[item.indent.len()..old].to_owned(),
        };
        let new = format!("{indent}{n}");
        let rewritten = format!("{}{}", new, &line.text[old..]);
        let column = Item::parse(&rewritten).map_or_else(
            || {
                item.column.saturating_add_signed(
                    columns(&new) as isize - columns(&line.text[..old]) as isize,
                )
            },
            |it| it.column,
        );
        if line.text[..old] != new {
            self.0.push((line.at..line.at + old, new));
        }
        column
    }

    /// Shift sibling numbers through loose lists. When 9 becomes 10 its
    /// nested lines shift with the content, including fenced code.
    fn renumber(
        &mut self,
        lines: &[Line<'_>],
        i: usize,
        item: Item<'_>,
        mut next: usize,
        shift: isize,
    ) {
        if item.number.is_none() {
            return;
        }
        let mut delta = 0;
        for (n, line) in lines.iter().enumerate().skip(i + 1) {
            if line.text.trim().is_empty() {
                continue;
            }
            let width = columns(leading(line.text));
            if line.inside(n) || width > item.width() {
                self.shift(line, delta);
                continue;
            }
            let Some(sibling) = line
                .item
                .filter(|s| width == item.width() && s.delimiter == item.delimiter)
            else {
                break;
            };
            let shifted;
            let indent = if shift == 0 {
                sibling.indent
            } else {
                shifted = " ".repeat(sibling.width().saturating_add_signed(shift));
                &shifted
            };
            let column = self.rewrite(line, sibling, indent, Some(next), true);
            delta = column as isize - sibling.column as isize;
            next += 1;
        }
    }
}

fn parent<'a>(lines: &[Line<'a>], index: usize, item: Item<'a>) -> Option<Item<'a>> {
    for (n, line) in lines[..index].iter().enumerate().rev() {
        if line.inside(n) || line.text.trim().is_empty() {
            continue;
        }
        if let Some(above) = line.item {
            if above.width() < item.width() {
                return Some(above);
            }
        } else if leading(line.text).is_empty() {
            break;
        }
    }
    None
}

fn list_break(lines: &[Line<'_>], i: usize, caret: usize) -> Option<Edit> {
    let line = &lines[i];
    let item = line.item?;
    if caret < line.at + item.content {
        return None;
    }
    let empty = line.text[item.content..].trim().is_empty();
    let owner = if empty {
        parent(lines, i, item)
    } else {
        Some(item)
    };
    let mut edit = if empty {
        Edit::single(
            line.at..line.end(),
            owner.map_or_else(String::new, Item::next),
        )
    } else {
        Edit::single(caret..caret, format!("\n{}", item.next()))
    };
    if let Some(owner) = owner
        && let Some((n, _)) = owner.number
    {
        edit.renumber(lines, i, owner, n + 2, 0);
    }
    Some(edit)
}

fn code_break(
    text: &str,
    lines: &[Line<'_>],
    i: usize,
    caret: Range<usize>,
    block: Fence<'_>,
) -> Edit {
    let line = &lines[i];
    let quote = block.continuation();
    let fence = format!("{quote}{}", " ".repeat(block.column));
    if caret.is_empty()
        && i > block.open + 1
        && lines[i - 1..].iter().all(|l| {
            block
                .body(l.text)
                .is_some_and(|text| text.trim().is_empty())
        })
    {
        return Edit::single(
            lines[i - 1].at - 1..text.len(),
            format!("\n{fence}{}\n{quote}", block.marker),
        );
    }
    let indent = if block.open == i {
        &fence
    } else {
        let (prefix, _) = quotes(line.text, block.depth);
        let after = line.at + prefix.len();
        let whitespace = leading(&text[after..caret.start.max(after)]);
        &line.text[..prefix.len() + whitespace.len()]
    };
    Edit::single(caret, format!("\n{indent}"))
}

fn indent_code(
    lines: &[Line<'_>],
    i: usize,
    range: Range<usize>,
    block: Fence<'_>,
    outdent: bool,
) -> Option<Edit> {
    if i == block.open {
        return None;
    }
    let last = if range.is_empty() {
        i
    } else {
        lines.partition_point(|l| l.at < range.end) - 1
    };
    if lines[last].closing || lines[last].fence.is_none_or(|f| f.open != block.open) {
        return None;
    }
    if range.is_empty() && !outdent {
        return Some(Edit::single(range, "  ".into()));
    }
    let mut edit = Edit::default();
    for line in &lines[i..=last] {
        let content = block.body(line.text)?;
        let start = line.end() - content.len();
        if !outdent {
            if !content.is_empty() {
                edit.0.push((start..start, "  ".into()));
            }
            continue;
        }
        // Keep the enclosing quote and list columns when outdenting code.
        let space = leading(content);
        let mut kept = 0;
        let mut col = 0;
        for c in space.bytes() {
            if col >= block.container {
                break;
            }
            col += if c == b'\t' { 4 - col % 4 } else { 1 };
            kept += 1;
        }
        let cut = match &space.as_bytes()[kept..] {
            [b' ', b' ', ..] => 2,
            [_, ..] => 1,
            [] => continue,
        };
        let at = start + kept;
        edit.0.push((at..at + cut, String::new()));
    }
    (!edit.0.is_empty()).then_some(edit)
}

/// Move one list item with its descendants. An item joins the preceding
/// sibling's sublist when one exists. A first item has no parent to nest under.
fn indent_item(lines: &[Line<'_>], i: usize, outdent: bool) -> Option<Edit> {
    let line = &lines[i];
    let item = line.item?;
    let width = item.width();
    let mut edit = Edit::default();
    let column;
    if outdent {
        if width == 0 {
            return None;
        }
        let parent = parent(lines, i, item);
        let indent = parent.map_or_else(
            || item.indent.strip_prefix("  ").unwrap_or(&item.indent[1..]),
            |p| p.indent,
        );
        let next = parent
            .filter(|p| p.delimiter == item.delimiter)
            .and_then(|p| p.number)
            .map(|(n, _)| n + 1);
        column = edit.rewrite(line, item, indent, next, false);
        if let (Some(p), Some(n)) = (parent, next) {
            edit.renumber(lines, i, p, n + 1, 0);
        }
        edit.renumber(lines, i, item, 1, column as isize - width as isize);
    } else {
        let mut child: Option<Item<'_>> = None;
        let mut above = None;
        for (n, other) in lines[..i].iter().enumerate().rev() {
            if other.inside(n) || other.text.trim().is_empty() {
                continue;
            }
            if let Some(previous) = other.item {
                if previous.width() <= width {
                    above = (previous.width() == width).then_some(previous);
                    break;
                }
                if child.is_none_or(|c| c.width() > previous.width()) {
                    child = Some(previous);
                }
            } else if leading(other.text).is_empty() {
                break;
            }
        }
        let above = above?;
        let indent = child.map_or_else(
            || format!("{}{}", above.indent, " ".repeat(above.column - width)),
            |c| c.indent.to_owned(),
        );
        let next = item.number.map(|_| {
            child
                .filter(|c| c.delimiter == item.delimiter)
                .and_then(|c| c.number)
                .map_or(1, |(n, _)| n + 1)
        });
        column = edit.rewrite(line, item, &indent, next, false);
        if let Some((n, _)) = item.number {
            edit.renumber(lines, i, item, n, 0);
        }
    }
    for (n, below) in lines.iter().enumerate().skip(i + 1) {
        if below.text.trim().is_empty() {
            continue;
        }
        if !below.inside(n) && columns(leading(below.text)) <= width {
            break;
        }
        edit.shift(below, column as isize - item.column as isize);
    }
    Some(edit)
}

/// Return None when the field should keep its usual send or newline behavior.
pub(super) fn key(text: &str, selection: Range<usize>, key: Key, shift: bool) -> Option<Edit> {
    if matches!(key, Key::ArrowDown | Key::ArrowRight) {
        let end = text.trim_end_matches([' ', '\t']);
        if !end.ends_with("```") && !end.ends_with("~~~") {
            return None;
        }
    }
    let lines = scan(text);
    let i = lines.partition_point(|l| l.at <= selection.start) - 1;
    let line = &lines[i];
    if key == Key::Tab {
        if let Some(block) = line.fence.filter(|_| !line.closing) {
            return indent_code(&lines, i, selection, block, shift);
        }
        return if selection.is_empty() {
            indent_item(&lines, i, shift)
        } else {
            None
        };
    }
    if key == Key::Enter {
        if let Some(block) = line.fence {
            if !line.closing {
                return Some(code_break(text, &lines, i, selection, block));
            }
            if shift && block.depth > 0 {
                return Some(Edit::single(
                    selection,
                    format!("\n{}", block.continuation()),
                ));
            }
        }
        if shift && selection.is_empty() {
            return list_break(&lines, i, selection.start);
        }
    }
    if line.closing
        && line.end() == text.len()
        && selection.is_empty()
        && !shift
        && (key == Key::ArrowDown || key == Key::ArrowRight && selection.start == text.len())
    {
        return Some(Edit::single(
            selection.start..text.len(),
            format!(
                "{}\n{}",
                &text[selection.start..],
                line.fence.map_or_else(String::new, Fence::continuation)
            ),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(input: &str, key: Key, shift: bool) -> Option<String> {
        let at = input.find('|').unwrap();
        let mut source = input.replacen('|', "", 1);
        let edit = super::key(&source, at..at, key, shift)?;
        let selection = edit.apply(&mut source, at..at);
        assert!(selection.is_empty());
        source.insert(selection.start, '|');
        Some(source)
    }

    #[test]
    fn fences_keep_newlines_inside_code_and_close_after_two_blank_lines() {
        for (input, output) in [
            ("```rs|", "```rs\n|"),
            ("~~~\n  한글|\n~~~", "~~~\n  한글\n  |\n~~~"),
            ("```\n    terse|\n```", "```\n    terse\n    |\n```"),
            ("~~~~\nabc\n```|", "~~~~\nabc\n```\n|"),
            ("- ```js|", "- ```js\n  |"),
            ("- ```js\n  a|", "- ```js\n  a\n  |"),
            ("```\nx\n\n|", "```\nx\n```\n|"),
            ("  ~~~~\n  x\n  \n  |", "  ~~~~\n  x\n  ~~~~\n|"),
            ("```\nx\n\n|\n```", "```\nx\n\n\n|\n```"),
            ("```\n    ```|", "```\n    ```\n    |"),
        ] {
            for shift in [false, true] {
                assert_eq!(
                    apply(input, Key::Enter, shift).as_deref(),
                    Some(output),
                    "{input}"
                );
            }
        }
        for input in [
            "```\na\n```|",
            "run ```foo```|",
            "- item|",
            "- ```rs\n  x\noutside|",
            "\n    ~~~^^^\n|",
        ] {
            assert_eq!(apply(input, Key::Enter, false), None, "{input}");
        }
        assert_eq!(
            apply("~~~\nx\n~~~|", Key::ArrowRight, false).as_deref(),
            Some("~~~\nx\n~~~\n|")
        );
        assert_eq!(
            apply("~~~\nx\n~|~~", Key::ArrowDown, false).as_deref(),
            Some("~~~\nx\n~~~\n|")
        );
    }

    #[test]
    fn quoted_fences_preserve_the_container_and_end_at_the_matching_closer() {
        for (input, expected) in [
            ("> ```rust|", "> ```rust\n> |"),
            ("> ```rust\n> let x = 1;|", "> ```rust\n> let x = 1;\n> |"),
            ("> > ~~~\n> >   코드|", "> > ~~~\n> >   코드\n> >   |"),
            (">> ```\n>> a|\n>> ```", ">> ```\n>> a\n>> |\n>> ```"),
            ("> ```\n> > ```|", "> ```\n> > ```\n> |"),
            ("> ```\n> code\n> \n> |", "> ```\n> code\n> ```\n> |"),
            ("- > ```js|", "- > ```js\n  > |"),
            ("> - ```js|", "> - ```js\n>   |"),
        ] {
            for shift in [false, true] {
                assert_eq!(
                    apply(input, Key::Enter, shift).as_deref(),
                    Some(expected),
                    "{input}"
                );
            }
        }
        assert_eq!(
            apply("> > ~~~\n> > x\n> > ~~~|", Key::Enter, true).as_deref(),
            Some("> > ~~~\n> > x\n> > ~~~\n> > |")
        );
        assert_eq!(
            apply("> ```\n> x\n> ```|", Key::ArrowDown, false).as_deref(),
            Some("> ```\n> x\n> ```\n> |")
        );
        for input in [
            "> ```\n> x\n> ```|",
            ">> ~~~\n>> x\n>> ~~~|",
            "> ```\n> x\nnormal|",
        ] {
            assert_eq!(apply(input, Key::Enter, false), None);
        }
        assert_eq!(
            apply("> ```\n>   code|", Key::Tab, true).as_deref(),
            Some("> ```\n> code|")
        );
    }

    #[test]
    fn indentation_keeps_subtrees_and_code_inside_the_list() {
        for (before, shift, after) in [
            ("- a\n- b|\n  - c\n- d", false, "- a\n  - b|\n    - c\n- d"),
            ("1. a\n2. b|\n3. c", false, "1. a\n   1. b|\n2. c"),
            ("- a\n  - b|\n\t- c", true, "- a\n- b|\n  - c"),
            ("1. a\n   1. b|\n2. c", true, "1. a\n2. b|\n3. c"),
            (
                "9. p\n   1. a|\n   2. b\n      - child\n10. c",
                true,
                "9. p\n10. a|\n    1. b\n       - child\n11. c",
            ),
            ("- ```js\n    code|", true, "- ```js\n  code|"),
            ("```\na|\n```", false, "```\na  |\n```"),
        ] {
            assert_eq!(
                apply(before, Key::Tab, shift).as_deref(),
                Some(after),
                "{before}"
            );
        }
        assert_eq!(
            apply("- a\n\t- - -|\n\t  child", Key::Tab, true).as_deref(),
            Some("- a\n- - -|\n  child")
        );
        assert!(apply("- first|", Key::Tab, false).is_none());
        assert!(apply("- ```js\n  code|", Key::Tab, true).is_none());
        let mut text = "```\na\nb\n```".to_owned();
        let edit = key(&text, 4..8, Key::Tab, false).unwrap();
        assert_eq!(edit.apply(&mut text, 4..8), 6..12);
        assert_eq!(text, "```\n  a\n  b\n```");
    }

    #[test]
    fn shift_enter_continues_tasks_renumbers_siblings_and_exits_blank_items() {
        for (input, output) in [
            ("- [x] 완료|", "- [x] 완료\n- [ ] |"),
            ("+ hello |again", "+ hello \n+ |again"),
            ("09) a|", "09) a\n10) |"),
            ("1. a|\n2. b\n\n3. c", "1. a\n2. |\n3. b\n\n4. c"),
            ("8. h|\n9. i\n   - sub", "8. h\n9. |\n10. i\n    - sub"),
            (
                "1. a|\n2. b\n   ```\n   3. code\n   ```\n3. c",
                "1. a\n2. |\n3. b\n   ```\n   3. code\n   ```\n4. c",
            ),
            ("- one\n- |", "- one\n|"),
            ("1. a\n   - b\n   - |\n2. c", "1. a\n   - b\n2. |\n3. c"),
        ] {
            assert_eq!(
                apply(input, Key::Enter, true).as_deref(),
                Some(output),
                "{input}"
            );
        }
        for input in ["-|", "|- item", "simple text|", "- - -|"] {
            assert!(apply(input, Key::Enter, true).is_none(), "{input}");
        }
    }
}
