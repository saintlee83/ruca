//! Static text for desktop and paired mobile previews.
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, states::RawKind,
};
use std::cell::RefCell;

const PREVIEW_BYTES: usize = 512 * 1024;
const MAX_BLOCKS: usize = 2048;

// The same long reference can appear in many Markdown links. Never copy a
// target into the tokenizer's input. Bound the expansion of markup as well.
const MARKUP_BYTES: usize = 4 * PREVIEW_BYTES;
#[derive(Default)]
struct Markup(String);

impl std::fmt::Write for Markup {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = MARKUP_BYTES - self.0.len();
        if s.len() > room {
            self.0.push_str(&s[..s.floor_char_boundary(room)]);
            return Err(std::fmt::Error);
        }
        self.0.push_str(s);
        Ok(())
    }
}

/// A bounded preview of a published snapshot. The tokenizer discards active
/// elements and link targets before either client sees the display blocks.
pub struct Preview {
    pub blocks: Vec<Block>,
    pub clipped: bool,
}

impl Preview {
    pub fn parse(source: &str, markdown: bool) -> Self {
        let end = source.floor_char_boundary(source.len().min(PREVIEW_BYTES));
        let mut body = Markup::default();
        let mut clipped = false;
        let raw = &source[..end];
        let html = if markdown {
            use pulldown_cmark::{Event, Options, Parser, Tag as MdTag};
            let flags =
                Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
            let events = Parser::new_ext(raw, flags).map(|event| match event {
                Event::Html(text) | Event::InlineHtml(text) => Event::Text(text),
                Event::Start(mut tag) => {
                    if let MdTag::Link {
                        dest_url, title, ..
                    }
                    | MdTag::Image {
                        dest_url, title, ..
                    } = &mut tag
                    {
                        *dest_url = "".into();
                        *title = "".into();
                    }
                    Event::Start(tag)
                }
                other => other,
            });
            clipped = pulldown_cmark::html::write_html_fmt(&mut body, events).is_err();
            body.0.as_str()
        } else {
            raw
        };
        let input = BufferQueue::default();
        input.push_back(html.into());
        let parser = Tokenizer::new(Sink::default(), Default::default());
        let _ = parser.feed(&input);
        parser.end();
        let mut out = parser.sink.0.into_inner();
        out.flush();
        Self {
            clipped: clipped || out.clipped || end < source.len(),
            blocks: out.blocks,
        }
    }

    /// A transport-safe, UTF-8 bounded excerpt. The receiving view still
    /// needs to escape this as text, including literal tags in Markdown.
    pub fn plain_text(&self, limit: usize) -> (String, bool) {
        let mut text = String::new();
        for block in &self.blocks {
            if !text.is_empty() {
                if text.len() == limit {
                    return (text, true);
                }
                text.push('\n');
            }
            for (_, part) in &block.runs {
                let len = part.floor_char_boundary(part.len().min(limit - text.len()));
                text.push_str(&part[..len]);
                if len < part.len() {
                    return (text, true);
                }
            }
        }
        (text, self.clipped)
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
pub struct Style {
    pub strong: bool,
    pub em: bool,
    pub code: bool,
    pub strike: bool,
}

#[derive(Default)]
pub struct Block {
    pub heading: u8,
    pub pre: bool,
    pub quote: bool,
    pub rule: bool,
    pub runs: Vec<(Style, String)>,
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    current: Block,
    style: Style,
    ignore: Option<html5ever::LocalName>,
    spacing: bool,
    /// The row holds nothing but its list marker.
    marker: bool,
    clipped: bool,
    ordered: Vec<Option<usize>>,
    quote: bool,
    columns: usize,
}

impl Builder {
    fn flush(&mut self) {
        self.spacing = false;
        self.marker = false;
        let row = std::mem::take(&mut self.current);
        if row.rule || !row.runs.is_empty() {
            if self.blocks.len() < MAX_BLOCKS {
                self.blocks.push(row);
            } else {
                self.clipped = true;
            }
        }
    }

    fn text(&mut self, text: &str) {
        if self.clipped || self.ignore.is_some() || text.is_empty() {
            return;
        }
        self.current.quote = self.quote;
        self.marker &= text.chars().all(char::is_whitespace);
        let runs = &mut self.current.runs;
        let previous = !runs.is_empty();
        if runs.last().is_none_or(|(style, _)| *style != self.style) {
            if !self.current.pre && text.chars().all(char::is_whitespace) {
                self.spacing |= previous;
                return;
            }
            if runs.len() >= 1024 {
                self.clipped = true;
                return;
            }
            runs.push((self.style, String::new()));
        }
        let target = &mut runs.last_mut().unwrap().1;
        if self.current.pre {
            target.push_str(text);
            return;
        }
        for ch in text.chars() {
            if ch.is_ascii_whitespace() {
                self.spacing = previous || !target.is_empty();
            } else {
                if std::mem::take(&mut self.spacing) {
                    target.push(' ');
                }
                target.push(ch);
            }
        }
    }

    fn tag(&mut self, tag: Tag) -> TokenSinkResult<()> {
        let open = tag.kind == StartTag;
        if let Some(ignore) = &self.ignore {
            if !open && *ignore == tag.name {
                self.ignore = None;
            }
            return TokenSinkResult::Continue;
        }
        let name = tag.name.as_ref();
        if open
            && matches!(
                name,
                "script" | "style" | "title" | "iframe" | "textarea" | "template" | "noscript"
            )
        {
            let kind = if name == "script" {
                RawKind::ScriptData
            } else {
                RawKind::Rawtext
            };
            self.ignore = Some(tag.name);
            return TokenSinkResult::RawData(kind);
        }
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                if open {
                    self.current.heading = name.as_bytes()[1] - b'0';
                }
            }
            "p" | "section" | "article" | "header" | "footer" | "div" | "address" | "aside"
            | "main" | "table" | "figure" | "figcaption" | "summary" | "details" | "dt" | "dd"
                // A list item's first paragraph stays beside its marker.
                if !(open && self.marker) =>
            {
                self.flush();
            }
            "br" if open => self.flush(),
            "hr" if open => {
                self.flush();
                self.current.rule = true;
                self.flush();
            }
            "pre" => {
                self.flush();
                self.current.pre = open;
            }
            "blockquote" => {
                self.flush();
                self.quote = open;
            }
            "b" | "strong" | "th" => self.style.strong = open,
            "em" | "i" => self.style.em = open,
            "kbd" | "code" | "samp" => self.style.code = open,
            "s" | "del" | "strike" => self.style.strike = open,
            "ol" | "ul" => {
                self.flush();
                if open {
                    self.ordered.push((name == "ol").then_some(0));
                } else {
                    self.ordered.pop();
                }
            }
            "li" => {
                self.flush();
                if open {
                    let prefix = match self.ordered.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{n}. ")
                        }
                        _ => "• ".into(),
                    };
                    self.text(&prefix);
                    self.marker = true;
                }
            }
            "tr" => {
                self.flush();
                self.columns = 0;
            }
            "img" if open => {
                if let Some(alt) = tag.attrs.iter().find(|a| &*a.name.local == "alt") {
                    self.text(&alt.value);
                }
            }
            "input"
                if open
                    && tag
                        .attrs
                        .iter()
                        .any(|a| &*a.name.local == "type" && a.value.as_ref() == "checkbox") =>
            {
                let checked = tag.attrs.iter().any(|a| &*a.name.local == "checked");
                self.text(if checked { "[x] " } else { "[ ] " });
            }
            _ => (),
        }
        if open && matches!(name, "td" | "th") {
            if self.columns > 0 {
                self.text("  |  ");
            }
            self.columns += 1;
        }
        TokenSinkResult::Continue
    }
}

#[derive(Default)]
struct Sink(RefCell<Builder>);

impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut out = self.0.borrow_mut();
        match token {
            TagToken(tag) => return out.tag(tag),
            CharacterTokens(text) => out.text(&text),
            _ => (),
        }
        TokenSinkResult::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_markdown_references_keep_labels_without_copying_their_targets() {
        use std::fmt::Write;
        let md = format!(
            "{}last\n\n[ref]: https://example.invalid/{} \"private-title\"",
            "[a][ref] ![b][ref] ".repeat(200),
            "x".repeat(32000)
        );
        let view = Preview::parse(&md, true);
        let (text, clipped) = view.plain_text(4096);
        assert!(!clipped);
        // The Markdown parser itself can stop expanding long references.
        // Later labels may therefore keep their original bracket syntax.
        assert!(text.starts_with("a b ") && text.ends_with("last"));
        assert!(!text.contains("example.invalid") && !text.contains("private-title"));
        assert_eq!(text.matches('a').count(), 201);
        assert_eq!(text.matches('b').count(), 200);
        let mut bounded = Markup::default();
        bounded.write_str(&"x".repeat(MARKUP_BYTES - 2)).unwrap();
        assert!(bounded.write_str("🙂").is_err());
        assert_eq!(bounded.0.len(), MARKUP_BYTES - 2);
    }

    #[test]
    fn plain_text_honors_the_byte_budget_and_does_not_return_active_markup() {
        let html = Preview::parse(
            "<b>가</b>🙂<p>hello</p><iframe src='private'>hidden</iframe><script>run()</script>",
            false,
        );
        assert_eq!(html.plain_text(128), ("가🙂\nhello".to_owned(), false));
        for limit in 0..13 {
            let (text, clipped) = html.plain_text(limit);
            assert!(clipped && text.len() <= limit);
            assert!("가🙂\nhello".starts_with(&text));
        }
        assert_eq!(html.plain_text(13), ("가🙂\nhello".to_owned(), false));
        let md = Preview::parse(
            "# 제목\n\n[link](https://example.invalid) ![alt](file:///hidden)",
            true,
        );
        assert_eq!(md.plain_text(64), ("제목\nlink alt".to_owned(), false));
        assert!(
            Preview::parse(&"a".repeat(PREVIEW_BYTES + 1), false)
                .plain_text(usize::MAX)
                .1
        );
    }
}
