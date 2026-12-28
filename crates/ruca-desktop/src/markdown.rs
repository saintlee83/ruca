//! Orca's Markdown preview: front matter as a separate block, pictures of the workspace shown,
//! GitHub's callouts and code copies as egui_commonmark draws them, and sections laid out one
//! at a time so a table of contents can scroll to each. [`page`] draws every other Markdown too.

pub(crate) mod growing;
pub(crate) mod html;
pub(crate) mod notes;
pub(crate) mod page;
pub(crate) mod parsed;
#[cfg(target_os = "macos")]
pub(crate) mod pdf;
mod pictures;
pub(crate) mod review;

use eframe::egui::{self, RichText, Ui};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::path::{Component, Path, PathBuf};
use std::{collections::BTreeMap, sync::LazyLock};
use unicode_normalization::UnicodeNormalization;

pub(crate) use page::{searched, text};
#[cfg(test)]
pub(crate) use pictures::tests::use_web;

/// The language a fence names, by a name the highlighter knows.
pub(crate) fn language(info: &str) -> &str {
    let name = info.split([' ', '\t', ',', '{']).next().unwrap_or_default();
    match name.to_ascii_lowercase().as_str() {
        // The highlighter has no TypeScript of its own.
        "ts" | "tsx" | "jsx" | "mjs" | "cjs" | "mts" | "cts" | "typescript" => "js",
        // It finds the others by the ending of their files.
        "javascript" => "js",
        "python" | "python3" => "py",
        "rust" => "rs",
        "ruby" => "rb",
        "markdown" => "md",
        "c++" => "cpp",
        "haskell" => "hs",
        "perl" => "pl",
        "shell" | "console" => "sh",
        "csharp" => "cs",
        "golang" => "go",
        "jsonc" | "json5" => "json",
        _ => name,
    }
}

/// Only matching fences at the start of a file delimit YAML or TOML metadata.
/// Borrow the inner text and the body; the source, including both fences, stays untouched.
pub fn split_front_matter(text: &str) -> (Option<&str>, &str) {
    fn fence(line: &str) -> &str {
        line.strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line)
            .trim_end_matches([' ', '\t'])
    }
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !source.starts_with("---") && !source.starts_with("+++") {
        return (None, text);
    }
    let mut lines = source.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (None, text);
    };
    let delimiter = fence(first);
    if !matches!(delimiter, "---" | "+++") {
        return (None, text);
    }
    let mut at = first.len();
    for line in lines {
        if fence(line) == delimiter {
            return (Some(&source[first.len()..at]), &source[at + line.len()..]);
        }
        at += line.len();
    }
    (None, text)
}

/// A heading of the text with what follows it up to the next: its level, its title and the line
/// it is on, counted from one.
pub struct Section {
    pub level: usize,
    pub title: String,
    pub line: usize,
    /// Where it begins in the text, and with which event.
    at: usize,
    first: usize,
}

// Use the same extensions as the preview renderer when deciding what is
// a heading or an image, rather than syntax inside a code block.
fn parser(text: &str) -> Parser<'_> {
    Parser::new_ext(text, options())
}

/// The document as it is drawn: without HTML of its own.
fn plain_events(text: &str) -> html::Events<'_> {
    html::shape(text, &mut parser(text).into_offset_iter())
}

/// The same for a document of the workspace, with its links to notes.
fn events(text: &str) -> html::Events<'_> {
    notes::shape(text, plain_events(text), true)
}

/// Whether the byte `at` of the text is in code, in a line or in a block of its own.
pub(crate) fn is_code(text: &str, at: usize) -> bool {
    parser(text)
        .into_offset_iter()
        .take_while(|(_, span)| span.start <= at)
        .any(|(event, span)| {
            matches!(event, Event::Code(_) | Event::Start(Tag::CodeBlock(_))) && span.contains(&at)
        })
}

/// Says so if `text` is for an agent and has a comment in HTML: its page leaves that out, and the
/// agent reads it. One in code counts too, as what stands before it here can differ from the page.
pub(crate) fn tell_of_comments(ctx: &egui::Context, text: &str) {
    if text.contains("<!--") {
        crate::toast::info(
            ctx,
            "The prompt has a hidden comment (<!-- … -->), which pages leave out. It can carry \
             instructions, so read the prompt before you send it.",
        );
    }
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST
}

/// Text shown by CommonMark, with every section open. Emphasis, links and
/// inline code can split one phrase across widgets. Soft breaks draw a space.
/// Block boundaries and images break continuity without contributing markup
/// or metadata. `workspace` tells a document of the workspace, which can link to notes.
pub(crate) fn search_text(body: &str, workspace: bool) -> String {
    let inline = |tag| {
        matches!(
            tag,
            TagEnd::Strong
                | TagEnd::Emphasis
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Subscript
                | TagEnd::Superscript
        )
    };
    let mut images = 0usize;
    let mut text = String::with_capacity(body.len());
    let events = if workspace { events } else { plain_events };
    for (event, _) in events(body) {
        match event {
            Event::Start(Tag::Image { .. }) => images += 1,
            Event::End(TagEnd::Image) => {
                images = images.saturating_sub(1);
                text.push('\n');
            }
            _ if images > 0 => {}
            Event::Text(run) | Event::Code(run) => text.push_str(&run),
            Event::InlineHtml(_) => {}
            Event::SoftBreak => text.push(' '),
            Event::Start(tag) if inline(tag.to_end()) => {}
            Event::End(tag) if inline(tag) => {}
            _ if !text.is_empty() && !text.ends_with('\n') => text.push('\n'),
            _ => {}
        }
    }
    text
}

/// Split on top-level headings only. Let CommonMark distinguish headings
/// from literal lines inside indented code, nested lists and longer fences.
/// One in `<details>` belongs to the section around it, as one in a list does.
fn sections(text: &str, events: &html::Events, first_line: usize) -> Vec<Section> {
    let begins = |level, line, at, first| Section {
        level,
        title: String::new(),
        line,
        at,
        first,
    };
    let mut out = Vec::new();
    let mut section = begins(0, first_line, 0, 0);
    let mut depth = 0;
    let mut heading = false;
    for (index, (event, span)) in events.iter().enumerate() {
        match event {
            // One of HTML can stand in the middle of a block.
            Event::Start(Tag::Heading {
                level, id: None, ..
            }) if depth == 0 => {
                let at = span.start;
                let before = &text[section.at..at];
                let line = section.line + before.bytes().filter(|b| *b == b'\n').count();
                let next = begins(*level as usize, line, at, index);
                let last = std::mem::replace(&mut section, next);
                if !before.is_empty() {
                    out.push(last);
                }
                heading = true;
            }
            Event::End(TagEnd::Heading(_)) => heading = false,
            Event::Text(label) | Event::Code(label) if heading => section.title.push_str(label),
            Event::SoftBreak if heading => section.title.push(' '),
            _ => {}
        }
        depth += html::step(event);
    }
    if section.at < text.len() {
        out.push(section);
    }
    out
}

/// GitHub's name for a heading: in lower case without its punctuation, and spaces as hyphens.
/// Composed as a keyboard types it, however the document has it.
pub(crate) fn anchor(title: &str) -> String {
    static DROPPED: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[^\w\- ]").expect("a fixed pattern"));
    let title = title.nfc().collect::<String>().to_lowercase();
    DROPPED.replace_all(&title, "").replace(' ', "-")
}

/// A heading of the text, also one inside a list or a quote.
struct Heading {
    title: String,
    level: usize,
    /// GitHub's name for it, with a number after one that is taken.
    anchor: String,
    at: usize,
}

fn headings(events: &html::Events) -> Vec<Heading> {
    let mut found = vec![];
    let mut taken = std::collections::HashMap::<String, usize>::new();
    let (mut title, mut heading, mut image) = (String::new(), None, false);
    for (event, span) in events {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                heading = Some((*level as usize, span.start))
            }
            Event::Start(Tag::Image { .. }) => image = true,
            Event::End(TagEnd::Image) => image = false,
            Event::Text(run) | Event::Code(run) if heading.is_some() && !image => {
                title.push_str(run);
            }
            Event::SoftBreak if heading.is_some() => title.push(' '),
            Event::End(TagEnd::Heading(_)) => {
                let title = std::mem::take(&mut title);
                let plain = self::anchor(&title);
                let mut anchor = plain.clone();
                while taken.contains_key(&anchor) {
                    let count = taken.entry(plain.clone()).or_default();
                    *count += 1;
                    anchor = format!("{plain}-{count}");
                }
                taken.insert(anchor.clone(), 0);
                if let Some((level, at)) = heading.take() {
                    found.push(Heading {
                        title,
                        level,
                        anchor,
                        at,
                    });
                }
            }
            _ => {}
        }
    }
    found
}

/// The section a link's `#name` leads to: its index and its line. Names are GitHub's. A heading
/// inside a list or a quote leads to the section it is in.
pub fn anchored(text: &str, first_line: usize, name: &str) -> Option<(usize, usize)> {
    let name = crate::terminal_session::decode_uri_path(name)?;
    let name = name.nfc().collect::<String>().to_lowercase();
    let events = events(text);
    let heading = headings(&events).into_iter().find(|h| h.anchor == name)?;
    let sections = sections(text, &events, first_line);
    let index = sections.iter().rposition(|s| s.at <= heading.at)?;
    Some((index, sections[index].line))
}

/// The workspace path a picture link of a document in `dir` names, when it is a plain path
/// that stays inside the workspace. A link writes a space or a Korean letter as `%XX`.
fn resolve(dir: &Path, link: &str) -> Option<PathBuf> {
    if link.contains("://") || link.starts_with('#') || link.starts_with("data:") {
        return None;
    }
    let mut path = PathBuf::new();
    let link = crate::terminal_session::decode_uri_path(link.split(['?', '#']).next()?)?;
    for part in dir.join(link).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::ParentDir => {
                if !path.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(path)
}

/// Has each picture of the workspace that `events` link to under its `bytes://` address, and
/// tells which those are. The address names the workspace, as two can hold a picture at the
/// same path. Asked of the parser: an image-looking literal in code is part of the rendered text
/// and must never become a private loader URL.
fn link_pictures(
    events: &mut html::Events,
    workspace: &Path,
    dir: &Path,
) -> BTreeMap<String, PathBuf> {
    let workspace = crate::slash_path(workspace);
    let prefix = if workspace.starts_with('/') { "" } else { "/" };
    let mut pictures = BTreeMap::new();
    for (event, _) in events {
        let Event::Start(Tag::Image { dest_url, .. }) = event else {
            continue;
        };
        let Some(path) = resolve(dir, dest_url) else {
            continue;
        };
        let uri = format!(
            "bytes://workspace{prefix}{}/{}",
            workspace.trim_end_matches('/'),
            crate::slash_path(&path)
        );
        *dest_url = uri.clone().into();
        pictures.insert(uri, path);
    }
    pictures
}

pub(crate) struct Geometry {
    pub hide_front: bool,
    pub front_text: Option<egui::Rect>,
    pub body_top: f32,
    pub sections: Vec<egui::Rect>,
}

/// Where a click on a link that is not a web address is left, for the editor to take up.
pub(crate) fn clicked_link() -> egui::Id {
    egui::Id::new("markdown-preview-link")
}

/// Where a heading's name waits for the document of the editor `id` to be drawn.
pub(crate) fn wanted_anchor(id: egui::Id) -> egui::Id {
    id.with("markdown-anchor")
}

/// A web address goes to the browser. Anything else names a file: the system would look for it
/// in the folder Ruca was started in, or open it with whatever claims its scheme.
fn render_link(ui: &mut Ui, href: &str, label: egui::text::LayoutJob) {
    if crate::chat::web_link(href) {
        page::tell_address(ui.hyperlink_to(label, href), href);
        return;
    }
    let clicked = if let Some(target) = notes::target(href) {
        notes::show(ui, target, label)
    } else {
        let link = ui.link(label).on_hover_text(href);
        link.clicked() || link.middle_clicked()
    };
    if clicked {
        ui.data_mut(|d| d.insert_temp(clicked_link(), href.to_owned()));
    }
}

/// Draws the preview: the front matter's lines, then each section. Scrolls to the section
/// `scroll_to` names, when one does. `page` keeps which parts of the document are unfolded.
pub fn show(
    ui: &mut Ui,
    page: page::Page,
    cache: &mut egui_commonmark::CommonMarkCache,
    document: &parsed::Parsed,
    front: Option<&str>,
    scroll_to: Option<usize>,
) -> Geometry {
    let mut hide_front = false;
    let front_text = front.map(|front| {
        // A preformatted block retains nested YAML, TOML sections and comments.
        // Keep the original header shortcut, sharing the menu's visibility flag.
        let block = egui::Frame::group(ui.style())
            .fill(ui.visuals().faint_bg_color)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                hide_front = ui
                    .add(egui::Button::new(RichText::new("Front Matter").size(12.5)).frame(false))
                    .on_hover_text("Hide front matter. Show it again in More actions.")
                    .clicked();
                ui.add(egui::Label::new(RichText::new(front.trim()).monospace()).wrap())
                    .rect
            });
        ui.add_space(8.0);
        block.inner
    });
    let body_top = ui.cursor().top();
    cache.render_link = Some(render_link);
    let sections = document.draw(ui, page, cache, scroll_to);
    cache.render_link = None;
    Geometry {
        hide_front,
        front_text,
        body_top,
        sections,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sections of a text, and the text of each.
    fn cut(text: &str, first_line: usize) -> (Vec<Section>, Vec<&str>) {
        let found = sections(text, &events(text), first_line);
        let ends = found.iter().skip(1).map(|s| s.at).chain([text.len()]);
        let texts = found.iter().zip(ends).map(|(s, end)| &text[s.at..end]);
        let texts = texts.collect();
        (found, texts)
    }

    /// The addresses of the pictures and links in a text as they are drawn, and the files that
    /// have to be read for them.
    fn linked(text: &str, workspace: &str, dir: &str) -> (Vec<String>, Vec<PathBuf>) {
        let mut events = events(text);
        let files = link_pictures(&mut events, Path::new(workspace), Path::new(dir));
        let addresses = events.into_iter().filter_map(|(event, _)| match event {
            Event::Start(Tag::Image { dest_url, .. } | Tag::Link { dest_url, .. }) => {
                Some(dest_url.into_string())
            }
            _ => None,
        });
        (addresses.collect(), files.into_values().collect())
    }

    #[test]
    fn front_matter_requires_a_leading_complete_matching_fence() {
        for (text, inner, body) in [
            (
                "\u{feff}--- \t\r\n  title: 문서\r\n---\t\r\nBody",
                "  title: 문서\r\n",
                "Body",
            ),
            ("+++\n# comment\n  +++\n+++\t", "# comment\n  +++\n", ""),
            ("+++\n+++\n# Title", "", "# Title"),
            ("---\n+++\n---\n---", "+++\n", "---"),
        ] {
            assert_eq!(split_front_matter(text), (Some(inner), body));
        }
        for text in [
            "",
            "---",
            " ---\n---",
            "---\n ---",
            "---\n+++",
            "+++\nkey = 1",
            "----\n---",
            "+++\n+++\r",
            "---\n---extra",
            "\n---\n---",
            "---\n---\u{a0}",
        ] {
            assert_eq!(split_front_matter(text), (None, text));
        }
    }

    #[test]
    fn html_is_found_by_its_words_and_a_section_that_folds_is_not_cut() {
        let text = "# One\n<h2 align=center>Two &amp; more</h2>\n<details>\n<summary>See</summary>\n\n\
            ## Inside\n\n</details>\n\n## Three\nH<sub>2</sub>O <!-- hidden -->\n";
        let (found, texts) = cut(text, 1);
        let titles: Vec<_> = found.iter().map(|s| (s.title.as_str(), s.line)).collect();
        assert_eq!(titles, [("One", 1), ("Three", 10)]);
        assert!(texts[1].starts_with("## Three"), "{texts:?}");
        assert_eq!(anchored(text, 1, "two--more"), Some((0, 1)));
        assert_eq!(anchored(text, 1, "inside"), Some((0, 1)));
        assert_eq!(anchored(text, 1, "three"), Some((1, 10)));
        let words = search_text(text, true);
        assert!(words.contains("H2O"), "{words}");
        assert!(words.contains("See\nInside\nThree"), "{words}");
        assert!(!words.contains("hidden") && !words.contains('<'), "{words}");
    }

    #[test]
    fn a_picture_of_the_workspace_can_stand_in_a_tag() {
        let text = "<p align=center>\n<IMG width=40 alt='a \"b\"' src='img/a&amp;b.png'>\n</p>\n\n\
             |x|\n|-|\n|<img src=c.png>|\n\n> <img\n> src=\"../out.png\"> <img src=\"https://x/d.png\">\n";
        let mut events = events(text);
        let files = link_pictures(&mut events, Path::new("/w \"1\""), Path::new("docs"));
        let read: Vec<PathBuf> = files.into_values().collect();
        let expected = ["docs/c.png", "docs/img/a&b.png", "out.png"].map(PathBuf::from);
        assert_eq!(read, expected);
        let images: Vec<_> = events
            .into_iter()
            .filter_map(|(event, _)| match event {
                Event::Start(Tag::Image { dest_url, id, .. }) => {
                    Some((dest_url.into_string(), id.into_string()))
                }
                _ => None,
            })
            .collect();
        let own =
            |path: &str, size: &str| (format!("bytes://workspace/w \"1\"/{path}"), size.into());
        assert_eq!(
            images,
            [
                own("docs/img/a&b.png", "40x"),
                own("docs/c.png", "x"),
                own("out.png", "x"),
                ("https://x/d.png".into(), "x".into()),
            ]
        );
    }

    #[test]
    fn a_link_finds_its_heading_by_github_s_name_for_it() {
        let text = "Intro\n# What's *new* in `v1.2`?\n## 설치 방법\n## Notes\n## 설치 방법\n\
            ## Notes-1\n> ## Notes\n\n## snake_case & more ![logo](a.png)\n## [Guide][g]\n\n\
            [g]: https://x\n";
        for (name, found) in [
            ("whats-new-in-v12", Some((1, 12))),
            ("What%27s-new", None),
            ("설치-방법", Some((2, 13))),
            ("%EC%84%A4%EC%B9%98-%EB%B0%A9%EB%B2%95-1", Some((4, 15))),
            ("Notes", Some((3, 14))),
            ("notes-1", Some((5, 16))),
            ("notes-2", Some((5, 16))),
            ("notes-1-1", None),
            ("snake_case--more-", Some((6, 19))),
            ("guide", Some((7, 20))),
            ("", None),
        ] {
            assert_eq!(anchored(text, 11, name), found, "{name}");
        }
        // A long definition that every section refers to is not read again for each.
        let long = format!("[g]:{}https://x\n\n", " ".repeat(1 << 20));
        let text = long + &"## See [Guide][g]\n".repeat(3000);
        let began = std::time::Instant::now();
        assert_eq!(anchored(&text, 1, "see-guide-2999"), Some((3000, 3002)));
        assert!(began.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn front_matter_sections_and_picture_links_are_found() {
        let text = "---\ntitle: Plan\ntags: a\n---\nIntro\n# One\nText\n```\n# not a heading\n```\n## Two\n";
        let (front, body) = split_front_matter(text);
        assert_eq!(front, Some("title: Plan\ntags: a\n"));
        let (found, texts) = cut(body, 5);
        let titles: Vec<_> = found
            .iter()
            .map(|s| (s.level, s.title.as_str(), s.line))
            .collect();
        assert_eq!(titles, [(0, "", 5), (1, "One", 6), (2, "Two", 11)]);
        assert!(texts[1].contains("# not a heading"));
        assert_eq!(texts.concat(), body);
        assert_eq!(
            resolve(Path::new("docs"), "img/a.png"),
            Some("docs/img/a.png".into())
        );
        assert_eq!(resolve(Path::new("docs"), "../a.png"), Some("a.png".into()));
        assert_eq!(resolve(Path::new("docs"), "../../a.png"), None);
        assert_eq!(resolve(Path::new("docs"), "https://x/a.png"), None);
        assert_eq!(
            linked("![a](img/a.png) ![b](https://x/b.png)", "/w", "docs"),
            (
                vec![
                    "bytes://workspace/w/docs/img/a.png".into(),
                    "https://x/b.png".into()
                ],
                vec!["docs/img/a.png".into()]
            )
        );
        // Another workspace's picture at the same path is another one.
        let other = linked("![a](img/a.png)", "/v", "docs").0;
        assert_eq!(other, ["bytes://workspace/v/docs/img/a.png"]);
        // Every way Markdown writes a picture is one: spaces and parentheses in the address,
        // brackets in the text, and an address given elsewhere.
        let text = "![a [x]](<my img/a (1).png>) `![no](b.png)` ![c][pic] ![pic][] ![](d(2).png 'T')\n\n[pic]: e.png\n";
        assert_eq!(
            linked(text, "/w", "").0,
            [
                "bytes://workspace/w/my img/a (1).png",
                "bytes://workspace/w/e.png",
                "bytes://workspace/w/e.png",
                "bytes://workspace/w/d(2).png"
            ]
        );
        // Pictures in links and tables, one with characters that end an address or a cell. A
        // file is read once, however often it is linked.
        let text = "[![a](b.png)](https://x)\n\n|![a\\|b](f/a\\|&lt;\\>.png)|![m][m]|![m]|\n|-|-|-|\n\n[m]: gone.png\n";
        let (addresses, files) = linked(text, "/w", "");
        assert_eq!(
            addresses,
            [
                "https://x",
                "bytes://workspace/w/b.png",
                "bytes://workspace/w/f/a|<>.png",
                "bytes://workspace/w/gone.png",
                "bytes://workspace/w/gone.png"
            ]
        );
        assert_eq!(
            files,
            ["b.png", "f/a|<>.png", "gone.png"].map(PathBuf::from)
        );
        // A link's escapes are read, and the picture is still one under a path with spaces.
        let text = "![a](my%20img/%EA%B7%B8%EB%A6%BC.png)";
        assert_eq!(
            linked(text, "/My (work)", ""),
            (
                vec!["bytes://workspace/My (work)/my img/그림.png".into()],
                vec!["my img/그림.png".into()]
            )
        );
    }
}
