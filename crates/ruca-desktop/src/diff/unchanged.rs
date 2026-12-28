//! Orca's hidden unchanged lines, with its editor's measures: three lines stay around a
//! change, a stretch shorter than three is not worth hiding, and a step shows twenty more.
use super::{DiffView, Line, theme};
use crate::icons::Icon;
use eframe::egui::{Context, Id, Rect, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2};
use std::ops::Range;

const CONTEXT: usize = 3;
const MINIMUM: usize = 3;
const STEP: usize = 20;
/// shortcut: opening a whole stretch lays out at most this many lines, and a second click
/// goes on; lift it once a diff lays out only the lines in view.
const MOST: usize = 2_000;
/// A file tab shows a whole file up to the size a patch always had here.
const WHOLE: usize = 256 * 1024;

const COLLAPSE: &str = "diff-collapse-unchanged";

pub(super) fn set(ctx: &Context, on: bool) {
    ctx.data_mut(|data| data.insert_temp(Id::new(COLLAPSE), on));
}

/// A folded stretch, by the row it is shown on and the lines of the patch it hides.
pub(crate) struct Fold {
    pub at: usize,
    pub raw: Range<usize>,
    pub label: String,
}

/// The rows folded away, as runs. `anchors` marks the changed rows and `quiet` the
/// unchanged ones; `opened` tells whether a row was opened.
pub(crate) fn runs(
    len: usize,
    anchor: impl Fn(usize) -> bool,
    quiet: impl Fn(usize) -> bool,
    opened: impl Fn(usize) -> bool,
) -> Vec<Range<usize>> {
    let mut hidden: Vec<bool> = (0..len).map(|at| quiet(at) && !opened(at)).collect();
    let mut near = |order: &mut dyn Iterator<Item = usize>| {
        let mut left = 0;
        for at in order {
            if anchor(at) {
                left = CONTEXT;
            } else if !quiet(at) {
                left = 0;
            } else if left > 0 {
                hidden[at] = false;
                left -= 1;
            }
        }
    };
    near(&mut (0..len));
    near(&mut (0..len).rev());
    let mut runs = vec![];
    let mut at = 0;
    while at < len {
        let start = at;
        while at < len && hidden[at] {
            at += 1;
        }
        if at - start >= MINIMUM {
            runs.push(start..at);
        }
        at = at.max(start + 1);
    }
    runs
}

pub(crate) fn label(count: usize, first: Option<u32>) -> String {
    match first {
        Some(first) => format!(
            "{count} hidden lines · {first}–{}\n",
            first as usize + count - 1
        ),
        None => format!("{count} hidden lines\n"),
    }
}

impl DiffView {
    /// Diffs of several files always fold; a file's own follows the setting while it is small.
    pub(super) fn sync_unchanged(&mut self, ctx: &Context) {
        let on = ctx
            .data(|data| data.get_temp(Id::new(COLLAPSE)))
            .unwrap_or(false);
        let collapse = !self.file_tab || on || self.text.len() > WHOLE;
        if self.collapse != collapse {
            self.collapse = collapse;
            self.invalidate_layout();
        }
    }

    /// Shows the unchanged lines around one of them that is hidden. Reports whether it was.
    pub(super) fn uncover(&mut self, line: usize) -> bool {
        let folds = self.shown.iter().flat_map(|shown| &shown.folds);
        let hidden = folds.map(|fold| &fold.raw).find(|raw| raw.contains(&line));
        let Some(Range { start, end }) = hidden.cloned() else {
            return false;
        };
        let from = line.saturating_sub(MOST / 2).max(start);
        self.open_lines(from..end.min(from + MOST));
        true
    }

    pub(super) fn open_lines(&mut self, lines: Range<usize>) {
        self.opened.push(lines);
        self.comments.reset();
        self.invalidate_layout();
    }
}

/// The controls over a folded stretch: its row opens it, the arrows a step of it. Returns the
/// lines to show.
pub(crate) fn draw(ui: &Ui, band: Rect, fold: &Fold) -> Option<Range<usize>> {
    let p = theme::palette(ui.ctx());
    let id = ui.id().with(("hidden-lines", fold.raw.start));
    let Range { start, end } = fold.raw.clone();
    let label = fold.label.trim_end();
    let hit = |rect, id, verb: &str| {
        let hit = ui.interact(rect, id, Sense::click());
        hit.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, format!("{verb}, {label}"))
        });
        hit.on_hover_text(verb)
    };
    let row = hit(band, id, "Show unchanged region");
    if row.hovered() || row.has_focus() {
        ui.painter()
            .rect_filled(band, 0, p.link.gamma_multiply(0.13));
    }
    let mut lines = row.clicked().then(|| start..end.min(start + MOST));
    if end - start > STEP {
        let steps = [
            (Icon::ArrowUp, "Show more below", end - STEP..end),
            (Icon::ArrowDown, "Show more above", start..start + STEP),
        ];
        for (n, (icon, verb, step)) in steps.into_iter().enumerate() {
            let spot = Rect::from_min_size(
                pos2(band.right() - 32.0 - 22.0 * n as f32, band.top()),
                vec2(22.0, band.height()),
            );
            let button = hit(spot, id.with(verb), verb);
            let ink = if button.hovered() || button.has_focus() {
                p.foreground
            } else {
                p.muted_foreground
            };
            let square = Rect::from_center_size(spot.center(), vec2(12.0, 12.0));
            crate::icons::paint(ui.painter(), square, icon, ink);
            if button.clicked() {
                lines = Some(step);
            }
        }
    }
    lines
}

/// The line number a hunk starts at on its new side; a combined diff's is left out.
pub(super) fn new_start(kind: Line, line: &str) -> Option<u32> {
    let range = line.strip_prefix("@@ ").filter(|_| kind == Line::Hunk)?;
    let range = range.split(' ').nth(1)?.strip_prefix('+')?;
    range.split(',').next()?.parse().ok()
}

#[cfg(test)]
mod tests;
