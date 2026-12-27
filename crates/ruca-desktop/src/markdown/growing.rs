//! A text that is drawn again and again while it is written. What came is parsed anew only from the
//! block before the last one, and what the next letters decide is held back, so that nothing that
//! was shown is taken back: no asterisks that turn into bold, no pipes that turn into a table.
use super::{html, parser, plain_events};
use egui_commonmark::Block;
use pulldown_cmark::{Event, Tag};
use std::borrow::Cow;

#[derive(Default)]
pub(crate) struct Growing {
    text: String,
    /// More of the text is to come.
    open: bool,
    /// Something in the text can change what stands far before it.
    joined: bool,
    pub(crate) blocks: Vec<Block>,
    /// Where each block begins, at the start of a line.
    starts: Vec<usize>,
}

impl Growing {
    pub(crate) fn update(&mut self, text: &str, open: bool) {
        if self.open == open && self.text == text {
            return;
        }
        let grew = text.starts_with(&self.text);
        // An address or a note that is given at the end is for all of the text.
        self.joined = grew && self.joined || text.contains("]:");
        let mut kept = self.settled(grew);
        let mut rest = shown(&text[self.start(kept)..], open);
        if !self.joined && parser(&rest).any(|event| is_html(&event)) {
            // It can hold everything up to where it ends.
            self.joined = true;
            kept = 0;
            rest = shown(text, open);
        }
        let from = self.start(kept);
        let old = self.blocks.split_off(kept);
        self.starts.truncate(kept);
        let mut old = old.into_iter();
        let (mut events, mut depth, mut start) = (vec![], 0, 0);
        let mut coming = plain_events(&rest).into_iter().peekable();
        while let Some((event, at)) = coming.next() {
            if events.is_empty() {
                start = rest[..at.start].rfind('\n').map_or(0, |end| end + 1);
            }
            depth += html::step(&event);
            events.push((event.into_static(), at));
            if depth > 0 && coming.peek().is_some() {
                continue;
            }
            let block = Block::new(std::mem::take(&mut events));
            // One that stayed as it was keeps the room it has.
            let same = old.next().filter(|old| old.events().eq(block.events()));
            self.blocks.push(same.unwrap_or(block));
            self.starts.push(from + start);
        }
        (self.text, self.open) = (text.to_owned(), open);
    }

    /// How many blocks stay as they are when more comes. A line below the last one can still make
    /// it a heading, or the name of a definition.
    fn settled(&self, grew: bool) -> usize {
        match grew && !self.joined {
            true => self.blocks.len().saturating_sub(2),
            false => 0,
        }
    }

    fn start(&self, block: usize) -> usize {
        match block {
            0 => 0,
            block => self.starts[block],
        }
    }
}

fn is_html(event: &Event) -> bool {
    matches!(
        event,
        Event::Html(_) | Event::InlineHtml(_) | Event::Start(Tag::HtmlBlock)
    )
}

fn shown(text: &str, open: bool) -> Cow<'_, str> {
    match open {
        true => calm(text),
        false => Cow::Borrowed(text),
    }
}

/// A line without its indentation and the marks of the quotes around it.
fn bare(line: &str) -> &str {
    line.trim_start_matches([' ', '\t', '>'])
}

/// The same without the marks of a list.
fn item(line: &str) -> &str {
    let mut line = bare(line);
    loop {
        let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
        let mark = match line.len() - digits.len() {
            0 => line.strip_prefix(['-', '*', '+']),
            1..=9 => digits.strip_prefix(['.', ')']),
            _ => None,
        };
        match mark.filter(|rest| rest.starts_with([' ', '\t'])) {
            Some(rest) => line = bare(rest),
            None => return line,
        }
    }
}

/// How many of the letter it begins with stand there together, if that is one of `of`.
fn run(text: &str, of: &[u8]) -> usize {
    let first = text.bytes().next().filter(|first| of.contains(first));
    first.map_or(0, |first| text.bytes().take_while(|b| *b == first).count())
}

/// What of a text that begins with a block can be shown before the rest is there. Emphasis and code
/// that have begun are closed.
fn calm(text: &str) -> Cow<'_, str> {
    let last = text.rfind('\n').map_or(0, |end| end + 1);
    // The marks of the code block that the text ends in.
    let mut fence: Option<&str> = None;
    // The table that the text ends in, and how many of its lines are whole.
    let mut table: Option<(usize, usize)> = None;
    // The block that the last line belongs to.
    let mut leaf = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let whole = line.ends_with('\n');
        let begins = item(line);
        if let Some(open) = fence {
            let marks = run(bare(line), &open.as_bytes()[..1]);
            if marks > 0 && bare(line)[marks..].trim().is_empty() {
                if !whole {
                    return Cow::Borrowed(&text[..at]);
                }
                if marks >= open.len() {
                    fence = None;
                }
            }
            leaf = at + line.len();
        } else {
            let marks = run(begins, b"`~");
            if marks >= 3 && !begins[marks..].contains('`') {
                if !whole {
                    // The name of the language is still to come.
                    return Cow::Borrowed(&text[..at]);
                }
                fence = Some(&begins[..marks]);
            } else if line.trim().is_empty() {
                // More can come in it.
                if whole {
                    leaf = at + line.len();
                }
            } else if begins.len() < line.trim_start().len() || begins.starts_with(['#', '|']) {
                leaf = at;
            }
        }
        table = match table {
            _ if fence.is_some() || !begins.starts_with('|') => None,
            Some((from, lines)) => Some((from, lines + usize::from(whole))),
            None => Some((at, usize::from(whole))),
        };
        at += line.len();
    }
    if fence.is_some() {
        return Cow::Borrowed(text);
    }
    if let Some((from, 0 | 1)) = table {
        return Cow::Borrowed(&text[..from]);
    }
    let (mut end, mut marks) = inline(&text[leaf..]);
    // Nothing stands in these yet.
    while let Some((at, _)) = marks.pop_if(|(at, mark)| *at + mark.len() == end) {
        end = at;
    }
    let end = leaf + end;
    let line = &text[last.min(end)..end];
    if undecided(line) || undecided(item(line)) {
        return Cow::Borrowed(&text[..last]);
    }
    if marks.is_empty() {
        return Cow::Borrowed(&text[..end]);
    }
    let mut closed = text[..end].trim_end().to_owned();
    closed.extend(marks.iter().rev().map(|(_, mark)| *mark));
    Cow::Owned(closed)
}

/// Whether a line has nothing yet but what can be the mark of a list, a heading, a rule, a quote or
/// of the heading above it.
fn undecided(line: &str) -> bool {
    let line = line.trim();
    let marks = |b: u8| b"-+*#=_~`|>:".contains(&b);
    let number = line.trim_end_matches(['.', ')']);
    !line.is_empty()
        && (line.bytes().all(marks)
            || number.len() <= 9 && number.bytes().all(|b| b.is_ascii_digit()))
}

/// How much of a paragraph can be told what it is, and the marks of the emphasis and the code that
/// are open there, with their places.
fn inline(text: &str) -> (usize, Vec<(usize, &str)>) {
    let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
    let sign = |c: Option<char>| c.is_some_and(|c| !c.is_alphanumeric() && !c.is_whitespace());
    let mut open = vec![];
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let marks = run(rest, b"`*_~");
        match rest.as_bytes()[0] {
            b'\\' if rest.len() == 1 => return (at, open),
            b'\\' => at += 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            b'`' => {
                let code = &rest[marks..];
                let mut next = 0;
                let end = loop {
                    let Some(found) = code[next..].find('`') else {
                        break None;
                    };
                    let long = run(&code[next + found..], b"`");
                    next += found + long;
                    if long == marks {
                        break Some(next);
                    }
                };
                if let Some(end) = end {
                    at += marks + end;
                    continue;
                }
                let code = code.trim_end_matches('`');
                if code.trim().is_empty() {
                    return (at, open);
                }
                open.push((at, &rest[..marks]));
                return (at + marks + code.len(), open);
            }
            b'[' => match link(rest) {
                Some(0) => return (at - usize::from(text[..at].ends_with('!')), open),
                Some(end) => at += end,
                None => at += 1,
            },
            b'<' if rest[1..]
                .starts_with(|c: char| c.is_ascii_alphabetic() || "/!".contains(c)) =>
            {
                match start(rest).find('>') {
                    Some(end) => at += end + 1,
                    None if rest.len() <= LONG => return (at, open),
                    None => at += 1,
                }
            }
            // It can stand for a sign, as `&nbsp;` does.
            b'&' if rest.len() <= 32
                && rest[1..]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'#') =>
            {
                return (at, open);
            }
            // A tag or a picture can begin with it.
            b'<' | b'!' if rest.len() == 1 => return (at, open),
            b'*' | b'_' | b'~' => {
                let mark = &rest[..marks];
                let before = text[..at].chars().next_back();
                let after = rest[marks..].chars().next();
                if after.is_none() {
                    return (at, open);
                }
                let word = mark.starts_with('_');
                let ends =
                    !space(before) && (!(word || sign(before)) || space(after) || sign(after));
                // `2**10` is no bold text, but a word in Hangul can go on in bold.
                let inside = marks > 1 && !word && !before.is_some_and(|c| c.is_ascii());
                let begins = !space(after)
                    && (space(before) || sign(before) || inside)
                    && (marks == 2 || !mark.starts_with('~'));
                match open.last_mut() {
                    Some((_, last)) if ends && last.starts_with(&mark[..1]) => {
                        *last = &last[marks.min(last.len())..];
                        if last.is_empty() {
                            open.pop();
                        }
                    }
                    _ if begins => open.push((at, mark)),
                    _ => {}
                }
                at += marks;
            }
            _ => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    (text.len(), open)
}

/// A link or a tag that is longer without an end is none.
const LONG: usize = 2000;

/// As much as a link or a tag is looked for in: a text can have a bracket at every letter.
fn start(text: &str) -> &str {
    &text[..text.floor_char_boundary(LONG)]
}

/// Where the link ends that the text begins with. None if it is no link, and 0 if that cannot be
/// told yet.
fn link(text: &str) -> Option<usize> {
    let unfinished = (text.len() <= LONG).then_some(0);
    let text = start(text);
    let end = |text: &str, open: char, close: char| {
        let (mut depth, mut skip) = (0, false);
        text.char_indices().find_map(|(at, c)| {
            match c {
                _ if skip => skip = false,
                '\\' => skip = true,
                c if c == open => depth += 1,
                c if c == close => depth -= 1,
                _ => {}
            }
            (depth == 0 && c == close).then_some(at + 1)
        })
    };
    let Some(name) = end(text, '[', ']') else {
        return unfinished;
    };
    match text[name..].chars().next() {
        None => unfinished,
        Some('(') => match end(&text[name..], '(', ')') {
            Some(address) => Some(name + address),
            None => unfinished,
        },
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests;
