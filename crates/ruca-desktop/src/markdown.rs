//! Orca's Markdown preview: front matter as its own table, pictures of the workspace shown,
//! GitHub's callouts and code copies as egui_commonmark draws them, and sections laid out one
//! at a time so a table of contents can scroll to each.

use eframe::egui::{self, Align, RichText, Ui};
use std::path::{Component, Path, PathBuf};

/// The front matter of a Markdown text, between its first two `---` lines, and the rest.
pub fn split_front_matter(text: &str) -> (Option<&str>, &str) {
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, text);
    };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (Some(&rest[..at]), &rest[at + line.len()..]);
        }
        at += line.len();
    }
    (None, text)
}

/// A heading of the text and what follows it up to the next: its level, its title, the line
/// it is on, counted from one, and the section's text.
pub struct Section<'a> {
    pub level: usize,
    pub title: String,
    pub line: usize,
    pub text: &'a str,
}

/// The text cut at each ATX heading outside a fenced code block. What comes before the first
/// heading is a section of level zero. `first_line` is the line the text starts on.
pub fn sections(text: &str, first_line: usize) -> Vec<Section<'_>> {
    let mut out = vec![];
    let (mut start, mut at, mut fenced) = (0, 0, false);
    let mut current: (usize, String, usize) = (0, String::new(), first_line);
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        let heading = !fenced
            && (1..=6).contains(&level)
            && trimmed[level..].starts_with([' ', '\t', '\n', '\r']);
        if heading {
            if at > start || current.0 > 0 {
                out.push(Section {
                    level: current.0,
                    title: current.1.clone(),
                    line: current.2,
                    text: &text[start..at],
                });
            }
            let title = trimmed[level..]
                .trim()
                .trim_end_matches('#')
                .trim()
                .to_owned();
            current = (level, title, first_line + index);
            start = at;
        }
        at += line.len();
    }
    if at > start || current.0 > 0 {
        out.push(Section {
            level: current.0,
            title: current.1,
            line: current.2,
            text: &text[start..],
        });
    }
    out
}

/// The workspace path a picture link of a document in `dir` names, when it is a plain path
/// that stays inside the workspace.
fn resolve(dir: &Path, link: &str) -> Option<PathBuf> {
    if link.contains("://") || link.starts_with('#') || link.starts_with("data:") {
        return None;
    }
    let mut path = PathBuf::new();
    for part in dir.join(link.split(['?', '#']).next()?).components() {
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

/// The text with each picture of the workspace it links to given to egui and linked by its
/// `bytes://` address instead. `read` gives a picture's bytes by its workspace path; the
/// address names the workspace, as two can hold a picture at the same path.
pub fn with_pictures(
    ctx: &egui::Context,
    text: &str,
    workspace: &Path,
    dir: &Path,
    given: &mut std::collections::HashSet<String>,
    read: impl Fn(&Path) -> Option<Vec<u8>>,
) -> String {
    let link = regex::Regex::new(r#"!\[([^\]]*)\]\(\s*<?([^)\s>]+)>?(\s+"[^"]*")?\s*\)"#)
        .expect("a fixed pattern");
    let workspace = crate::slash_path(workspace);
    let prefix = if workspace.starts_with('/') { "" } else { "/" };
    link.replace_all(text, |found: &regex::Captures<'_>| {
        let whole = found[0].to_owned();
        let Some(path) = resolve(dir, &found[2]) else {
            return whole;
        };
        let uri = format!(
            "bytes://workspace{prefix}{}/{}",
            workspace.trim_end_matches('/'),
            crate::slash_path(&path)
        );
        if !given.contains(&uri) {
            let Some(bytes) = read(&path) else {
                return whole;
            };
            ctx.include_bytes(uri.clone(), bytes);
            given.insert(uri.clone());
        }
        format!("![{}]({uri})", &found[1])
    })
    .into_owned()
}

/// Draws the preview: the front matter's lines, then each section. Scrolls to the section
/// `scroll_to` names, when one does.
pub fn show(
    ui: &mut Ui,
    cache: &mut egui_commonmark::CommonMarkCache,
    text: &str,
    first_line: usize,
    front: Option<&str>,
    scroll_to: Option<usize>,
) {
    if let Some(front) = front {
        egui::CollapsingHeader::new(RichText::new("Front Matter").size(12.5))
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("front-matter")
                    .num_columns(2)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        for line in front.lines().filter(|l| !l.trim().is_empty()) {
                            let (key, value) = line.split_once(':').unwrap_or((line, ""));
                            ui.label(RichText::new(key.trim()).monospace().weak());
                            ui.label(value.trim());
                            ui.end_row();
                        }
                    });
            });
        ui.add_space(8.0);
    }
    for (index, section) in sections(text, first_line).iter().enumerate() {
        let top = ui.cursor().top();
        egui_commonmark::CommonMarkViewer::new().show(ui, cache, section.text);
        if scroll_to == Some(index) {
            let rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=top + 40.0);
            ui.scroll_to_rect(rect, Some(Align::TOP));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_sections_and_picture_links_are_found() {
        let text = "---\ntitle: Plan\ntags: a\n---\nIntro\n# One\nText\n```\n# not a heading\n```\n## Two\n";
        let (front, body) = split_front_matter(text);
        assert_eq!(front, Some("title: Plan\ntags: a\n"));
        let found = sections(body, 5);
        let titles: Vec<_> = found
            .iter()
            .map(|s| (s.level, s.title.as_str(), s.line))
            .collect();
        assert_eq!(titles, [(0, "", 5), (1, "One", 6), (2, "Two", 11)]);
        assert!(found[1].text.contains("# not a heading"));
        assert_eq!(
            resolve(Path::new("docs"), "img/a.png"),
            Some("docs/img/a.png".into())
        );
        assert_eq!(resolve(Path::new("docs"), "../a.png"), Some("a.png".into()));
        assert_eq!(resolve(Path::new("docs"), "../../a.png"), None);
        assert_eq!(resolve(Path::new("docs"), "https://x/a.png"), None);
        let ctx = egui::Context::default();
        let mut given = Default::default();
        let shown = with_pictures(
            &ctx,
            "![a](img/a.png) ![b](https://x/b.png)",
            Path::new("/w"),
            Path::new("docs"),
            &mut given,
            |_| Some(vec![1]),
        );
        assert_eq!(
            shown,
            "![a](bytes://workspace/w/docs/img/a.png) ![b](https://x/b.png)"
        );
        // Another workspace's picture at the same path is read for it, not taken from the first.
        let read = std::cell::Cell::new(0);
        let other = with_pictures(
            &ctx,
            "![a](img/a.png)",
            Path::new("/v"),
            Path::new("docs"),
            &mut given,
            |_| {
                read.set(read.get() + 1);
                Some(vec![2])
            },
        );
        assert_eq!(other, "![a](bytes://workspace/v/docs/img/a.png)");
        assert_eq!(read.get(), 1);
    }
}
