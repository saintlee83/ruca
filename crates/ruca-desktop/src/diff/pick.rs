//! Pick one line of a single-file patch, as a GitHub review comment addresses it:
//! a deleted line by its old number, every other line of a hunk by its new number.
use super::{DiffView, Line, ranges::Surface};
use eframe::egui::Ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Position {
    pub line: u32,
    pub left: bool,
}

impl Position {
    pub fn name(self, path: &str) -> String {
        let deleted = if self.left { " (deleted line)" } else { "" };
        format!("{path}:{}{deleted}", self.line)
    }
}

#[derive(Default)]
pub(super) struct Picker {
    path: String,
    positions: Vec<Option<Position>>,
}

fn positions(text: &str, kinds: &[Line]) -> Vec<Option<Position>> {
    // The next old and new line numbers, unknown outside an ordinary hunk.
    let mut next = None;
    text.lines()
        .zip(kinds)
        .map(|(line, kind)| {
            let (old, new) = match kind {
                Line::Hunk => {
                    let start = |range: &str, sign| {
                        let range = range.strip_prefix(sign)?;
                        range.split(',').next()?.parse::<u32>().ok()
                    };
                    let mut ranges = line.strip_prefix("@@ ").unwrap_or_default().split(' ');
                    next = ranges
                        .next()
                        .and_then(|range| start(range, '-'))
                        .zip(ranges.next().and_then(|range| start(range, '+')));
                    return None;
                }
                Line::Meta => return None,
                _ => next.as_mut()?,
            };
            let left = *kind == Line::Removed;
            let line = if left { *old } else { *new };
            if *kind != Line::Added {
                *old = old.saturating_add(1);
            }
            if !left {
                *new = new.saturating_add(1);
            }
            Some(Position { line, left })
        })
        .collect()
}

impl DiffView {
    /// Offers a comment on each line of this patch of `path`. The choice is left in `picked`.
    pub(crate) fn commentable(mut self, path: &str) -> Self {
        self.picker = Some(Picker {
            path: path.to_owned(),
            positions: positions(&self.text, &self.lines),
        });
        self
    }
}

impl Picker {
    pub fn show(&self, ui: &Ui, surface: &Surface) -> Option<Position> {
        let mut picked = None;
        for band in surface.lines() {
            let Some((at, position)) = band
                .index
                .and_then(|at| Some((at, (*self.positions.get(at)?)?)))
            else {
                continue;
            };
            let label = format!("Comment on {}", position.name(&self.path));
            let response = surface.add_button(ui, band, ("comment-on-line", at), label);
            if response.on_hover_text("Add a review comment").clicked() {
                picked = Some(position);
            }
        }
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::classify;

    #[test]
    fn only_hunk_lines_have_a_side_and_the_number_counted_on_it() {
        let patch = "@@ -10,3 +20,3 @@ fn main() {\n same\n-gone\n+here\n last\n\\ No newline at end of file\n@@ -40 +50,0 @@\n-tail\n@@ -0,0 +60 @@\n+new\n";
        let at = |line, left| Some(Position { line, left });
        assert_eq!(
            positions(patch, &classify(patch)),
            [
                None,
                at(20, false),
                at(11, true),
                at(21, false),
                at(22, false),
                None,
                None,
                at(40, true),
                None,
                at(60, false),
            ]
        );
        let combined = "@@@ -1 -1 +1 @@@\n++both\n";
        assert_eq!(positions(combined, &classify(combined)), [None, None]);
    }
}
