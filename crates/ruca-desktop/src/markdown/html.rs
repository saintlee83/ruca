//! The HTML that people write in GitHub's Markdown, as events of the Markdown parser.
//!
//! [`shape`] gives back a document without any HTML of its own. A tag of [`TAGS`] becomes what
//! Markdown has for it, a comment goes, and everything else is text. What Markdown has no event
//! for stays as a fixed tag in an event of its own: `<details>`, `<details open>` and `<summary>`
//! with their ends as `Event::Html`, `<ins>` and its end as `Event::InlineHtml`.
//!
//! Every start has its end, whatever the document leaves open or closes twice, and quotes, lists
//! and sections nest no deeper than [`MAX_NESTED`], so drawing them cannot run out of stack.

use pulldown_cmark::{CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Parser, Tag, TagEnd};
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

pub(crate) type Events<'a> = Vec<(Event<'a>, Range<usize>)>;

/// Orca's list of allowed tags, without its form field, and with a few that GitHub allows too.
/// shortcut: the tags of a table only lay out lines and the gaps between cells, until its
/// columns matter enough to make it one of the parser's own.
const TAGS: &str = "a abbr b blockquote br caption center cite code dd del details dfn div dl dt em \
    figcaption figure h1 h2 h3 h4 h5 h6 hr i img ins kbd li mark ol p picture pre q rp rt \
    ruby s samp section small source span strike strong sub summary sup table tbody td tfoot \
    th thead tr tt u ul var wbr";

/// Quotes, lists and sections inside one another. What is deeper is drawn without its frame.
const MAX_NESTED: usize = 12;
/// Tags without an end that are remembered. A further one has no effect.
const MAX_OPEN: usize = 256;

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\A</?([A-Za-z][^\s<>/"'=]*)(?:[^<>"']|"[^"]*"|'[^']*')*>"#)
        .expect("a fixed pattern")
});
static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"([^\s"'<>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'<>]+)))?"#)
        .expect("a fixed pattern")
});
/// The end of a comment, looked for behind its `<!--`. HTML takes two that end at once.
static COMMENT_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A-?>|--!?>").expect("a fixed pattern"));
static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(?:#[0-9]{1,7}|#[xX][0-9a-fA-F]{1,6}|[A-Za-z][A-Za-z0-9]{1,31});")
        .expect("a fixed pattern")
});

/// Whether a section that opens and closes starts here, and whether the document has it open.
pub(crate) fn section(event: &Event) -> Option<bool> {
    match event {
        Event::Html(tag) if &**tag == "<details>" => Some(false),
        Event::Html(tag) if &**tag == "<details open>" => Some(true),
        _ => None,
    }
}

/// 1 where something starts, -1 where it ends and 0 for what stands by itself.
pub(crate) fn step(event: &Event) -> i32 {
    match event {
        Event::Start(_) => 1,
        Event::End(_) => -1,
        Event::Html(tag) if tag.starts_with("</") => -1,
        Event::Html(_) => 1,
        _ => 0,
    }
}

/// The events of `text`, taken from the parser, without its HTML.
pub(crate) fn shape<'a>(
    text: &str,
    events: &mut impl Iterator<Item = (Event<'a>, Range<usize>)>,
) -> Events<'a> {
    let mut shaper = Shaper::default();
    while let Some((event, at)) = events.next() {
        if !matches!(event, Event::Start(Tag::HtmlBlock)) {
            shaper.markdown(event, at);
            continue;
        }
        // It comes line by line, and a tag can take several.
        let mut html = String::new();
        let mut lines = vec![(0, at.start)];
        for (event, at) in events.by_ref() {
            match event {
                Event::Html(line) | Event::Text(line) => {
                    lines.push((html.len(), at.start));
                    html.push_str(&line);
                }
                Event::End(_) => break,
                _ => {}
            }
        }
        let place = |offset: usize| {
            let (from, start) = lines[lines.partition_point(|(from, _)| *from <= offset) - 1];
            text.floor_char_boundary((start + offset - from).min(at.end))
        };
        shaper.settle(at.start);
        shaper.html(&html, place);
        shaper.settle(at.end);
    }
    shaper.close(0, text.len());
    shaper.out
}

/// What something that is open can hold.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// It stands in a line itself, as formatting and links do.
    Inline,
    /// Lines, and it ends where a block begins.
    Lines,
    /// Lines and nothing else: a heading, a cell, a summary.
    OnlyLines,
    /// Lines and blocks: an item of a list.
    Both,
    Blocks,
    List,
    /// Text as it is: code.
    Raw,
    /// Text that stands for a picture.
    Alternative,
}

struct Open<'a> {
    /// The tag that ends it. Empty for Markdown's own.
    tag: &'static str,
    place: Place,
    /// Nothing is drawn for one without.
    end: Option<Event<'a>>,
    /// Its start among the events.
    start: usize,
    filled: bool,
    /// Tells Markdown's own apart, and is 0 for the others.
    number: usize,
}

#[derive(Default)]
struct Shaper<'a> {
    out: Events<'a>,
    open: Vec<Open<'a>>,
    /// Where those in `open` stand that are more than `Inline`.
    holders: Vec<usize>,
    /// Where Markdown's own stood in `open`, and their numbers. HTML can have ended them.
    markdown: Vec<(usize, usize)>,
    number: usize,
    nested: usize,
    links: usize,
    code: usize,
    /// What comes before the next text, if there is text before it.
    breaks: bool,
    space: bool,
}

type Pair<'a> = Option<(Event<'a>, Event<'a>)>;

fn pair(tag: Tag) -> Pair {
    let end = Event::End(tag.to_end());
    Some((Event::Start(tag), end))
}

fn marker<'a>(start: &'static str, end: &'static str) -> Pair<'a> {
    Some((Event::Html(start.into()), Event::Html(end.into())))
}

fn links(end: Option<&Event>) -> bool {
    matches!(end, Some(Event::End(TagEnd::Link)))
}

fn nests(end: Option<&Event>) -> bool {
    match end {
        Some(Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_))) => true,
        Some(Event::Html(tag)) => &**tag == "</details>",
        _ => false,
    }
}

impl<'a> Shaper<'a> {
    fn holder(&self) -> Option<&Open<'a>> {
        self.holders.last().map(|&at| &self.open[at])
    }

    fn place(&self) -> Option<Place> {
        self.holder().map(|open| open.place)
    }

    fn push(&mut self, tag: &'static str, place: Place, pair: Pair<'a>, at: Range<usize>) {
        if place != Place::Inline {
            self.holders.push(self.open.len());
        }
        if !matches!(place, Place::Inline | Place::Alternative) {
            (self.breaks, self.space) = (false, false);
        }
        let start = self.out.len();
        let end = pair.map(|(start, end)| {
            self.out.push((start, at));
            end
        });
        self.links += usize::from(links(end.as_ref()));
        self.nested += usize::from(nests(end.as_ref()));
        self.code += usize::from(matches!(tag, "code" | "kbd" | "samp" | "tt"));
        self.open.push(Open {
            tag,
            place,
            end,
            start,
            filled: false,
            number: 0,
        });
    }

    fn pop(&mut self, at: usize) {
        let Some(open) = self.open.pop() else {
            return;
        };
        self.links -= usize::from(links(open.end.as_ref()));
        self.nested -= usize::from(nests(open.end.as_ref()));
        self.code -= usize::from(matches!(open.tag, "code" | "kbd" | "samp" | "tt"));
        if open.place != Place::Inline {
            self.holders.pop();
        }
        if !matches!(open.place, Place::Inline | Place::Alternative) {
            self.space = false;
            // In an item the text after a block starts a line of its own.
            self.breaks = self.place() == Some(Place::Both);
            if let Some(&holder) = self.holders.last() {
                self.open[holder].filled = true;
            }
        }
        if let Some(end) = open.end {
            let start = &mut self.out[open.start].1;
            if open.number == 0 {
                start.end = at.max(start.start);
            }
            self.out.push((end, at..at));
        }
    }

    /// Ends everything from `from` on.
    fn close(&mut self, from: usize, at: usize) {
        while self.open.len() > from {
            self.pop(at);
        }
    }

    /// Where a block of the document ends, or the next begins: ends what HTML has open in a
    /// line. A quote, a list, a section and a line that has no text yet go on.
    fn settle(&mut self, at: usize) {
        while let Some(open) = self.open.last()
            && open.number == 0
            && match open.place {
                Place::Inline | Place::Lines | Place::Raw | Place::Alternative => true,
                Place::OnlyLines => open.filled,
                Place::Both | Place::Blocks | Place::List => false,
            }
        {
            self.pop(at);
        }
    }

    /// The next text starts a line of its own.
    fn end_line(&mut self, at: usize) {
        match self.holders.last() {
            Some(&holder) if self.open[holder].place == Place::Lines && self.links == 0 => {
                self.close(holder, at);
            }
            _ => self.breaks = true,
        }
    }

    /// Makes room for text, with the break or the space that comes before it. `filled` for text
    /// or a picture itself, not for formatting that begins.
    fn line(&mut self, at: usize, filled: bool) {
        if !matches!(
            self.place(),
            Some(Place::Lines | Place::OnlyLines | Place::Both)
        ) {
            self.push("", Place::Lines, pair(Tag::Paragraph), at..at);
        }
        let holder = self.holders[self.holders.len() - 1];
        let holder = &mut self.open[holder];
        if !holder.filled {
            holder.filled = filled;
        } else if self.breaks && self.links == 0 && holder.tag != "summary" {
            self.out.push((Event::HardBreak, at..at));
        } else if self.breaks || self.space {
            self.out.push((Event::Text(" ".into()), at..at));
        }
        (self.breaks, self.space) = (false, false);
    }

    fn markdown(&mut self, event: Event<'a>, at: Range<usize>) {
        let place = self.place();
        let raw = matches!(place, Some(Place::Raw | Place::Alternative));
        match event {
            Event::Start(tag) => {
                self.start(tag, at, raw);
                self.number += 1;
                let last = self.open.len() - 1;
                self.open[last].number = self.number;
                self.markdown.push((last, self.number));
            }
            Event::End(tag) => {
                let Some((open, number)) = self.markdown.pop() else {
                    return;
                };
                if self.open.get(open).is_some_and(|o| o.number == number) {
                    self.close(open, at.end);
                } else if !matches!(
                    tag,
                    TagEnd::Strong
                        | TagEnd::Emphasis
                        | TagEnd::Strikethrough
                        | TagEnd::Link
                        | TagEnd::Image
                ) {
                    self.settle(at.end);
                }
            }
            Event::Text(text) | Event::Code(text) if raw => {
                self.out.push((Event::Text(text), at));
            }
            Event::SoftBreak | Event::HardBreak if raw => {
                let gap = if place == Some(Place::Raw) { "\n" } else { " " };
                self.out.push((Event::Text(gap.into()), at));
            }
            Event::Text(text) => {
                self.line(at.start, true);
                let text = if self.code > 0 {
                    Event::Code(text)
                } else {
                    Event::Text(text)
                };
                self.out.push((text, at));
            }
            Event::SoftBreak => {
                if !self.breaks && self.holder().is_some_and(|holder| holder.filled) {
                    self.out.push((Event::SoftBreak, at));
                }
            }
            Event::HardBreak => self.breaks = true,
            Event::InlineHtml(html) | Event::Html(html) => {
                // One tag or comment, which can stand on several lines of a quote.
                self.html(&html, |offset| if offset == 0 { at.start } else { at.end });
            }
            Event::Rule => {
                self.settle(at.start);
                self.out.push((Event::Rule, at));
            }
            event => {
                self.line(at.start, true);
                self.out.push((event, at));
            }
        }
    }

    fn start(&mut self, tag: Tag<'a>, at: Range<usize>, raw: bool) {
        let place = match &tag {
            Tag::Strong
            | Tag::Emphasis
            | Tag::Strikethrough
            | Tag::Superscript
            | Tag::Subscript
            | Tag::Link { .. } => Place::Inline,
            Tag::Image { .. } => Place::Alternative,
            Tag::Paragraph => Place::Lines,
            Tag::Heading { .. } | Tag::TableCell | Tag::DefinitionListTitle => Place::OnlyLines,
            Tag::Item | Tag::DefinitionListDefinition => Place::Both,
            Tag::List(_) => Place::List,
            Tag::CodeBlock(_) | Tag::MetadataBlock(_) => Place::Raw,
            _ => Place::Blocks,
        };
        if matches!(place, Place::Inline | Place::Alternative) {
            if !raw {
                self.line(at.start, place == Place::Alternative);
            }
            let pair = pair(tag).filter(|(_, end)| place != Place::Inline || !self.is_open(end));
            self.push("", place, pair, at);
            return;
        }
        self.settle(at.start);
        // A heading or a summary around a paragraph, with empty lines between them.
        if self.place() == Some(Place::OnlyLines) {
            let summary = self.holder().is_some_and(|holder| holder.tag == "summary");
            match &tag {
                Tag::Paragraph => return self.push("", Place::Inline, None, at),
                Tag::Heading { .. } => {
                    let strong = pair(Tag::Strong).filter(|_| summary);
                    return self.push("", Place::Inline, strong, at);
                }
                _ => {
                    let holder = self.holders[self.holders.len() - 1];
                    self.close(holder, at.start);
                }
            }
        }
        let fits = match &tag {
            Tag::BlockQuote(_) | Tag::List(_) => self.nested < MAX_NESTED,
            Tag::Item => self.in_list(),
            _ => true,
        };
        if fits {
            self.push("", place, pair(tag), at);
        } else {
            self.push("", Place::Blocks, None, at);
        }
    }

    fn is_open(&self, end: &Event) -> bool {
        let mut last = self.open.iter().rev().take(MAX_OPEN);
        last.any(|open| open.end.as_ref() == Some(end))
    }

    /// Whether an item can begin: the list is drawn as one.
    fn in_list(&self) -> bool {
        self.holder()
            .is_some_and(|holder| holder.place == Place::List && holder.end.is_some())
    }

    /// Reads HTML. `place` tells where a byte of it stands in the document.
    fn html(&mut self, html: &str, place: impl Fn(usize) -> usize) {
        let (mut from, mut next) = (0, 0);
        // Looked for once: a document can begin any number of comments and end none.
        let mut comments_end = true;
        while let Some(at) = html[next..].find('<').map(|at| next + at) {
            let rest = &html[at..];
            next = at + 1;
            let (name, length) = if let Some(comment) = rest.strip_prefix("<!--") {
                let end = comments_end.then(|| COMMENT_END.find(comment)).flatten();
                let Some(end) = end else {
                    comments_end = false;
                    continue;
                };
                (None, "<!--".len() + end.end())
            } else if let Some(tag) = TAG.captures(rest)
                && let Some(name) = TAGS.split(' ').find(|t| t.eq_ignore_ascii_case(&tag[1]))
            {
                (Some(name), tag[0].len())
            } else {
                // It stays in the text around it.
                continue;
            };
            self.words(&html[from..at], from, &place);
            (from, next) = (at + length, at + length);
            if let Some(name) = name {
                self.tag(name, &rest[..length], place(at)..place(from));
            }
        }
        self.words(&html[from..], from, &place);
    }

    fn words(&mut self, run: &str, from: usize, place: &impl Fn(usize) -> usize) {
        let start = from + run.len() - run.trim_ascii_start().len();
        let at = place(start)..place(from + run.trim_ascii_end().len().max(start - from));
        if let Some(Place::Raw | Place::Alternative) = self.place() {
            // The line break after `<pre>` is not part of the code.
            let first = self.holder().is_some_and(|h| h.start + 1 == self.out.len());
            let run = run.strip_prefix('\n').filter(|_| first).unwrap_or(run);
            if !run.is_empty() {
                self.out.push((Event::Text(plain(run)), at));
            }
            return;
        }
        // A comment without its end would hide the rest on GitHub. Here it stays readable.
        let kept = run.contains("<!--");
        self.space |= run.starts_with(|c: char| c.is_ascii_whitespace());
        for line in run.trim_ascii().split(|c| kept && c == '\n') {
            let words = line.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
            self.breaks |= kept;
            if !words.is_empty() {
                self.line(at.start, true);
                let words = plain(&words);
                let text = if self.code > 0 {
                    Event::Code(words)
                } else {
                    Event::Text(words)
                };
                self.out.push((text, at.clone()));
            }
        }
        self.space |= run.ends_with(|c: char| c.is_ascii_whitespace());
    }

    fn tag(&mut self, name: &'static str, tag: &str, at: Range<usize>) {
        let ends = tag.starts_with("</");
        match self.place() {
            Some(Place::Alternative) => return,
            Some(Place::Raw) if name == "br" => {
                self.out.push((Event::Text("\n".into()), at));
                return;
            }
            Some(Place::Raw) if name != "pre" => return,
            _ => {}
        }
        match name {
            "br" => self.breaks = true,
            "img" if !ends => self.picture(tag, at),
            "hr" => {
                self.end_line(at.start);
                if !ends && self.links == 0 && self.place() != Some(Place::OnlyLines) {
                    self.out.push((Event::Rule, at));
                }
            }
            "td" | "th" => self.space = true,
            "caption" | "center" | "dd" | "div" | "dl" | "dt" | "figcaption" | "figure" | "p"
            | "section" | "table" | "tbody" | "tfoot" | "thead" | "tr" => self.end_line(at.start),
            "a" | "b" | "cite" | "code" | "del" | "dfn" | "em" | "i" | "ins" | "kbd" | "s"
            | "samp" | "strike" | "strong" | "sub" | "sup" | "tt" | "u" | "var" => {
                if ends {
                    let from = self.holders.last().map_or(0, |holder| holder + 1);
                    self.end(at.end, from, |open| open.tag == name);
                } else {
                    self.format(name, tag, at);
                }
            }
            "blockquote" | "details" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "ol"
            | "pre" | "summary" | "ul" => {
                if ends {
                    let heading = level(name).is_some();
                    let same =
                        |open: &Open| open.tag == name || heading && level(open.tag).is_some();
                    self.end(at.end, 0, same);
                    self.end_line(at.end);
                } else {
                    self.block(name, tag, at);
                }
            }
            // The rest says nothing about how its text is drawn here.
            _ => {}
        }
    }

    /// Ends the last one that `same` knows, from `from` on, and what is open in it. A tag in a
    /// table's cell ends nothing outside.
    fn end(&mut self, at: usize, from: usize, same: impl Fn(&Open) -> bool) {
        let found = (from..self.open.len())
            .rev()
            .take(MAX_OPEN)
            .take_while(|&i| self.open[i].end != Some(Event::End(TagEnd::TableCell)))
            .find(|&i| same(&self.open[i]));
        if let Some(open) = found {
            self.close(open, at);
        }
    }

    fn format(&mut self, name: &'static str, tag: &str, at: Range<usize>) {
        if self.open.len() >= MAX_OPEN {
            return;
        }
        let pair = match name {
            "b" | "strong" | "summary" => pair(Tag::Strong),
            "cite" | "dfn" | "em" | "i" | "var" => pair(Tag::Emphasis),
            "del" | "s" | "strike" => pair(Tag::Strikethrough),
            "sub" => pair(Tag::Subscript),
            "sup" => pair(Tag::Superscript),
            "ins" | "u" => Some((
                Event::InlineHtml("<ins>".into()),
                Event::InlineHtml("</ins>".into()),
            )),
            "a" => attribute(tag, "href")
                .filter(|href| !href.is_empty() && self.links == 0)
                .and_then(|href| {
                    pair(Tag::Link {
                        link_type: LinkType::Inline,
                        dest_url: href,
                        title: "".into(),
                        id: "".into(),
                    })
                }),
            _ if level(name).is_some() => pair(Tag::Strong),
            _ => None,
        };
        let pair = pair.filter(|(_, end)| !self.is_open(end));
        if pair.is_some() {
            self.line(at.start, false);
        }
        self.push(name, Place::Inline, pair, at);
    }

    fn block(&mut self, name: &'static str, tag: &str, at: Range<usize>) {
        self.end_line(at.start);
        if name == "li" {
            // The item before ends here, with or without its tag.
            let list = |open: &Open| open.place == Place::List;
            let last = self.holders.iter().rev().take(MAX_OPEN).copied();
            let item = last
                .take_while(|&i| !list(&self.open[i]))
                .find(|&i| self.open[i].tag == "li");
            if let Some(item) = item {
                self.close(item, at.start);
            }
            if self.in_list() {
                self.push(name, Place::Both, pair(Tag::Item), at);
            }
            return;
        }
        if self.open.len() >= MAX_OPEN {
            return;
        }
        if self.links > 0 || self.place() == Some(Place::OnlyLines) {
            // Only lines fit here. What ends with it is still known.
            if name == "summary" || level(name).is_some() {
                self.format(name, tag, at);
            } else {
                self.push(name, Place::Inline, None, at);
            }
            return;
        }
        if name == "summary" {
            let first = |open: &Open| open.tag == "details" && !open.filled && open.end.is_some();
            if self.holder().is_some_and(first) {
                self.push(
                    name,
                    Place::OnlyLines,
                    marker("<summary>", "</summary>"),
                    at,
                );
            } else {
                self.format(name, tag, at);
            }
            return;
        }
        if let Some(level) = level(name) {
            let heading = Tag::Heading {
                level,
                // Tells it from one of Markdown's, which has none here.
                id: Some("html".into()),
                classes: vec![],
                attrs: vec![],
            };
            self.push(name, Place::OnlyLines, pair(heading), at);
            return;
        }
        let (place, pair) = match name {
            "pre" => (Place::Raw, pair(Tag::CodeBlock(CodeBlockKind::Indented))),
            _ if self.nested >= MAX_NESTED => (Place::Blocks, None),
            "blockquote" => (Place::Blocks, pair(Tag::BlockQuote(None))),
            "ul" => (Place::List, pair(Tag::List(None))),
            "ol" => {
                let first = attribute(tag, "start").and_then(|start| start.parse().ok());
                (Place::List, pair(Tag::List(Some(first.unwrap_or(1)))))
            }
            _ if attribute(tag, "open").is_some() => {
                (Place::Blocks, marker("<details open>", "</details>"))
            }
            _ => (Place::Blocks, marker("<details>", "</details>")),
        };
        self.push(name, place, pair, at);
    }

    fn picture(&mut self, tag: &str, at: Range<usize>) {
        let [width, height] =
            ["width", "height"].map(|name| length(attribute(tag, name).as_deref().unwrap_or("")));
        // One point is there to be asked for, not to be seen. Its words are: an agent reads them.
        let unseen = [&width, &height]
            .iter()
            .any(|length| matches!(length.as_str(), "0" | "1"));
        let words = |name| {
            let text = attribute(tag, name).unwrap_or("".into());
            CowStr::from(text.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        let address = attribute(tag, "src").filter(|_| !unseen);
        let (dest_url, text) = (address.unwrap_or("".into()), words("alt"));
        if dest_url.is_empty() && text.is_empty() {
            return;
        }
        self.line(at.start, true);
        if dest_url.is_empty() {
            self.out.push((Event::Text(text), at));
            return;
        }
        let image = Tag::Image {
            link_type: LinkType::Inline,
            dest_url,
            title: words("title"),
            id: format!("{width}x{height}").into(),
        };
        self.out.push((Event::Start(image), at.clone()));
        if !text.is_empty() {
            self.out.push((Event::Text(text), at.clone()));
        }
        self.out.push((Event::End(TagEnd::Image), at.end..at.end));
    }
}

/// Whether an image stands in the text as a tag of HTML. One of Markdown asks for no size.
pub(crate) fn is_tag(link_type: LinkType, id: &str) -> bool {
    link_type == LinkType::Inline && !id.is_empty()
}

/// The points or the percentage at the start of a length, or nothing.
fn length(value: &str) -> String {
    let value = value.trim();
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    let (number, rest) = value.split_at(digits);
    let number = number.trim_start_matches('0');
    let unit = if rest.starts_with('%') { "%" } else { "" };
    match number {
        "" if digits > 0 => "0".into(),
        "" => String::new(),
        _ if number.len() > 5 => String::new(),
        _ => format!("{number}{unit}"),
    }
}

fn level(tag: &str) -> Option<HeadingLevel> {
    let number = tag.strip_prefix('h')?.parse::<usize>().ok()?;
    HeadingLevel::try_from(number).ok()
}

/// An attribute of a tag, without the spaces around its value.
fn attribute(tag: &str, name: &str) -> Option<CowStr<'static>> {
    let (_, attributes) = tag.split_at(tag.find(|c: char| c.is_ascii_whitespace() || c == '/')?);
    let found = ATTRIBUTE
        .captures_iter(attributes.trim_end_matches('>'))
        .find(|found| found[1].eq_ignore_ascii_case(name))?;
    let value = (2..=4).find_map(|group| found.get(group));
    Some(plain(value.map_or("", |value| value.as_str().trim())))
}

/// Text with its entities read. The parser knows all their names.
fn plain(text: &str) -> CowStr<'static> {
    let read = ENTITY.replace_all(text, |entity: &regex::Captures| {
        let mut events = Parser::new(&entity[0]);
        let read = events.find_map(|event| match event {
            Event::Text(text) => Some(text.into_string()),
            _ => None,
        });
        read.unwrap_or_else(|| entity[0].to_owned())
    });
    read.into_owned().into()
}

#[cfg(test)]
mod tests;
