//! Match visible runs without sending text or markup to the caller. The item
//! endpoint addresses the saved source in UTF-8 bytes; browser selections use
//! UTF-16. Lowercasing can expand one source character into several scalars.
use super::Part;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde_json::{Value, json};
use std::{borrow::Cow, ops::Range};

fn variant(ch: char, enabled: bool) -> char {
    if !enabled {
        return ch;
    }
    match ch {
        '‘' | '’' | '‚' | '‛' | '′' | '‵' | '‹' | '›' | '＇' => '\'',
        '“' | '”' | '„' | '‟' | '″' | '‶' | '«' | '»' | '＂' => '"',
        'ς' => 'σ',
        _ => ch,
    }
}

pub(super) fn fold(text: &str, variants: bool) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.chars()
        .flat_map(|ch| variant(ch, variants).to_lowercase())
        .collect()
}

fn unfold(text: &str, variants: bool, hit: Range<usize>) -> Range<usize> {
    if text.is_ascii() {
        return hit;
    }
    let mut at = 0;
    let mut start = None;
    for (original, ch) in text.char_indices() {
        let width: usize = variant(ch, variants)
            .to_lowercase()
            .map(char::len_utf8)
            .sum();
        at += width;
        if start.is_none() && at > hit.start {
            start = Some(original);
        }
        if at >= hit.end {
            return start.unwrap_or(original)..original + ch.len_utf8();
        }
    }
    start.unwrap_or(0)..text.len()
}

// The native desktop draws prompts as plain text and answers as CommonMark.
// Ignore destinations, image metadata, hidden HTML and math. A synthetic
// separator disallows matching across unrelated paragraphs or hidden nodes.
fn markdown_runs(source: &str, mut emit: impl FnMut(&str, Range<usize>, usize)) {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST
        | Options::ENABLE_MATH;
    let inline = |tag| {
        matches!(
            tag,
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link
        )
    };
    let mut images = 0usize;
    let mut break_before = false;
    let mut has_text = false;
    for (event, span) in Parser::new_ext(source, options).into_offset_iter() {
        let mut append = |text: &str, span: Range<usize>, extra: usize| {
            if text.is_empty() {
                return;
            }
            if has_text && break_before {
                emit("\0", span.start..span.start, 0);
            }
            emit(text, span, extra);
            has_text = true;
            break_before = false;
        };
        match event {
            Event::Start(Tag::Image { .. }) => images += 1,
            Event::End(TagEnd::Image) => {
                images = images.saturating_sub(1);
                break_before = true;
            }
            _ if images > 0 => {}
            Event::Text(run) => append(&run, span, 0),
            Event::Code(run) => inline_code(source, span, &run, append),
            Event::SoftBreak => append(" ", span, 0),
            Event::Start(tag) if inline(tag.to_end()) => {}
            Event::End(tag) if inline(tag) => {}
            _ => break_before = true,
        }
    }
}

// Some parser versions preserve a CR byte before the space replacing LF.
// Search a single logical space, but retain the renderer's actual width and
// the entire two-byte source line ending. Never include backticks in a hit.
fn inline_code(
    source: &str,
    span: Range<usize>,
    run: &str,
    mut append: impl FnMut(&str, Range<usize>, usize),
) {
    let raw = &source[span.clone()];
    let fence = raw.bytes().take_while(|b| *b == b'`').count();
    if raw.contains("\r\n")
        && fence > 0
        && let Some(inner) = raw.get(fence..raw.len().saturating_sub(fence))
    {
        let uniform = inner.replace(['\r', '\n'], " ");
        let rendered = run.replace(['\r', '\n'], " ");
        if let Some(skip) = uniform.find(&rendered)
            && let Some(inner) = inner.get(skip..skip + run.len())
            && inner.contains("\r\n")
        {
            let base = span.start + fence + skip;
            let mut from = 0;
            for (at, _) in inner.match_indices("\r\n") {
                append(&run[from..at], base + from..base + at, 0);
                append(" ", base + at..base + at + 2, 1);
                from = at + 2;
            }
            append(&run[from..], base + from..base + run.len(), 0);
            return;
        }
    }
    append(run, span, 0);
}

fn run_span(raw: &str, run: &str, part: Range<usize>) -> Range<usize> {
    if raw == run {
        return part;
    }
    let fence = raw.bytes().take_while(|b| *b == b'`').count();
    if fence > 0
        && let Some(inner) = raw.get(fence..raw.len().saturating_sub(fence))
    {
        // Inline code can be padded and normalizes CRLF or LF to one space.
        // Translate selected positions back into that exact source span.
        let normalized = inner.replace("\r\n", "\n").replace(['\r', '\n'], " ");
        if let Some(offset) = normalized.find(run) {
            let source_at = |n: usize| {
                let mut raw = 0;
                let mut normalized = 0;
                while normalized < n {
                    raw += if inner.as_bytes()[raw..].starts_with(b"\r\n") {
                        2
                    } else {
                        1
                    };
                    normalized += 1;
                }
                fence + raw
            };
            return source_at(offset + part.start)..source_at(offset + part.end);
        }
    }
    // An escaped character or entity occupies one rendered span.
    0..raw.len()
}

/// Run the parser again only for the selected occurrence. There is no
/// per-character or per-occurrence allocation for the rest of the transcript.
fn source_span(body: &str, visible: Range<usize>) -> (Range<usize>, Range<usize>) {
    let mut at = 0;
    let mut cursor = 0;
    let mut display_start = None;
    let mut display_end = 0;
    let mut start = None;
    let mut end = 0;
    markdown_runs(body, |run, span, extra| {
        let next = at + run.len();
        if next > visible.start && at < visible.end && !span.is_empty() {
            let part = visible.start.saturating_sub(at)..run.len().min(visible.end - at);
            let drawn = utf16(run, &part);
            display_start.get_or_insert(cursor + drawn.start);
            display_end = cursor + drawn.end + extra;
            let mapped = run_span(&body[span.clone()], run, part);
            start.get_or_insert(span.start + mapped.start);
            end = span.start + mapped.end;
        }
        // An empty source span separates search runs without drawing text.
        if !span.is_empty() {
            cursor += run.encode_utf16().count() + extra;
        }
        at = next;
    });
    (
        start.unwrap_or(0)..end,
        display_start.unwrap_or(0)..display_end,
    )
}

pub(super) struct Location {
    bytes: Range<usize>,
    source: Range<usize>,
    display: Range<usize>,
}

fn utf16(text: &str, range: &Range<usize>) -> Range<usize> {
    let start = text[..range.start].encode_utf16().count();
    start..start + text[range.clone()].encode_utf16().count()
}

impl Location {
    pub(super) fn attach(self, hit: &mut Value) {
        hit["offset"] = json!(self.bytes.start);
        hit["endOffset"] = json!(self.bytes.end);
        hit["startUtf16"] = json!(self.source.start);
        hit["endUtf16"] = json!(self.source.end);
        hit["displayStartUtf16"] = json!(self.display.start);
        hit["displayEndUtf16"] = json!(self.display.end);
    }
}

#[derive(Default)]
pub(super) struct Found {
    pub count: u64,
    pub location: Option<Location>,
}

pub(super) fn search(
    body: &str,
    part: Part,
    query: &str,
    variants: bool,
    sought: Option<u64>,
    first_only: bool,
) -> Found {
    let mut found = Found::default();
    if query.is_empty() || query.contains('\0') {
        return found;
    }
    let text = match part {
        Part::Prompt => Cow::Borrowed(body),
        Part::Answer => {
            let mut text = String::with_capacity(body.len());
            markdown_runs(body, |run, _, _| text.push_str(run));
            Cow::Owned(text)
        }
    };
    let lowered = fold(&text, variants);
    for (index, _) in lowered.match_indices(query) {
        if sought == Some(found.count) {
            let hit = unfold(&text, variants, index..index + query.len());
            let (bytes, display) = match part {
                Part::Prompt => (hit.clone(), utf16(&text, &hit)),
                Part::Answer => source_span(body, hit),
            };
            found.location = Some(Location {
                source: utf16(body, &bytes),
                display,
                bytes,
            });
            if first_only {
                break;
            }
        }
        found.count += 1;
    }
    found
}
