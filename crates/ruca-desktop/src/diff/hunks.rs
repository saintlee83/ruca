//! The hunks of one edit in a small view of their own, as the chat's edit cards show them.
use super::{Laid, Line, classify, ink, laid_as, tint};
use crate::theme::Palette;
use eframe::egui::{self, Rect, Shape, Ui, vec2};

/// Orca's `max-h-72`.
const HEIGHT: f32 = 288.0;

pub(crate) struct Hunks {
    patch: String,
    /// Its extension says which language the lines are in.
    path: String,
    text: String,
    lines: Vec<Line>,
    galley: Option<Laid>,
}

impl Hunks {
    /// `patch` has no file headers. A hunk at line 0 on both sides has no known place, so it
    /// shows as a gap after the one before it rather than under a made-up line number.
    pub(crate) fn new(patch: &str, path: &str) -> Self {
        let mut text = String::new();
        let mut lines = vec![];
        for (line, kind) in patch.split_inclusive('\n').zip(classify(patch)) {
            let unplaced =
                kind == Line::Hunk && line.starts_with("@@ -0,") && line.contains(" +0,");
            let line = match unplaced {
                true if lines.is_empty() => continue,
                true => "⋯\n",
                false => line,
            };
            text.push_str(line);
            lines.push(kind);
        }
        // The last line's end would draw as a blank row.
        if text.ends_with('\n') {
            text.pop();
        }
        Self {
            patch: patch.to_owned(),
            path: path.to_owned(),
            text,
            lines,
            galley: None,
        }
    }

    pub(crate) fn matches_patch(&self, patch: &str) -> bool {
        self.patch == patch
    }

    /// Wraps its lines to the width there is, and scrolls past its height.
    pub(crate) fn show(&mut self, ui: &mut Ui, p: Palette) {
        egui::ScrollArea::vertical()
            .max_height(HEIGHT)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let width = (ui.available_width() - 16.0).max(80.0);
                let (text, lines, path) = (&self.text, &self.lines, &self.path);
                let galley = laid_as(&mut self.galley, ui, p, width, |font| {
                    ink::job(ui, &p, text, lines, path, font)
                });
                let tints = ui.painter().add(Shape::Noop);
                let origin = ui
                    .horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.add(egui::Label::new(galley.clone()).selectable(true))
                            .rect
                            .min
                    })
                    .inner;
                let clip = ui.clip_rect();
                let mut shapes = vec![];
                let mut index = 0;
                for placed in &galley.rows {
                    let top = origin.y + placed.pos.y;
                    let band = Rect::from_min_size(
                        egui::pos2(clip.left(), top),
                        vec2(clip.width(), placed.row.size.y),
                    );
                    if let Some(tint) = tint(self.lines.get(index), &p)
                        && band.intersects(clip)
                    {
                        shapes.push(Shape::rect_filled(band, 0, tint));
                    }
                    index += usize::from(placed.row.ends_with_newline);
                }
                ui.painter().set(tints, Shape::Vec(shapes));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hunk_without_a_place_is_a_gap_and_others_keep_their_line_numbers() {
        let hunks = Hunks::new("@@ -0,1 +0,1 @@\n-a\n+b\n@@ -0,1 +0,0 @@\n--- c\n", "a.rs");
        assert_eq!(hunks.text, "-a\n+b\n⋯\n--- c");
        use Line::{Added, Hunk, Removed};
        assert_eq!(hunks.lines, [Removed, Added, Hunk, Removed]);
        let placed = "@@ -7,1 +7,1 @@\n-a\n+b";
        assert_eq!(Hunks::new(placed, "a.rs").text, placed);
        let new = "@@ -0,0 +1,1 @@\n+b";
        assert_eq!(Hunks::new(new, "a.rs").text, new);
    }
}
