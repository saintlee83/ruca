//! Links that are pasted into a message box keep their addresses, and an address pasted over words
//! makes a link of them, by Orca's rules (its `native-chat-pasted-links.ts`). The HTML that a page
//! or a document leaves on the clipboard is only read as tokens: nothing in it runs or is fetched.
use super::{composer, hidden};
use crate::terminal::image_paste;
use eframe::egui::{Event, Id, Ui};
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, states::RawKind,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use url::Url;

/// The dump of a page has more links than this. Its words are pasted without any.
const MOST_LINKS: usize = 256;
/// How much of the page is compared with the words, before each link is looked for by its label.
const MOST_NODES: usize = 10_000;
const MOST_COMPARED: usize = 64 * 1024;
/// How far all labels of a paste are looked for. A short one inside of words is found again and
/// again.
const MOST_SEARCHED: usize = 2 * 1024 * 1024;
/// How long the page may be read, looked at after each part. A tag of a megabyte takes the
/// tokenizer seconds, since it compares each attribute with all before it.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 5_000 } else { 500 });
const PART: usize = 16 * 1024;

/// Gives what this frame pastes into the message box `field` its addresses. Called before anything
/// else takes the paste, with the `draft` as it is.
pub(super) fn keep(ui: &Ui, field: Id, draft: &str) {
    let pastes = ui.input(|i| {
        let words = |event: &Event| matches!(event, Event::Paste(text) if !text.is_empty());
        // With Shift, the paste command brings the words alone, as in browsers.
        !(i.modifiers.command && i.modifiers.shift) && i.events.iter().any(words)
    });
    if !pastes || !ui.memory(|m| m.has_focus(field)) {
        return;
    }
    let range = composer::bytes(draft, composer::selected(ui, field));
    let start = range.start;
    if composer::in_code(ui, draft, start) {
        return;
    }
    let html = image_paste::html_request(ui.ctx(), field);
    let mut selected = Some(&draft[range]);
    let mut changed = false;
    ui.input_mut(|i| {
        for event in &mut i.events {
            let Event::Paste(text) = event else { continue };
            let selected = selected.take().unwrap_or_default();
            let kept = html.as_deref().and_then(|html| with_links(text, html));
            if let Some(mut new) = kept.or_else(|| over_words(selected, text)) {
                if new.starts_with('[') && unmakes(&draft[..start]) {
                    new.insert(0, ' ');
                }
                *text = new;
                changed = true;
            }
        }
    });
    if changed {
        composer::undo_point(ui, field, draft);
    }
}

/// `words` as a link to the address that is pasted over them.
fn over_words(words: &str, pasted: &str) -> Option<String> {
    let href = pasted.trim();
    let takes = !words.trim().is_empty()
        && !words.contains(['\r', '\n'])
        && !words.contains("](")
        && !href.contains(char::is_whitespace)
        && address(href).is_some()
        && address(words.trim()).is_none();
    // Nothing in code is markup, and it can be a label as it is.
    let code = words
        .strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
        .is_some_and(|code| !code.trim().is_empty() && !code.contains('`'));
    takes.then(|| link(words, href, if code { &[] } else { MARKS }))
}

/// What ends a label, or begins what goes on behind it: code, or an address in angle brackets, which
/// would be the link instead.
const MARKS: &[char] = &['\\', '[', ']', '`', '<'];

fn address(href: &str) -> Option<Url> {
    let url = Url::parse(href).ok()?;
    ["http", "https", "mailto"]
        .contains(&url.scheme())
        .then_some(url)
}

/// With a backslash before each of the `marks` in the label. The address stays the one that a
/// browser reads in `href`, also once Markdown has read it.
fn link(label: &str, href: &str, marks: &[char]) -> String {
    let mut link = String::from("[");
    for c in label.chars() {
        if marks.contains(&c) {
            link.push('\\');
        }
        link.push(c);
    }
    link.push_str("](");
    // Whether the path is over, and whether `;` would end what Markdown takes for a character.
    let (mut query, mut named) = (false, false);
    for c in href.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')) {
        match c {
            '\\' if !query => link.push('/'),
            '(' | ')' | '\\' => link.push_str(&format!("%{:02X}", u32::from(c))),
            ';' if named => link.push_str("%3B"),
            c if c.is_whitespace() => {
                let bytes = c.to_string().into_bytes();
                link.extend(bytes.iter().map(|byte| format!("%{byte:02X}")));
            }
            c => link.push(c),
        }
        query |= matches!(c, '?' | '#');
        named = c == '&' || named && (c == '#' || c.is_ascii_alphanumeric());
    }
    link.push(')');
    link
}

/// Whether a link right behind this would be a picture, or none at all.
fn unmakes(before: &str) -> bool {
    before.ends_with(['!', '\\'])
}

/// The `text` with the links of the `html` that was copied with it. None if it has none for it.
fn with_links(text: &str, html: &str) -> Option<String> {
    // The words are Markdown with its own links already, as some apps copy them.
    if text.contains("](") {
        return None;
    }
    let page = Page::read(html)?;
    let places = page.places(text);
    let mut new = String::new();
    let mut cursor = 0;
    let mut left = MOST_SEARCHED;
    let mut linked = false;
    for (n, (href, label)) in page.links.iter().enumerate() {
        let at = match &places {
            Some(places) => Some(places[n]),
            None => find(text, label, cursor, &mut left),
        };
        let Some(at) = at.filter(|at| *at >= cursor && !label.is_empty()) else {
            continue;
        };
        let end = at + label.len();
        let known = address(href).is_some_and(|url| {
            address(label).as_ref() != Some(&url) && href.strip_prefix("mailto:") != Some(label)
        });
        new.push_str(&text[cursor..at]);
        if known {
            if unmakes(&new) {
                new.push(' ');
            }
            new.push_str(&link(label, href, MARKS));
            linked = true;
        } else {
            new.push_str(label);
        }
        // Also behind one that is no link: the next label is not to be found inside of it.
        cursor = end;
    }
    new.push_str(&text[cursor..]);
    linked.then_some(new)
}

/// Where `label` stands next in the text, not as a part of a longer word.
fn find(text: &str, label: &str, from: usize, left: &mut usize) -> Option<usize> {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let (first, last) = (label.chars().next()?, label.chars().next_back());
    let mut start = from;
    while *left > 0 {
        let found = text[start..].find(label);
        *left = left.saturating_sub(found.map_or(text.len() - start, |at| at + 1));
        let at = start + found?;
        let end = at + label.len();
        let inside = word(Some(first)) && word(text[..at].chars().next_back())
            || word(last) && word(text[end..].chars().next());
        if !inside {
            return Some(at);
        }
        start = at + first.len_utf8();
    }
    None
}

fn skip(text: &str, at: usize) -> usize {
    text.len() - text[at..].trim_start().len()
}

/// Behind the marker that the words of a list have before an item.
fn item(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let marker = match digits {
        0 => rest.strip_prefix(['-', '•', '*']),
        1..=10 => rest[digits..].strip_prefix(['.', ')']),
        _ => None,
    };
    let body = marker.map(|rest| rest.trim_start_matches([' ', '\t', '\u{a0}']));
    match (marker, body) {
        (Some(marker), Some(body)) if body.len() < marker.len() => text.len() - body.len(),
        _ => at,
    }
}

enum Piece {
    Words(String),
    Item,
    /// The next link.
    Link,
}

/// What of a page can be seen.
#[derive(Default)]
struct Page {
    pieces: Vec<Piece>,
    /// The address and the words of each link.
    links: Vec<(String, String)>,
    /// The last link still goes on.
    open: bool,
    /// The tag whose content is hidden, and how many of its name are open.
    hidden: Option<(html5ever::LocalName, usize)>,
    /// How many blocks of code are open.
    code: usize,
    nodes: usize,
    words: usize,
}

impl Page {
    fn read(html: &str) -> Option<Self> {
        let mut tags = html.as_bytes().windows(3);
        let anchor =
            |tag: &[u8]| tag[..2].eq_ignore_ascii_case(b"<a") && tag[2].is_ascii_whitespace();
        if !tags.any(anchor) {
            return None;
        }
        let input = BufferQueue::default();
        let parser = Tokenizer::new(Sink::default(), Default::default());
        let (began, mut rest) = (Instant::now(), html);
        while !rest.is_empty() && began.elapsed() < PATIENCE {
            let (part, next) = rest.split_at(rest.floor_char_boundary(PART));
            input.push_back(part.into());
            let _ = parser.feed(&input);
            rest = next;
        }
        if !rest.is_empty() {
            return None;
        }
        parser.end();
        let mut page = parser.sink.0.into_inner();
        for (_, label) in &mut page.links {
            *label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        (1..=MOST_LINKS).contains(&page.links.len()).then_some(page)
    }

    /// Where in the `text` each link begins, if both say the same up to the last one. What stands
    /// between them counts too: an earlier copy of a label can be no link.
    fn places(&self, text: &str) -> Option<Vec<usize>> {
        if self.nodes > MOST_NODES || self.words > MOST_COMPARED {
            return None;
        }
        let mut at = 0;
        let mut places = vec![];
        for piece in &self.pieces {
            match piece {
                Piece::Item => at = item(text, skip(text, at)),
                Piece::Link => {
                    at = skip(text, at);
                    if !text[at..].starts_with(&self.links[places.len()].1) {
                        return None;
                    }
                    places.push(at);
                    if places.len() == self.links.len() {
                        return Some(places);
                    }
                }
                Piece::Words(words) => {
                    for word in words.split_whitespace() {
                        at = skip(text, at);
                        if !text[at..].starts_with(word) {
                            return None;
                        }
                        at += word.len();
                    }
                }
            }
        }
        None
    }

    fn tag(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        self.nodes += 1;
        let name = tag.name.as_ref();
        let opens = tag.kind == StartTag;
        let raw = match name {
            _ if !opens => TokenSinkResult::Continue,
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" | "iframe" | "noembed" | "noframes" | "xmp" => {
                TokenSinkResult::RawData(RawKind::Rawtext)
            }
            "title" | "textarea" => TokenSinkResult::RawData(RawKind::Rcdata),
            _ => TokenSinkResult::Continue,
        };
        if let Some((hidden, depth)) = &mut self.hidden {
            if *hidden == tag.name {
                *depth = if opens { *depth + 1 } else { *depth - 1 };
                if *depth == 0 {
                    self.hidden = None;
                }
            }
            return raw;
        }
        let given = |key: &str| {
            let found = tag.attrs.iter().find(|a| &*a.name.local == key);
            found.map(|a| a.value.to_string())
        };
        let empty = ["br", "img", "hr", "input", "wbr", "meta", "link", "col"].contains(&name);
        if opens && !tag.self_closing && !empty {
            let gone = given("style").is_some_and(|style| {
                let style = style.to_ascii_lowercase().replace(char::is_whitespace, "");
                style
                    .split(';')
                    .any(|rule| rule.starts_with("display:none"))
            });
            let unread = [
                "script", "style", "template", "title", "iframe", "noembed", "noframes",
            ];
            if gone || given("hidden").is_some() || unread.contains(&name) {
                self.hidden = Some((tag.name.clone(), 1));
                return raw;
            }
        }
        match name {
            "li" if opens => self.pieces.push(Piece::Item),
            "pre" if opens => self.code += 1,
            "pre" => self.code = self.code.saturating_sub(1),
            "a" => {
                self.open = false;
                // Code that is copied stays code, however much of it a page links.
                if let Some(href) = given("href").filter(|_| opens && self.code == 0)
                    && self.links.len() <= MOST_LINKS
                {
                    let href = href.trim_end_matches(|c| c <= ' ');
                    let href =
                        href.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
                    // The user has not seen what is hidden in an address.
                    let href = hidden::strip(href, None, None).0;
                    self.links.push((href, String::new()));
                    self.pieces.push(Piece::Link);
                    self.open = true;
                }
            }
            _ => {}
        }
        raw
    }

    fn text(&mut self, text: &str) {
        if self.hidden.is_some() {
            return;
        }
        self.nodes += 1;
        self.words += text.len();
        if self.open
            && let Some((_, label)) = self.links.last_mut()
        {
            label.push_str(text);
        }
        if self.words <= MOST_COMPARED {
            self.pieces.push(Piece::Words(text.to_owned()));
        }
    }
}

#[derive(Default)]
struct Sink(RefCell<Page>);

impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut page = self.0.borrow_mut();
        match token {
            TagToken(tag) => return page.tag(&tag),
            CharacterTokens(text) => page.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

#[cfg(test)]
mod tests;
