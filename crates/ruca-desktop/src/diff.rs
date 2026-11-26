//! A unified diff in one galley: colored ink per line and a full-width tint behind changes.

use crate::theme::{self, Palette};
use eframe::egui::{self, Color32, Galley, Rect, Shape, TextFormat, Ui, text::LayoutJob};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    Context,
    Added,
    Removed,
    Hunk,
    Meta,
}

/// `@@ -start,old +start,new @@`: the line counts the hunk body still owes.
fn hunk_counts(header: &str) -> Option<(u32, u32)> {
    let mut ranges = header.strip_prefix("@@ ")?.split(' ');
    let mut count = |sign: char| {
        let range = ranges.next()?.strip_prefix(sign)?;
        match range.split_once(',') {
            Some((_, count)) => count.parse().ok(),
            None => Some(1),
        }
    };
    Some((count('-')?, count('+')?))
}

/// Classifies by hunk position, not prefix alone: a removed `-- comment` line also starts `---`.
fn classify(text: &str) -> Vec<Line> {
    let (mut old, mut new) = (0u32, 0u32);
    text.split_inclusive('\n')
        .map(|line| {
            if old == 0 && new == 0 {
                return match hunk_counts(line) {
                    Some(counts) => {
                        (old, new) = counts;
                        Line::Hunk
                    }
                    None => Line::Meta,
                };
            }
            match line.as_bytes().first() {
                Some(b'+') => {
                    new = new.saturating_sub(1);
                    Line::Added
                }
                Some(b'-') => {
                    old = old.saturating_sub(1);
                    Line::Removed
                }
                // "\ No newline at end of file" belongs to the line before it.
                Some(b'\\') => Line::Meta,
                _ => {
                    old = old.saturating_sub(1);
                    new = new.saturating_sub(1);
                    Line::Context
                }
            }
        })
        .collect()
}

pub struct DiffView {
    text: String,
    lines: Vec<Line>,
    /// Laid out once per palette and scale; a 256 KiB patch is too large to lay out per frame.
    galley: Option<(Palette, u32, Arc<Galley>)>,
    /// The line to bring to the top the next time the diff is drawn.
    reveal: Option<usize>,
}

impl DiffView {
    pub fn new(text: String) -> Self {
        Self {
            lines: classify(&text),
            text,
            galley: None,
            reveal: None,
        }
    }

    /// Scrolls to the diff of `path` the next time this is drawn. Reports whether it has one.
    pub fn reveal(&mut self, path: &str) -> bool {
        let ending = format!(" b/{path}");
        self.reveal = self
            .text
            .lines()
            .position(|line| line.starts_with("diff --git ") && line.ends_with(&ending));
        self.reveal.is_some()
    }

    fn layout(&mut self, ui: &Ui, p: Palette) -> Arc<Galley> {
        let scale = ui.ctx().pixels_per_point().to_bits();
        if let Some((palette, at, galley)) = &self.galley
            && *palette == p
            && *at == scale
        {
            return galley.clone();
        }
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        for (line, kind) in self.text.split_inclusive('\n').zip(&self.lines) {
            let color = match kind {
                // Placeholder ink takes the label's text color at paint time.
                Line::Context => Color32::PLACEHOLDER,
                Line::Added => p.git_added,
                Line::Removed => p.git_deleted,
                Line::Hunk => p.link,
                Line::Meta => p.muted_foreground,
            };
            job.append(
                line,
                0.0,
                TextFormat {
                    font_id: theme::mono(12.5),
                    color,
                    ..Default::default()
                },
            );
        }
        let galley = ui.fonts(|fonts| fonts.layout_job(job));
        self.galley = Some((p, scale, galley.clone()));
        galley
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let galley = self.layout(ui, p);
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    // Reserved before the text so the tints paint behind it.
                    let tints = ui.painter().add(Shape::Noop);
                    let response = ui.add(egui::Label::new(galley.clone()).selectable(true));
                    let origin = response.rect.min;
                    let clip = ui.clip_rect();
                    let mut shapes = Vec::new();
                    let mut index = 0;
                    let mut reveal = self.reveal.take();
                    for placed in &galley.rows {
                        let top = origin.y + placed.pos.y;
                        let bottom = top + placed.row.size.y;
                        if reveal == Some(index) {
                            reveal = None;
                            ui.scroll_to_rect(
                                Rect::from_x_y_ranges(clip.x_range(), top..=bottom),
                                Some(egui::Align::TOP),
                            );
                        }
                        let tint = match self.lines.get(index) {
                            Some(Line::Added) => {
                                Some(p.git_added.gamma_multiply(if p.dark { 0.16 } else { 0.13 }))
                            }
                            Some(Line::Removed) => {
                                Some(
                                    p.git_deleted
                                        .gamma_multiply(if p.dark { 0.18 } else { 0.11 }),
                                )
                            }
                            _ => None,
                        };
                        if let Some(tint) = tint
                            && bottom >= clip.top()
                            && top <= clip.bottom()
                        {
                            shapes.push(Shape::rect_filled(
                                Rect::from_x_y_ranges(clip.x_range(), top..=bottom),
                                0,
                                tint,
                            ));
                        }
                        if placed.row.ends_with_newline {
                            index += 1;
                        }
                    }
                    ui.painter().set(tints, Shape::Vec(shapes));
                    ui.add_space(12.0);
                });
                ui.add_space(8.0);
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunk_position_decides_the_line_kind() {
        // Joined line by line: a `\` continuation would eat the space that marks context.
        let patch = [
            "diff --git a/q.sql b/q.sql",
            "--- a/q.sql",
            "+++ b/q.sql",
            "@@ -1,3 +1,3 @@ select",
            " select 1;",
            "--- old comment",
            "+++ new comment",
            " select 2;",
            "\\ No newline at end of file",
            "@@ -9 +9,2 @@",
            "-gone",
            "+kept",
            "+added",
            "diff --git a/next b/next",
            "",
        ]
        .join("\n");
        use Line::{Added, Context, Hunk, Meta, Removed};
        assert_eq!(
            classify(&patch),
            [
                Meta, Meta, Meta, Hunk, Context, Removed, Added, Context, Meta, Hunk, Removed,
                Added, Added, Meta
            ]
        );
        let mut view = DiffView::new(patch);
        assert!(view.reveal("next"));
        assert_eq!(view.reveal, Some(13));
        assert!(!view.reveal("q"));
        assert_eq!(hunk_counts("@@ -0,0 +1 @@\n"), Some((0, 1)));
        assert_eq!(hunk_counts("@@@ -1,2 -1,2 +1,3 @@@\n"), None);
    }
}
