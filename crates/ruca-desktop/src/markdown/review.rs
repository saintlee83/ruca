//! Keep the source location of each rendered label. A Markdown note quotes
//! selected *display* text but belongs to its enclosing source block. Never
//! search for the quote in the file (repeated phrases, links, entities, …).
use super::{Event, Tag, TagEnd, events, html};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Block {
    pub first: u32,
    pub last: u32,
    pub text: String,
    pub annotatable: bool,
    list_item: bool,
}

pub(crate) struct Label {
    pub block: usize,
    pub bytes: Range<usize>,
}

pub(crate) struct Projection {
    pub blocks: Vec<Block>,
    pub labels: Vec<Label>,
}

impl Projection {
    fn label(&mut self, block: usize, from: usize) {
        let text = &self.blocks[block].text;
        if !text[from..].trim().is_empty() {
            self.labels.push(Label {
                block,
                bytes: from..text.len(),
            });
        }
    }

    /// Mirror CommonMark's label boundaries, including merged link runs
    /// and code blocks. A caller must verify the entire sequence against
    /// what was painted before trusting any position. `open` tells whether
    /// a section by its number is unfolded: the others are not painted.
    pub fn new(body: &str, first_line: usize, open: impl Fn(usize, bool) -> bool) -> Self {
        let breaks = body
            .match_indices('\n')
            .map(|(at, _)| at)
            .collect::<Vec<_>>();
        let line = |at| (first_line + breaks.partition_point(|&b| b < at)) as u32;
        // Block zero accounts for labels outside annotatable Markdown.
        let mut out = Self {
            blocks: vec![Block::default()],
            labels: vec![],
        };
        let mut stack = Vec::new();
        let mut owner = 0;
        let mut image = 0usize;
        let mut grouped = None;
        let mut quote_start = false;
        let mut alert = None;
        let mut sections = 0;
        // How many sections are around, from the outermost folded one on.
        let mut folded = 0;
        let mut summary = false;
        for (event, span) in events(body) {
            if let Some(asked) = html::section(&event) {
                if folded > 0 || !open(sections, asked) {
                    folded += 1;
                }
                sections += 1;
                continue;
            }
            if let Event::Html(tag) = &event {
                match &**tag {
                    // The line that unfolds a section is there all the same.
                    "<summary>" if folded < 2 => {
                        summary = true;
                        stack.push(owner);
                        out.blocks[owner].annotatable &= !out.blocks[owner].list_item;
                        owner = out.blocks.len();
                        out.blocks.push(Block {
                            first: line(span.start),
                            last: line(span.start + body[span].trim_end().len()),
                            annotatable: true,
                            ..Default::default()
                        });
                    }
                    "</summary>" if summary => {
                        summary = false;
                        owner = stack.pop().unwrap_or_default();
                    }
                    "</details>" => folded = usize::saturating_sub(folded, 1),
                    _ => {}
                }
                continue;
            }
            if folded > 0 && !summary {
                continue;
            }
            if matches!(event, Event::Start(Tag::Image { .. })) {
                image += 1;
            }
            if image > 0 {
                if matches!(event, Event::End(TagEnd::Image)) {
                    image -= 1;
                }
                continue;
            }
            // GitHub callouts replace their first line with an icon and
            // caption. Consume those controls, but never quote their text.
            if matches!(
                event,
                Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Paragraph)
            ) && let Some((block, from)) = alert.take()
                && block == owner
            {
                let marker = &out.blocks[owner].text;
                if marker.starts_with("[!")
                    && let Some(badge) = egui_commonmark::AlertBundle::gfm()
                        .into_alerts()
                        .into_iter()
                        .find(|b| marker.eq_ignore_ascii_case(&format!("[!{}]", b.identifier)))
                {
                    out.labels.truncate(from);
                    out.blocks[owner].text.clear();
                    for control in [badge.icon.to_string(), badge.identifier_rendered] {
                        let from = out.blocks[0].text.len();
                        out.blocks[0].text.push_str(&control);
                        out.label(0, from);
                    }
                }
            }
            match event {
                Event::Start(tag) => {
                    stack.push(owner);
                    // An outer list item also spans all its nested children.
                    // Like Orca, only annotate the inner paragraphs/items.
                    if out.blocks[owner].list_item
                        && matches!(
                            tag,
                            Tag::List(_)
                                | Tag::Paragraph
                                | Tag::CodeBlock(_)
                                | Tag::BlockQuote(_)
                                | Tag::Table(_)
                        )
                    {
                        out.blocks[owner].annotatable = false;
                    }
                    if matches!(
                        tag,
                        Tag::Heading { .. }
                            | Tag::Paragraph
                            | Tag::CodeBlock(_)
                            | Tag::Table(_)
                            | Tag::BlockQuote(_)
                            | Tag::Item
                    ) {
                        owner = out.blocks.len();
                        let end = span.start + body[span.clone()].trim_end().len();
                        out.blocks.push(Block {
                            first: line(span.start),
                            last: line(end),
                            text: String::new(),
                            annotatable: true,
                            list_item: matches!(tag, Tag::Item),
                        });
                    }
                    if quote_start && matches!(tag, Tag::Paragraph) {
                        alert = Some((owner, out.labels.len()));
                    }
                    quote_start = matches!(tag, Tag::BlockQuote(_));
                    let text = &mut out.blocks[owner].text;
                    if matches!(tag, Tag::CodeBlock(_) | Tag::Link { .. }) {
                        grouped = Some(text.len());
                    } else if matches!(tag, Tag::TableCell) && !text.is_empty() {
                        text.push('\t');
                    }
                }
                Event::End(tag) => {
                    quote_start = false;
                    if matches!(tag, TagEnd::CodeBlock | TagEnd::Link)
                        && let Some(from) = grouped.take()
                    {
                        let text = &mut out.blocks[owner].text;
                        if tag == TagEnd::CodeBlock && text.ends_with('\n') {
                            text.pop();
                        }
                        out.label(owner, from);
                    }
                    owner = stack.pop().unwrap_or_default();
                }
                Event::Text(text) | Event::Code(text) | Event::FootnoteReference(text) => {
                    let block = &mut out.blocks[owner];
                    let from = block.text.len();
                    block.text.push_str(&text);
                    if grouped.is_none() {
                        out.label(owner, from);
                    }
                }
                // A break within a link is rendered separately from the
                // link widget, whose own label joins the styled fragments.
                Event::SoftBreak if grouped.is_none() => out.blocks[owner].text.push(' '),
                Event::HardBreak if grouped.is_none() => out.blocks[owner].text.push('\n'),
                _ => {}
            }
        }
        out
    }
}

#[test]
fn preview_note_outer_list_items_never_include_their_nested_children() {
    let projected = Projection::new("- parent\n  - child\n- other\n", 5, |_, open| open);
    let spans = projected
        .blocks
        .iter()
        .filter(|b| b.annotatable)
        .map(|b| (b.first, b.last, b.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(spans, [(6, 6, "child"), (7, 7, "other")]);
}
