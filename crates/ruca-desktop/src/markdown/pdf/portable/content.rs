//! Read the small set of tags emitted by our Markdown exporter. The tokenizer
//! has no network or file access, even for a picture or an external link.
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer,
};
use std::{cell::RefCell, io, sync::Arc};

pub(super) type Color = [u8; 3];
pub(super) const INK: Color = [31, 35, 40];
const LINK: Color = [9, 105, 218];

#[derive(Clone, PartialEq)]
pub(super) struct Style {
    pub size: f32,
    pub color: Color,
    pub bold: bool,
    pub mono: bool,
    pub italic: bool,
    pub strike: bool,
    pub link: Option<Arc<str>>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            size: 10.5,
            color: INK,
            bold: false,
            mono: false,
            italic: false,
            strike: false,
            link: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Paragraph {
    pub runs: Vec<(Style, String)>,
    pub indent: f32,
    pub quote: bool,
    pub pre: bool,
    pub heading: bool,
}

pub(super) enum Block {
    Text(Paragraph),
    Rule,
    Picture(String, String),
    Cells(Vec<Paragraph>, bool),
}

#[derive(Default)]
struct Content {
    blocks: Vec<Block>,
    current: Paragraph,
    style: Style,
    cells: Vec<Paragraph>,
    header: bool,
    lists: Vec<Option<usize>>,
    quoted: usize,
    pre: bool,
    space: bool,
    limit: bool,
    runs: usize,
}

impl Content {
    fn flush(&mut self) {
        self.space = false;
        let p = std::mem::take(&mut self.current);
        if !p.runs.is_empty() {
            self.blocks.push(Block::Text(p));
        }
    }

    fn write(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let p = &mut self.current;
        p.indent = (self.lists.len() + self.quoted).min(8) as f32 * 14.;
        p.pre = self.pre;
        p.quote = self.quoted > 0;
        let text = if self.pre || text == "\n" && self.style.mono {
            text.replace('\t', "    ")
        } else {
            let mut plain = String::new();
            for ch in text.chars() {
                if ch.is_ascii_whitespace() {
                    self.space = !plain.is_empty() || !p.runs.is_empty();
                } else {
                    if std::mem::take(&mut self.space) {
                        plain.push(' ');
                    }
                    plain.push(ch);
                }
            }
            plain
        };
        if text.is_empty() {
            return;
        }
        if let Some((_, last)) = p.runs.last_mut().filter(|(style, _)| style == &self.style) {
            last.push_str(&text);
        } else {
            p.runs.push((self.style.clone(), text));
            self.runs += 1;
        }
    }

    fn tag(&mut self, tag: &Tag) {
        let opens = tag.kind == StartTag;
        let attr = |name: &str| {
            tag.attrs
                .iter()
                .find(|a| &*a.name.local == name)
                .map(|a| a.value.as_ref())
                .unwrap_or("")
        };
        match tag.name.as_ref() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                self.style.bold = opens;
                self.current.heading = opens;
                self.style.size = if opens {
                    match tag.name.as_ref() {
                        "h1" => 22.,
                        "h2" => 17.,
                        "h3" => 14.,
                        _ => 12.,
                    }
                } else {
                    10.5
                };
            }
            "p" | "summary" | "details" | "dt" | "dd" => self.flush(),
            "pre" => {
                self.flush();
                self.pre = opens;
                self.style.mono = opens;
            }
            "blockquote" => {
                self.flush();
                if opens {
                    self.quoted += 1;
                    if let Some(kind) = attr("class").strip_prefix("markdown-alert-") {
                        self.write(&kind.to_uppercase());
                        self.flush();
                    }
                } else {
                    self.quoted = self.quoted.saturating_sub(1);
                }
            }
            "ul" | "ol" => {
                self.flush();
                if opens {
                    self.lists
                        .push((&*tag.name == "ol").then(|| attr("start").parse().unwrap_or(1)));
                } else {
                    self.lists.pop();
                }
            }
            "li" => {
                self.flush();
                if opens {
                    let bullet = match self.lists.last_mut() {
                        Some(Some(number)) => {
                            let text = format!("{number}. ");
                            *number = number.saturating_add(1);
                            text
                        }
                        _ => "• ".to_owned(),
                    };
                    self.write(&bullet);
                }
            }
            "input" if opens && attr("type") == "checkbox" => {
                let checked = tag.attrs.iter().any(|a| &*a.name.local == "checked");
                self.write(if checked { "[x] " } else { "[ ] " });
            }
            "br" if opens => {
                self.current.runs.push((self.style.clone(), "\n".into()));
                self.runs += 1;
                self.space = false;
            }
            "hr" if opens => {
                self.flush();
                self.blocks.push(Block::Rule);
            }
            "strong" | "b" => self.style.bold = opens || self.current.heading,
            "em" | "i" => self.style.italic = opens,
            "del" | "s" => self.style.strike = opens,
            "code" | "kbd" => self.style.mono = opens || self.pre,
            "a" => {
                let href = attr("href");
                let safe = || {
                    url::Url::parse(href).ok().filter(|url| {
                        matches!(url.scheme(), "https" | "http" | "mailto")
                            && url.username().is_empty()
                            && url.password().is_none()
                    })
                };
                self.style.link = if opens && href.len() <= 2048 {
                    safe().map(|u| Arc::from(u.as_str()))
                } else {
                    None
                };
                self.style.color = if self.style.link.is_some() { LINK } else { INK };
            }
            "span" => {
                self.style.color = attr("style")
                    .strip_prefix("color:#")
                    .filter(|v| v.len() == 6)
                    .and_then(|v| u32::from_str_radix(v, 16).ok())
                    .map_or(INK, |c| [(c >> 16) as u8, (c >> 8) as u8, c as u8]);
            }
            "tr" => {
                self.flush();
                if !opens && !self.cells.is_empty() {
                    self.blocks
                        .push(Block::Cells(std::mem::take(&mut self.cells), self.header));
                    self.header = false;
                }
            }
            "th" | "td" => {
                self.style.bold = opens && &*tag.name == "th";
                self.header |= self.style.bold;
                if !opens {
                    self.cells.push(std::mem::take(&mut self.current));
                    self.space = false;
                }
            }
            "img" if opens => {
                self.flush();
                self.blocks
                    .push(Block::Picture(attr("src").into(), attr("alt").into()));
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Sink(RefCell<Content>);

impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut sink = self.0.borrow_mut();
        if sink.runs > 100_000 || sink.blocks.len() > 50_000 || sink.cells.len() > 512 {
            sink.limit = true;
        } else {
            match token {
                TagToken(tag) => sink.tag(&tag),
                CharacterTokens(text) => sink.write(&text),
                _ => {}
            }
        }
        TokenSinkResult::Continue
    }
}

pub(super) fn parse(html: &str) -> io::Result<Vec<Block>> {
    let (_, body) = html
        .split_once("<body>")
        .ok_or_else(|| io::Error::other("Missing PDF body."))?;
    let input = BufferQueue::default();
    input.push_back(body.into());
    let parser = Tokenizer::new(Sink::default(), Default::default());
    let _ = parser.feed(&input);
    parser.end();
    let mut content = parser.sink.0.into_inner();
    if content.limit {
        return Err(io::Error::other("The document is too complex to export."));
    }
    content.flush();
    Ok(content.blocks)
}
