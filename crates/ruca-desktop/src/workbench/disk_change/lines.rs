//! Align the two in-memory buffers without writing the draft to a temporary
//! file. Only the visible rows are laid out, even for a large generated file.
use crate::diff::alignment::{key, matches};
use crate::{egui, theme};

pub(in crate::workbench) struct Lines {
    // One-based line numbers. A zero pads the shorter side of a change.
    rows: Vec<[u32; 2]>,
    offsets: [Vec<usize>; 2],
    reveal: Option<usize>,
    show_whitespace: bool,
}

fn offsets(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

fn line<'a>(text: &'a str, offsets: &[usize], i: usize) -> &'a str {
    &text[offsets[i]..offsets.get(i + 1).map_or(text.len(), |end| end - 1)]
}

impl Lines {
    pub(in crate::workbench) fn new(disk: &str, draft: &str) -> Self {
        // External disk changes include every difference, independent of Git preferences.
        Self::comparing(disk, draft, true)
    }

    pub(in crate::workbench) fn comparing(disk: &str, draft: &str, show_whitespace: bool) -> Self {
        let offsets = [offsets(disk), offsets(draft)];
        let [a, b] = offsets.each_ref().map(Vec::len);
        let left_key = |i| key(line(disk, &offsets[0], i), show_whitespace);
        let right_key = |i| key(line(draft, &offsets[1], i), show_whitespace);
        let equal = |i, j| left_key(i) == right_key(j);
        let mut first = 0;
        while first < a.min(b) && equal(first, first) {
            first += 1;
        }
        let mut last = 0;
        while last < a.min(b) - first && equal(a - last - 1, b - last - 1) {
            last += 1;
        }
        let (end_a, end_b) = (a - last, b - last);
        let anchors = if (end_a - first).max(end_b - first) <= 100_000 {
            let left: Vec<_> = (first..end_a).map(left_key).collect();
            let right: Vec<_> = (first..end_b).map(right_key).collect();
            matches(&left, &right)
        } else {
            Vec::new()
        };
        let mut rows = Vec::with_capacity(a.max(b));
        rows.extend((1..=first as u32).map(|i| [i, i]));
        let (mut i, mut j) = (first, first);
        for (old, new) in anchors
            .into_iter()
            .map(|(i, j)| (i + first, j + first))
            .chain([(end_a, end_b)])
        {
            while i < old || j < new {
                let mut row = [0; 2];
                if i < old {
                    i += 1;
                    row[0] = i as u32;
                }
                if j < new {
                    j += 1;
                    row[1] = j as u32;
                }
                rows.push(row);
            }
            if old < end_a {
                i += 1;
                j += 1;
                rows.push([i as u32, j as u32]);
            }
        }
        rows.extend((1..=last).map(|n| [(end_a + n) as u32, (end_b + n) as u32]));
        Self {
            rows,
            offsets,
            show_whitespace,
            reveal: Some(if a == b && first == a {
                0
            } else {
                first.saturating_sub(3)
            }),
        }
    }

    fn text<'a>(&self, buffers: [&'a str; 2], row: [u32; 2]) -> [Option<&'a str>; 2] {
        std::array::from_fn(|side| {
            row[side]
                .checked_sub(1)
                .map(|i| line(buffers[side], &self.offsets[side], i as usize))
        })
    }

    pub(in crate::workbench) fn aligned<'a>(
        &'a self,
        old: &'a str,
        new: &'a str,
    ) -> impl Iterator<Item = ([u32; 2], bool)> + 'a {
        self.rows.iter().copied().map(move |row| {
            let [left, right] = self
                .text([old, new], row)
                .map(|s| s.map(|s| key(s, self.show_whitespace)));
            (row, left != right)
        })
    }

    pub(in crate::workbench) fn exact(&self, old: &str, new: &str, row: [u32; 2]) -> bool {
        let [left, right] = self.text([old, new], row);
        left == right
    }

    pub(in crate::workbench) fn original<'a>(&self, old: &'a str, number: u32) -> &'a str {
        line(old, &self.offsets[0], number as usize - 1)
    }

    /// The byte of the text there is now after so many of its lines, if there is another one.
    pub(in crate::workbench) fn after(&self, lines: usize) -> Option<usize> {
        self.offsets[1].get(lines).copied()
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, disk: &str, draft: &str) {
        let p = theme::palette(ui.ctx());
        let font = crate::editor_text::diff_font(ui.ctx());
        let line = crate::editor_text::Line::of(ui.ctx(), &font);
        let row_height = line.height.ceil() + 5.0;
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
        if let Some(first) = self.reveal.take() {
            area = area.vertical_scroll_offset(first as f32 * row_height);
        }
        area.show_rows(ui, row_height, self.rows.len(), |ui, visible| {
            let width = (ui.available_width() * 0.5).floor();
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.columns(2, |columns| {
                for (side, column) in columns.iter_mut().enumerate() {
                    let color = [p.git_deleted, p.git_added][side];
                    egui::ScrollArea::horizontal()
                        .id_salt(("compare", side))
                        .auto_shrink([false, true])
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .show(column, |ui| {
                            for &row in &self.rows[visible.clone()] {
                                let lines = self.text([disk, draft], row);
                                let changed = lines[0] != lines[1];
                                let y = ui.cursor().top();
                                if changed && lines[side].is_some() {
                                    let rect = egui::Rect::from_x_y_ranges(
                                        ui.clip_rect().x_range(),
                                        y..=y + row_height,
                                    );
                                    ui.painter()
                                        .rect_filled(rect, 0, color.gamma_multiply(0.13));
                                }
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, row_height),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        // Empty cells must reserve the same height as
                                        // the line across from them.
                                        ui.set_min_height(row_height);
                                        if let Some(text) = lines[side] {
                                            let sign =
                                                if changed { ["−", "+"][side] } else { " " };
                                            let number = format!("{:>4} {sign} ", row[side]);
                                            ui.label(
                                                egui::RichText::new(number)
                                                    .font(font.clone())
                                                    .color(p.muted_foreground),
                                            );
                                            let ink = if changed { color } else { p.foreground };
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(text)
                                                        .font(font.clone())
                                                        .color(ink),
                                                )
                                                .extend()
                                                .selectable(true),
                                            );
                                        }
                                    },
                                );
                            }
                        });
                }
            });
            let rect = ui.max_rect();
            ui.painter()
                .vline(rect.left() + width, rect.y_range(), p.hairline());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_preferences_never_hide_a_whitespace_conflict_with_the_disk() {
        let (disk, draft) = ("  항목\t\n", "항목 \n");
        let conflict = Lines::new(disk, draft);
        assert_eq!(conflict.aligned(disk, draft).next(), Some(([1, 1], true)));
        let git = Lines::comparing(disk, draft, false);
        assert_eq!(git.aligned(disk, draft).next(), Some(([1, 1], false)));
        assert_eq!(
            git.text([disk, draft], [1, 1]),
            [Some("  항목\t"), Some("항목 ")]
        );
        assert!(!git.exact(disk, draft, [1, 1]));
    }

    #[test]
    fn inserted_and_removed_lines_leave_shared_context_aligned() {
        let disk = "first\nremoved\ncommon\n원본\nend";
        let draft = "first\ncommon\n수정\nadded\nend\n";
        let lines = Lines::new(disk, draft);
        assert_eq!(
            lines.rows,
            [[1, 1], [2, 0], [3, 2], [4, 3], [0, 4], [5, 5], [0, 6]]
        );
        assert_eq!(lines.text([disk, draft], [0, 6]), [None, Some("")]);
        assert_eq!(
            lines.text([disk, draft], [4, 3]),
            [Some("원본"), Some("수정")]
        );
    }

    #[test]
    fn repeated_or_large_changes_still_show_every_line_on_each_side() {
        for (disk, draft) in [
            ("".to_owned(), "a\n".to_owned()),
            ("a\nb\na\nb".to_owned(), "b\na\nb\na".to_owned()),
            ("a\n".repeat(10_000), "b\n".repeat(10_000)),
            ("x\n".repeat(100_001), "y".to_owned()),
        ] {
            let lines = Lines::new(&disk, &draft);
            for (side, expected) in [&disk, &draft].into_iter().enumerate() {
                let actual = lines
                    .rows
                    .iter()
                    .filter_map(|row| lines.text([&disk, &draft], *row)[side]);
                assert!(actual.eq(expected.split('\n')));
            }
        }
    }
}
