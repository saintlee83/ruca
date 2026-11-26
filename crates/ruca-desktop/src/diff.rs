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

/// A remark on one line of a diff, for whoever made the change.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub path: String,
    /// The line in the file as it is now.
    pub line: u32,
    pub text: String,
}

/// The file a diff line belongs to and its line there, on the new side: a removed line is
/// where it used to stand. File headers and hunk headers are no line of a file.
fn locate(text: &str, lines: &[Line], index: usize) -> Option<(String, u32)> {
    let (mut path, mut next) = (None, 0);
    for (at, (line, kind)) in text.lines().zip(lines).enumerate() {
        match kind {
            Line::Meta => {
                // A deleted file only has an old name.
                if let Some(name) = line.strip_prefix("+++ b/") {
                    path = Some(name);
                } else if let Some(name) = line.strip_prefix("--- a/") {
                    path = Some(name);
                }
            }
            Line::Hunk => {
                let start = line.split(' ').nth(2)?.strip_prefix('+')?;
                next = start.split(',').next()?.parse().ok()?;
            }
            _ if at == index => return Some((path?.to_owned(), next)),
            Line::Removed => {}
            _ => next += 1,
        }
        if at == index {
            return None;
        }
    }
    None
}

/// Classifies by hunk position, not prefix alone: a removed `-- comment` line also starts `---`.
fn classify(text: &str) -> Vec<Line> {
    let (mut old, mut new) = (0u32, 0u32);
    // The marker columns of a combined diff, as a conflicted file has: one per parent.
    let mut parents = 0;
    text.split_inclusive('\n')
        .map(|line| {
            if parents > 0 {
                // Every line of a combined hunk leads with a marker, so the first line that
                // does not is past it.
                let markers = line.get(..parents).unwrap_or(line);
                if line.starts_with([' ', '+', '-']) {
                    return if markers.contains('+') {
                        Line::Added
                    } else if markers.contains('-') {
                        Line::Removed
                    } else {
                        Line::Context
                    };
                }
                parents = 0;
            }
            if old == 0 && new == 0 {
                return match hunk_counts(line) {
                    Some(counts) => {
                        (old, new) = counts;
                        Line::Hunk
                    }
                    None if line.starts_with("@@@") => {
                        parents = line.bytes().take_while(|b| *b == b'@').count() - 1;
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
    /// Whether a line's menu offers to note something about it.
    pub notes: bool,
    /// The line whose menu is open and the note being written for it.
    noting: Option<(usize, String)>,
}

impl DiffView {
    pub fn new(text: String) -> Self {
        Self {
            lines: classify(&text),
            text,
            galley: None,
            reveal: None,
            notes: false,
            noting: None,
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

    /// Draws the diff. Reports a note the user wrote for one of its lines.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Note> {
        let p = theme::palette(ui.ctx());
        let galley = self.layout(ui, p);
        let mut note = None;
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
                    // The line a secondary click lands on is the one its menu is about.
                    let asked = response
                        .secondary_clicked()
                        .then(|| response.interact_pointer_pos())
                        .flatten()
                        .filter(|_| self.notes);
                    let mut shapes = Vec::new();
                    let mut index = 0;
                    let mut reveal = self.reveal.take();
                    for placed in &galley.rows {
                        let top = origin.y + placed.pos.y;
                        let bottom = top + placed.row.size.y;
                        if asked.is_some_and(|pos| (top..bottom).contains(&pos.y)) {
                            self.noting = Some((index, String::new()));
                        }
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
                    if self.notes {
                        // The menu holds a text field, so a click inside must not close it.
                        egui::Popup::context_menu(&response)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| note = self.note_menu(ui));
                    }
                    ui.add_space(12.0);
                });
                ui.add_space(8.0);
            });
        note
    }

    fn note_menu(&mut self, ui: &mut Ui) -> Option<Note> {
        let (index, text) = self.noting.as_mut()?;
        let Some((path, line)) = locate(&self.text, &self.lines, *index) else {
            ui.label("Notes go on a line of a file.");
            return None;
        };
        ui.set_width(300.0);
        ui.label(egui::RichText::new(format!("{path}:{line}")).font(theme::mono(12.0)));
        let field = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text("Note for the agent")
                .desired_width(f32::INFINITY),
        );
        if ui.memory(|memory| memory.focused().is_none()) {
            field.request_focus();
        }
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ready = !text.trim().is_empty();
        if (crate::controls::ghost_button(ui, ready, "Add note").clicked() || entered) && ready {
            let text = text.trim().to_owned();
            self.noting = None;
            ui.close();
            return Some(Note { path, line, text });
        }
        None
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
        // Notes name the file and the line on its new side.
        let at = |index| locate(&view.text, &view.lines, index);
        assert_eq!(at(0), None);
        assert_eq!(at(3), None);
        assert_eq!(at(4), Some(("q.sql".into(), 1)));
        assert_eq!(at(5), Some(("q.sql".into(), 2)));
        assert_eq!(at(6), Some(("q.sql".into(), 2)));
        assert_eq!(at(7), Some(("q.sql".into(), 3)));
        assert_eq!(at(10), Some(("q.sql".into(), 9)));
        assert_eq!(at(12), Some(("q.sql".into(), 10)));
        assert_eq!(at(99), None);
        assert_eq!(hunk_counts("@@ -0,0 +1 @@\n"), Some((0, 1)));
        assert_eq!(hunk_counts("@@@ -1,2 -1,2 +1,3 @@@\n"), None);

        // A conflicted file's diff has a marker column per side.
        let combined = [
            "diff --cc file",
            "--- a/file",
            "+++ b/file",
            "@@@ -1,3 -1,3 +1,7 @@@",
            "  kept",
            "++<<<<<<< HEAD",
            " +ours",
            "+ theirs",
            "--gone",
            "diff --cc next",
            "",
        ]
        .join("\n");
        assert_eq!(
            classify(&combined),
            [
                Meta, Meta, Meta, Hunk, Context, Added, Added, Added, Removed, Meta
            ]
        );
    }
}
