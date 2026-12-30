//! Style ranges of the source itself. TextEdit still owns every character,
//! including delimiters, so copying, selecting and sending keep the draft.

use super::{code::Highlights, lines};
use eframe::egui::{self, Ui, text::LayoutJob};
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::{ops::Range, sync::Arc};

const STRONG: u16 = 1;
const EMPHASIS: u16 = 2;
const STRIKE: u16 = 4;
const INLINE: u16 = 8;
const QUOTE: u16 = 16;
const MARKER: u16 = 32;
const LINK: u16 = 64;
const CHECKED: u16 = 128;
const CODE: u16 = 256;
const H1: u16 = 512;
const H2: u16 = 1024;
const H3: u16 = 2048;
const RULE: u16 = 4096;

fn mark(styles: &mut [u16], range: Range<usize>, flag: u16) {
    for style in &mut styles[range] {
        *style |= flag;
    }
}

fn inline(source: &str, styles: &mut [u16]) {
    // Bound work on a pasted log or a large block dense with punctuation.
    if (source.len() > 5_000 && source.encode_utf16().take(5_001).count() > 5_000)
        || source
            .bytes()
            .filter(|c| matches!(c, b'*' | b'_' | b'~' | b'`'))
            .take(201)
            .count()
            > 200
    {
        return;
    }
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for (event, span) in Parser::new_ext(source, options).into_offset_iter() {
        let raw = &source[span.clone()];
        let (flag, markers) = match event {
            Event::Start(Tag::Heading { .. }) => {
                let size = raw.bytes().take_while(|c| *c == b'#').count();
                if size == 0 {
                    continue;
                } // A setext underline is often an unfinished list.
                mark(styles, span.start..span.start + size, MARKER);
                match size {
                    1 => (H1, 0),
                    2 => (H2, 0),
                    _ => (H3, 0),
                }
            }
            Event::Start(Tag::BlockQuote(_)) => (QUOTE, 0),
            Event::Start(Tag::Link { .. }) => (LINK, 0),
            Event::Start(Tag::Strong | Tag::Emphasis) => {
                // Common filenames and globs frequently contain paired delimiters.
                if (raw.starts_with('_')
                    && source[span.end..]
                        .strip_prefix('.')
                        .is_some_and(|ext| ext.starts_with(char::is_alphanumeric)))
                    || source[..span.start].ends_with('/') && raw.starts_with('*')
                {
                    continue;
                }
                if matches!(event, Event::Start(Tag::Strong)) {
                    (STRONG, 2)
                } else {
                    (EMPHASIS, 1)
                }
            }
            Event::Start(Tag::Strikethrough) if raw.starts_with("~~") && raw.ends_with("~~") => {
                (STRIKE, 2)
            }
            Event::Code(_) => (INLINE, raw.bytes().take_while(|c| *c == b'`').count()),
            Event::Rule => (RULE, 0),
            _ => continue,
        };
        mark(styles, span.clone(), flag);
        if markers > 0 && markers * 2 <= span.len() {
            mark(styles, span.start..span.start + markers, MARKER);
            mark(styles, span.end - markers..span.end, MARKER);
        }
    }
}

/// A block of code between its two fences.
pub(super) struct Block {
    pub range: Range<usize>,
    /// What follows the first fence on its line.
    pub info: Range<usize>,
    /// By the name the highlighter has for it.
    pub language: String,
    pub code: Arc<LayoutJob>,
    /// Where each line begins, in the code and in the draft.
    pub lines: Vec<(usize, usize)>,
}

impl Block {
    fn new(lines: &[lines::Line<'_>], fence: lines::Fence<'_>, close: usize) -> Self {
        let open = &lines[fence.open];
        let mut code = String::new();
        let mut places = vec![];
        for line in &lines[fence.open + 1..close] {
            let body = fence.body(line.text).unwrap_or_default();
            places.push((code.len(), line.end() - body.len()));
            code.push_str(body);
            code.push('\n');
        }
        Self {
            range: open.at..lines[close].end(),
            info: open.end() - fence.info.len()..open.end(),
            language: crate::markdown::language(fence.info.trim()).to_owned(),
            code: Arc::new(LayoutJob {
                text: code,
                ..Default::default()
            }),
            lines: places,
        }
    }
}

#[derive(Default)]
pub(super) struct Source {
    runs: Vec<(Range<usize>, u16)>,
    pub blocks: Vec<Block>,
}

impl Source {
    pub(super) fn code_word(&self, at: usize) -> bool {
        self.blocks.iter().any(|b| b.range.contains(&at))
            || self
                .runs
                .iter()
                .any(|(r, style)| r.contains(&at) && style & INLINE != 0)
    }

    /// Whether the byte `at` is within code, also in a block that is not closed yet.
    pub fn in_code(&self, text: &str, at: usize) -> bool {
        let inline = |at: usize| {
            let mut runs = self.runs.iter();
            runs.any(|(run, flags)| run.contains(&at) && flags & INLINE != 0)
        };
        let mut lines = lines::scan(text).into_iter();
        lines.any(|line| line.fence.is_some() && (line.at..=line.end()).contains(&at))
            || (at > 0 && inline(at - 1) && inline(at))
    }
}

#[derive(Default)]
struct Syntax;
impl egui::cache::ComputerMut<&str, Arc<Source>> for Syntax {
    fn compute(&mut self, text: &str) -> Arc<Source> {
        // Beyond the store's prompt limit the user can still edit or cut text.
        if text.is_empty() || text.len() > 128 * 1024 {
            return Arc::new(Source {
                runs: vec![(0..text.len(), 0)],
                blocks: vec![],
            });
        }
        let mut flags = vec![0u16; text.len()];
        let lines = lines::scan(text);
        let mut blocks = vec![];
        let mut chunk = None;
        for (index, line) in lines.iter().enumerate() {
            if line.fence.is_some() || line.text.trim().is_empty() {
                if let Some(start) = chunk.take() {
                    inline(&text[start..line.at], &mut flags[start..line.at]);
                }
                if let Some(block) = line.fence
                    && line.closing
                {
                    blocks.push(Block::new(&lines, block, index));
                    let open = &lines[block.open];
                    mark(&mut flags, open.at..line.end(), CODE);
                    mark(&mut flags, open.at..open.end(), MARKER);
                    mark(&mut flags, line.at..line.end(), MARKER);
                }
                // An open fence stays plain until closed.
                continue;
            }
            chunk.get_or_insert(line.at);
            if lines::rule(line.text) {
                mark(&mut flags, line.at..line.end(), RULE);
            }
            if let Some(item) = line.item {
                let (start, end) = item.marker;
                mark(&mut flags, line.at + start..line.at + end, LINK);
                if let Some(at) = item.task {
                    let flag = if line.text.as_bytes()[at + 1] == b' ' {
                        LINK
                    } else {
                        CHECKED
                    };
                    mark(&mut flags, line.at + at..line.at + at + 3, flag);
                }
            }
        }
        if let Some(start) = chunk {
            inline(&text[start..], &mut flags[start..]);
        }
        let mut runs = vec![];
        let mut from = 0;
        for at in 1..flags.len() {
            if flags[at] != flags[from] {
                runs.push((from..at, flags[from]));
                from = at;
            }
        }
        runs.push((from..text.len(), flags[from]));
        Arc::new(Source { runs, blocks })
    }
}

pub(super) fn read(ui: &Ui, text: &str) -> Arc<Source> {
    ui.memory_mut(|m| {
        m.caches
            .cache::<egui::cache::FrameCache<Arc<Source>, Syntax>>()
            .get(text)
    })
}

pub(super) fn layout(ui: &Ui, text: &str, width: f32, colors: &mut Highlights) -> LayoutJob {
    let p = super::super::appearance::palette(ui);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let code = egui::TextStyle::Monospace.resolve(ui.style());
    let source = read(ui, text);
    let mut inks = colors.inks(ui, &source.blocks).into_iter().peekable();
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    for (range, flags) in &source.runs {
        let has = |mask| flags & mask != 0;
        let size = if has(H1) {
            18.0
        } else if has(H2) {
            16.0
        } else if has(H3 | STRONG) {
            15.0
        } else {
            14.0
        };
        let mut fmt = egui::TextFormat {
            font_id: egui::FontId::new(body.size * size / 14., body.family.clone()),
            color: p.foreground,
            ..Default::default()
        };
        if has(H1 | H2 | H3 | STRONG) {
            fmt.extra_letter_spacing = 0.3;
        }
        if has(QUOTE) {
            fmt.color = p.muted_foreground;
        }
        if has(EMPHASIS) {
            fmt.italics = true;
        }
        if has(STRIKE | RULE) {
            fmt.strikethrough = egui::Stroke::new(1.0, p.muted_foreground);
        }
        if has(LINK) {
            fmt.color = p.link;
        }
        if has(CHECKED) {
            fmt.color = p.status_success;
        }
        if has(CODE | INLINE) {
            fmt.font_id = code.clone();
            fmt.background = p.wash(if has(CODE) { 0.07 } else { 0.12 });
        }
        if has(MARKER) {
            fmt.color = p.muted_foreground;
        }
        let mut from = range.start;
        while let Some((ink, color)) = inks.next_if(|(ink, _)| ink.start < range.end) {
            if from < ink.start {
                job.append(&text[from..ink.start], 0.0, fmt.clone());
            }
            from = ink.end;
            let color = egui::TextFormat {
                color,
                ..fmt.clone()
            };
            job.append(&text[ink], 0.0, color);
        }
        if from < range.end {
            job.append(&text[from..range.end], 0.0, fmt);
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_ranges_cover_the_exact_source_and_leave_unclosed_code_and_paths_plain() {
        use egui::cache::ComputerMut;
        let text = "# 계획\n**strong** _soft_ ~~old~~ `한글`\n- [x] done\n> quoted\n\n```rs\nlet s = 0;\n```\n\n__init__.py 20~30, 40~50\n\n~~~\n**unfinished**";
        let runs = &Syntax.compute(text).runs;
        let flags = |part: &str| {
            let at = text.find(part).unwrap();
            runs.iter()
                .find(|(range, _)| range.contains(&at))
                .unwrap()
                .1
        };
        let raw: String = runs.iter().map(|(range, _)| &text[range.clone()]).collect();
        assert_eq!(raw, text);
        for (part, flag) in [
            ("계획", H1),
            ("strong", STRONG),
            ("soft", EMPHASIS),
            ("old", STRIKE),
            ("한글", INLINE),
            ("[x]", CHECKED),
            ("quoted", QUOTE),
            ("let s", CODE),
        ] {
            assert_ne!(flags(part) & flag, 0, "{part}");
        }
        assert_eq!(flags("unfinished"), 0);
        assert_eq!(flags("init__"), 0);
        assert_eq!(flags("30,"), 0);
        let mut h = egui_kittest::Harness::new_ui(|ui| {
            let job = layout(ui, text, 320.0, &mut Highlights::default());
            assert_eq!(job.text, text);
            let format = |part: &str| {
                let at = text.find(part).unwrap();
                &job.sections
                    .iter()
                    .find(|s| s.byte_range.contains(&at))
                    .unwrap()
                    .format
            };
            assert!(format("soft").italics);
            assert!(format("계획").font_id.size > 14.0);
            assert!(format("old").strikethrough.width > 0.0);
            assert_eq!(format("let s").font_id.family, egui::FontFamily::Monospace);
        });
        h.run_steps(2);
    }
}
