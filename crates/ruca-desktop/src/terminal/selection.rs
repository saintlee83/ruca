//! What is selected in a pane, which may reach past the rows on the screen.
use super::{CellPos, Place, Terminal, cells, pictures, theme};
use eframe::egui::{self, Pos2, Rect, Ui, Vec2};
use std::time::Duration;

/// How often a drag above or below the text scrolls, in seconds.
const SCROLL_EVERY: f64 = 0.05;

/// Where a selection starts. It outlives the drag: a click with Shift goes on from there.
pub(super) struct Drag {
    /// The cell where the button went down, or all of the word or line that a double or triple
    /// click took.
    pub(super) from: (Place, Place),
    /// When it last scrolled the pane.
    scrolled: f64,
}

impl Terminal {
    /// The row at the top of the pane, counted from the first one printed.
    pub(super) fn view_top(&self) -> usize {
        self.session
            .with_screen(|s| s.scrolled_rows() - s.scrollback())
    }

    /// The text of the selection, when there is one.
    pub fn selected_text(&self) -> Option<String> {
        self.text_since(0).map(pictures::without_places)
    }

    /// What a copy of the selection takes: with Orca's Trim indentation on copy, without the
    /// margin that all its lines share.
    pub(crate) fn copied_text(&self, ctx: &egui::Context) -> Option<String> {
        let text = self.selected_text()?;
        let trim = theme::terminal_prefs(ctx).feel.trim_copy;
        Some(if trim { without_margin(&text) } else { text })
    }

    /// The text of the selection from the row `line` on.
    pub(super) fn text_since(&self, line: usize) -> Option<String> {
        let (from, to) = self.selection?;
        Some(
            self.session
                .with_screen(|s| s.contents_between_lines(from.max((line, 0)), (to.0, to.1 + 1))),
        )
    }

    /// `terminal.selectAll`: everything the pane keeps, as in xterm.js.
    pub fn select_all(&mut self) {
        self.selection = Some(self.session.with_screen(|s| {
            let (rows, cols) = s.size();
            let top = s.scrolled_rows();
            let last = top + usize::from(rows.get()) - 1;
            ((top - s.scrollback_len(), 0), (last, cols.get() - 1))
        }));
    }

    /// The selected cells on the screen.
    pub(super) fn visible_selection(&self) -> Option<(CellPos, CellPos)> {
        let (from, to) = self.selection?;
        let (rows, cols) = self.session.with_screen(|s| s.size());
        let first = self.view_top();
        let last = first + usize::from(rows.get()) - 1;
        if to.0 < first || from.0 > last {
            return None;
        }
        let cell = |(row, col): Place| ((row - first) as u16, col);
        Some((
            cell(from.max((first, 0))),
            cell(to.min((last, cols.get() - 1))),
        ))
    }

    /// Selects a word or a line, for a later click with Shift to go on from.
    pub(super) fn select_from_click(&mut self, from: Place, to: Place) {
        self.selection = Some((from, to));
        self.drag = Some(Drag {
            from: (from, to),
            scrolled: 0.0,
        });
    }

    /// Selects from where the button went down to the pointer. Above and below the text the pane
    /// scrolls, faster with the distance, as in xterm.js. A click only sets the start, or with
    /// one set before selects up to it.
    pub(super) fn drag_selection(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        area: Rect,
        cell: Vec2,
        (rows, cols): CellPos,
    ) {
        let place = |top: usize, point: Pos2| {
            let row = ((point.y - area.top()) / cell.y) as u16;
            let col = ((point.x - area.left()) / cell.x) as u16;
            (top + usize::from(row.min(rows - 1)), col.min(cols - 1))
        };
        let now = ui.input(|i| i.time);
        let pointer = response.interact_pointer_pos();
        let start = if response.clicked() {
            pointer
        } else {
            ui.input(|i| i.pointer.press_origin())
        };
        if self.drag.is_none()
            && (response.clicked() || response.drag_started())
            && let Some(start) = start
        {
            let from = place(self.view_top(), start);
            self.drag = Some(Drag {
                from: (from, from),
                scrolled: now,
            });
            if response.clicked() {
                return;
            }
        }
        let (Some(drag), Some(point)) = (&mut self.drag, pointer) else {
            return;
        };
        let from = drag.from;
        let past = point.y - point.y.clamp(area.top(), area.bottom());
        if past != 0.0 {
            if now - drag.scrolled >= SCROLL_EVERY {
                drag.scrolled = now;
                let lines = 1.0 + (past.abs().min(50.0) / 50.0 * 14.0).round();
                self.session.scroll((-past.signum() * lines) as isize);
            }
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(SCROLL_EVERY));
        }
        let mut to = place(self.view_top(), point);
        if past != 0.0 {
            to.1 = if past < 0.0 { 0 } else { cols - 1 };
        }
        let (first, last) = (from.0.min(to), from.1.max(to));
        self.selection = Some(self.session.with_screen(|s| cells::drag(s, first, last)));
    }
}

/// The lines without the spaces they all start with; a blank line counts for nothing.
fn without_margin(text: &str) -> String {
    let margin = text
        .split('\n')
        .map(|line| (line.len() - line.trim_start_matches(' ').len(), line.len()))
        .filter(|(spaces, whole)| spaces < whole)
        .map(|(spaces, _)| spaces)
        .min()
        .unwrap_or(0);
    let lines = text.split('\n').map(|line| line.get(margin..));
    lines
        .map(Option::unwrap_or_default)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_loses_only_the_margin_all_its_lines_share() {
        for (text, trimmed) in [
            ("    if a {\n      b\n\n    }", "if a {\n  b\n\n}"),
            ("  한글\n   \n    x", "한글\n \n  x"),
            ("  one", "one"),
            // From the middle of a line on, or with a line at the edge, there is no margin.
            ("one\n  two", "one\n  two"),
            ("  \n    ", "  \n    "),
            ("", ""),
        ] {
            assert_eq!(without_margin(text), trimmed, "{text:?}");
        }
    }
}
