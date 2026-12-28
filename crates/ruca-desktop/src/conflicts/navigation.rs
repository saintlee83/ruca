//! Each conflict banner navigates markers in its own file. A first Next
//! reveals the first marker and a first Previous wraps to the last one.
use super::{Region, Ui, WIDTH, controls, egui, split, theme};
use crate::icons::Icon;
use std::ops::Range;

#[cfg(test)]
mod tests;

fn next(current: Option<usize>, count: usize, previous: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let selected = current.filter(|i| *i < count);
    Some(match (selected, previous) {
        (Some(0) | None, true) => count - 1,
        (Some(i), true) => i - 1,
        (None, false) => 0,
        (Some(i), false) => (i + 1) % count,
    })
}

/// The first value controls the current highlight. Only the second one
/// scrolls, even if the requested marker is the one already selected.
pub(super) fn buttons(ui: &mut Ui, id: egui::Id, count: usize) -> (Option<usize>, Option<usize>) {
    if count == 0 {
        ui.data_mut(|d| d.remove::<usize>(id));
        return (None, None);
    }
    let current = ui.data(|d| d.get_temp::<usize>(id)).filter(|i| *i < count);
    ui.label(format!("{} / {}", current.unwrap_or(0) + 1, count));
    let mut jump = None;
    for (icon, label, previous) in [
        (Icon::ChevronUp, "Previous conflict", true),
        (Icon::ChevronDown, "Next conflict", false),
    ] {
        if controls::small_icon_button(ui, icon, label).clicked() {
            jump = next(current, count, previous);
        }
    }
    if let Some(index) = jump {
        ui.data_mut(|d| d.insert_temp(id, index));
        ui.ctx().request_repaint();
    }
    (jump.or(current), jump)
}

pub(crate) fn editor_navigation(ui: &mut Ui, editor: egui::Id, text: &str) -> Option<Range<usize>> {
    let id = editor.with("editor-conflicts");
    if !text.contains("<<<<<<<") {
        ui.data_mut(|d| d.remove::<usize>(id));
        return None;
    }
    let blocks = split(text, WIDTH).found;
    if blocks.is_empty() {
        ui.data_mut(|d| d.remove::<usize>(id));
        return None;
    }
    let p = theme::palette(ui.ctx());
    let jump = ui
        .horizontal_wrapped(|ui| {
            ui.colored_label(p.destructive, "Unresolved conflict");
            buttons(ui, id, blocks.len()).1
        })
        .inner?;
    marker_line(text, &blocks[jump])
}

/// The line that begins a conflict, without its end.
pub(crate) fn marker_line(text: &str, conflict: &Region) -> Option<Range<usize>> {
    let start = crate::find::line_start(text, conflict.start + 1);
    let marker = text[start..].lines().next()?;
    Some(start..start + marker.len())
}
