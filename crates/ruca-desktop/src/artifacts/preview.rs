//! Convert a published snapshot into inert labels. No original HTML is fed
//! to WebKit and no resource locator is ever given to an image or link widget.
//! In particular, a published filename confers no workspace file access.
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, states::RawKind,
};
use std::cell::RefCell;

const PREVIEW_BYTES: usize = 512 * 1024;
const MAX_BLOCKS: usize = 2048;
const SOURCE_CHUNK: usize = 32 * 1024;

pub(super) struct Document {
    pub source: String,
    blocks: Vec<Block>,
    clipped: bool,
    offsets: Vec<usize>,
}

impl Document {
    pub fn parse(source: String, markdown: bool) -> Self {
        // Bound the per-frame paint cost. Full UTF-8 source is available by
        // independent pages, including for a large single-line document.
        let end = source.floor_char_boundary(source.len().min(PREVIEW_BYTES));
        let mut body = String::new();
        let raw = &source[..end];
        let html = if markdown {
            use pulldown_cmark::{Event, Options, Parser};
            let flags =
                Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
            let events = Parser::new_ext(raw, flags).map(|event| match event {
                Event::Html(text) | Event::InlineHtml(text) => Event::Text(text),
                other => other,
            });
            pulldown_cmark::html::push_html(&mut body, events);
            body.as_str()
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
        let mut offsets = vec![0];
        let mut pos = 0;
        while pos < source.len() {
            pos = source.floor_char_boundary(source.len().min(pos + SOURCE_CHUNK));
            offsets.push(pos);
        }
        if offsets.len() == 1 {
            offsets.push(0);
        }
        Self {
            clipped: out.clipped || end < source.len(),
            blocks: out.blocks,
            source,
            offsets,
        }
    }

    pub fn show(&self, ui: &mut Ui, source: bool, page: &mut usize) {
        if source {
            let count = self.offsets.len() - 1;
            *page = (*page).min(count - 1);
            if count > 1 {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(*page > 0, egui::Button::new("Previous"))
                        .clicked()
                    {
                        *page -= 1;
                    }
                    ui.weak(format!("Page {} of {count}", *page + 1));
                    if ui
                        .add_enabled(*page + 1 < count, egui::Button::new("Next"))
                        .clicked()
                    {
                        *page += 1;
                    }
                });
            }
        } else {
            ui.weak("Static preview · Scripts, links and external resources are disabled.");
            if self.clipped {
                ui.weak("Preview shortened. Source contains the full document.");
            }
        }
        egui::ScrollArea::vertical()
            .id_salt(("content", source, *page))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if source {
                    let chunk = &self.source[self.offsets[*page]..self.offsets[*page + 1]];
                    ui.add(
                        egui::Label::new(RichText::new(chunk).monospace().size(12.))
                            .wrap()
                            .selectable(true),
                    );
                } else if self.blocks.is_empty() {
                    ui.weak("No static text to preview. Choose Source to inspect this document.");
                } else {
                    for block in &self.blocks {
                        block.show(ui);
                    }
                }
            });
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Style {
    strong: bool,
    em: bool,
    code: bool,
    strike: bool,
}

#[derive(Default)]
struct Block {
    heading: u8,
    pre: bool,
    quote: bool,
    rule: bool,
    runs: Vec<(Style, String)>,
}

impl Block {
    fn show(&self, ui: &mut Ui) {
        if self.rule {
            ui.separator();
            return;
        }
        let p = theme::palette(ui.ctx());
        let mut job = egui::text::LayoutJob::default();
        let size = match self.heading {
            1 => 23.,
            2 => 20.,
            3 => 17.,
            4..=6 => 15.,
            _ => 14.,
        };
        if self.heading > 0 {
            ui.add_space(5.);
        }
        for (style, text) in &self.runs {
            let ink = if self.quote {
                p.muted_foreground
            } else {
                p.foreground
            };
            let font_id = if style.code || self.pre {
                theme::mono(12.5)
            } else {
                theme::sans(size + if style.strong { 1. } else { 0. })
            };
            job.append(
                text,
                0.,
                egui::TextFormat {
                    font_id,
                    color: if style.strong || self.heading > 0 {
                        ui.visuals().strong_text_color()
                    } else {
                        ink
                    },
                    italics: style.em || self.quote,
                    strikethrough: if style.strike {
                        egui::Stroke::new(1., ink)
                    } else {
                        egui::Stroke::NONE
                    },
                    background: if style.code && !self.pre {
                        p.wash(0.09)
                    } else {
                        egui::Color32::TRANSPARENT
                    },
                    ..Default::default()
                },
            );
        }
        let label = egui::Label::new(job).wrap().selectable(true);
        if self.pre || self.quote {
            egui::Frame::new()
                .fill(p.wash(0.05))
                .corner_radius(6)
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(label);
                });
        } else {
            ui.add(label);
        }
    }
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
            | "main" | "table" | "figure" | "figcaption" | "summary" | "details" | "dt" | "dd" => {
                // A list item's first paragraph stays beside its marker.
                if !(open && self.marker) {
                    self.flush();
                }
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

    fn text(doc: &Document) -> String {
        doc.blocks
            .iter()
            .map(|line| {
                line.runs
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn static_html_keeps_lists_preformatted_text_and_alt_text_without_attributes_or_active_tags() {
        let html = r#"<h2>Overview &amp; 예시</h2><ol><li>One</li><li>Two</li></ol><img src="file:///tmp/forbidden" alt="caption"><iframe>hidden frame</iframe><p>Summary <b>done</b></p><style>@import 'no.css';</style><pre>a  b
  two</pre><script type='text/plain'>hidden text</script>"#;
        let doc = Document::parse(html.into(), false);
        assert_eq!(
            text(&doc),
            "Overview & 예시\n1. One\n2. Two\ncaption\nSummary done\na  b\n  two"
        );
        assert_eq!(doc.blocks[0].heading, 2);
        assert!(doc.blocks.last().unwrap().pre);
        assert!(doc.blocks[4].runs.last().unwrap().0.strong);
        assert_eq!(doc.source, html);
    }

    #[test]
    fn a_list_with_paragraphs_keeps_each_marker_beside_its_text() {
        let doc = Document::parse(
            "1. one\n\n   more\n\n2. two\n\n- [x] done\n\n- b".into(),
            true,
        );
        assert_eq!(text(&doc), "1. one\nmore\n2. two\n• [x] done\n• b");
    }

    #[test]
    fn markdown_links_images_and_raw_tags_are_inert_and_utf8_source_pages_round_trip() {
        let src = "# 제목\n\n[Website](https://example.invalid/path) ![Alt](file:///tmp/private)\n\n<b>literal</b>";
        let text_only = text(&Document::parse(src.into(), true));
        assert!(text_only.contains("Website Alt"));
        assert!(text_only.contains("<b>literal</b>"));
        assert!(!text_only.contains("https://") && !text_only.contains("file:"));
        let large = "한글🙂".repeat(57_000);
        let doc = Document::parse(large.clone(), false);
        assert!(doc.clipped);
        let rebuilt = doc
            .offsets
            .windows(2)
            .map(|w| &doc.source[w[0]..w[1]])
            .collect::<String>();
        assert_eq!(rebuilt, large);
    }
}
