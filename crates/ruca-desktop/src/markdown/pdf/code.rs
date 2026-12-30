//! The editor's syntax colors for the code of an exported page, always for white paper.
use crate::{diff::ink::readable, markdown::language};
use eframe::egui::{Color32, Context, Style};
use egui_extras::syntax_highlighting::{CodeTheme, SyntectSettings, highlight_with};
use pulldown_cmark::{CodeBlockKind, CowStr, Event, Tag};
use std::cell::LazyCell;

/// What `page.css` gives code: its text and the background behind it.
const TEXT: Color32 = Color32::from_rgb(0x1f, 0x23, 0x28);
const PAPER: Color32 = Color32::from_rgb(0xf6, 0xf8, 0xfa);

/// The page's events with the text of each code block in colored pieces. The text stays text,
/// so the writer escapes it. Code in no known language is left as it is.
pub(super) fn colored<'a>(
    mut events: impl Iterator<Item = Event<'a>>,
) -> impl Iterator<Item = Event<'a>> {
    // A context of its own: the window's is locked while it colors.
    let ctx = Context::default();
    let known = LazyCell::new(SyntectSettings::default);
    // shortcut: what a document has past the editor's own limit stays plain, raise both together.
    let mut left = crate::workbench::HIGHLIGHT_LIMIT;
    let mut diagrams = 12usize;
    std::iter::from_fn(move || {
        let event = events.next()?;
        let Event::Start(Tag::CodeBlock(kind)) = &event else {
            return Some(vec![event]);
        };
        let language = match kind {
            CodeBlockKind::Fenced(info) => language(info).to_owned(),
            CodeBlockKind::Indented => String::new(),
        };
        let mut block = vec![event];
        let mut text = String::new();
        let end = loop {
            match events.next()? {
                Event::Text(run) => text.push_str(&run),
                event => break event,
            }
        };
        if diagrams > 0 && crate::markdown::diagrams::fence(Some(&language)) {
            diagrams -= 1;
            // Like the preview, only include pixels. Never put the diagram's
            // SVG, references or source markup into the HTML used for printing.
            if let Ok((drawing, _)) = crate::markdown::diagrams::raster(&text, false)
                && let Ok(png) = drawing.encode_png()
            {
                use base64::{Engine, prelude::BASE64_STANDARD};
                let data = BASE64_STANDARD.encode(png);
                let image = format!(
                    r#"<p><img alt="Mermaid diagram" src="data:image/png;base64,{data}"></p>"#
                );
                return Some(vec![Event::Html(image.into())]);
            }
        }
        let syntax = (!language.is_empty() && text.len() <= left)
            .then(|| known.ps.find_syntax_by_token(&language))
            .flatten();
        if let Some(syntax) = syntax {
            left -= text.len();
            let (style, theme) = (Style::default(), CodeTheme::light(12.0));
            let job = highlight_with(&ctx, &style, &theme, &text, &syntax.name, &known);
            for run in job
                .sections
                .chunk_by(|a, b| a.format.color == b.format.color)
            {
                let [r, g, b, _] = readable(run[0].format.color, PAPER, TEXT).to_array();
                let range = run[0].byte_range.start..run[run.len() - 1].byte_range.end;
                let open = format!(r#"<span style="color:#{r:02x}{g:02x}{b:02x}">"#);
                block.extend([
                    Event::Html(open.into()),
                    Event::Text(text[range].to_owned().into()),
                    Event::Html(CowStr::Borrowed("</span>")),
                ]);
            }
        } else {
            block.push(Event::Text(text.into()));
        }
        block.push(end);
        Some(block)
    })
    .flatten()
}
