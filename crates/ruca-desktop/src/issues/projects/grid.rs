//! The table of a view. As in Orca, folded groups and a sort from a header last until another
//! view is shown, and widths and hidden columns are kept on this device. None of it changes the
//! project on GitHub.

use super::{
    cells::{Cells, Place},
    data::{Field, Order},
    render::{HEIGHT, Look, cell},
    roadmap::{fold, part},
};
use crate::{
    controls,
    icons::{self, Icon},
    theme,
};
use eframe::egui::{self, Key, Rangef, Rect, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
};

const WIDTHS: RangeInclusive<f32> = 60.0..=1200.0;
/// The room at the right of the header for the menu of the columns.
const MENU: f32 = 30.0;
/// Half of the part of a header that resizes its column.
const EDGE: f32 = 5.0;

/// The columns of one view as the user left them, by field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Columns {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    widths: BTreeMap<String, u16>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    hidden: BTreeSet<String>,
}

/// By the project and the view.
// shortcut: a view that is gone from GitHub keeps its entry, prune once there are many.
pub(crate) type Layouts = BTreeMap<String, Columns>;

#[derive(Default)]
pub(super) struct State {
    folded: BTreeSet<String>,
    sort: Order,
}

impl State {
    /// Orca's turn of a header: up, down, then the order of the view on GitHub.
    fn turn(&mut self, key: &str) {
        self.sort = match self.sort.take() {
            Some((at, false)) if at == key => Some((at, true)),
            Some((at, true)) if at == key => None,
            _ => Some((key.to_owned(), false)),
        };
    }
}

impl Columns {
    fn width(&self, field: &Field) -> f32 {
        let usual = match field.data_type.as_str() {
            "TITLE" => 312.0,
            "ITEM_TYPE" | "NUMBER" => 104.0,
            "DATE" | "SUB_ISSUES_PROGRESS" => 132.0,
            "REPOSITORY" | "TEXT" => 210.0,
            _ => 166.0,
        };
        let chosen = self.widths.get(field.key()).map(|width| f32::from(*width));
        chosen.map_or(usual, |width| width.clamp(*WIDTHS.start(), *WIDTHS.end()))
    }

    fn shows(&self, field: &Field) -> bool {
        // The title is what the row is known by and opens it.
        field.is_title() || !self.hidden.contains(field.key())
    }
}

enum Line {
    Group(usize),
    Item(usize),
}

pub(super) fn show(
    ui: &mut Ui,
    place: Place<'_>,
    view: &str,
    state: &mut State,
    layouts: &mut Layouts,
    cells: &mut Cells,
) -> Option<usize> {
    let table = place.table;
    let project = table.project_id.clone();
    let view = format!("{}:{view}", project.unwrap_or_else(|| place.project.key()));
    let kept = layouts.get(&view).cloned().unwrap_or_default();
    let mut columns = kept.clone();
    let mut fields = (table.columns.iter())
        .filter(|field| columns.shows(field))
        .collect::<Vec<_>>();
    let title = fields.remove(fields.iter().position(|field| field.is_title())?);

    let mut lines = Vec::new();
    for (at, rows) in table.ordered(&state.sort).iter().enumerate() {
        let group = table.groups.get(at);
        lines.extend(group.map(|_| Line::Group(at)));
        if group.is_none_or(|group| !state.folded.contains(&group.id)) {
            lines.extend(rows.iter().copied().map(Line::Item));
        }
    }
    // The Tab key and a screen reader get to every item, and to the cells of those near by.
    let all = controls::all_needed(ui.ctx());
    let today = jiff::Zoned::now().date();
    let p = theme::palette(ui.ctx());
    let mut chosen = None;
    let mut turned = None;
    let mut toggled = false;
    egui::ScrollArea::both()
        .id_salt("project-rows")
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, port| {
            let origin = ui.max_rect().min;
            // It leaves room for the others, and for what the keyboard brings into view.
            let names = columns.width(title).min(port.width() * 0.5);
            let mut end = origin.x + names;
            let spans = fields.iter().map(|field| {
                let from = end;
                end += columns.width(field);
                (*field, Rangef::new(from, end))
            });
            let spans = spans.collect::<Vec<_>>();
            let size = vec2(end - origin.x + MENU, HEIGHT * (lines.len() + 1) as f32);
            ui.set_min_size(size);
            // The title stays at the left and the header at the top while the rest scrolls.
            let pane = Rect::from_min_size(origin + port.min.to_vec2(), port.size());
            let (left, top) = (pane.left() + names, pane.top() + HEIGHT);
            let head = pane.with_max_y(top);
            let below = pane.with_min_y(top);
            let body = below.with_min_x(left);
            let seen = |span: &Rangef| all || span.max > left && span.min < pane.right();

            ui.painter().rect_filled(head, 0, p.card);
            controls::hairline_below(ui, head);
            let order = state.sort.as_ref().or(table.order.as_ref());
            let first = (title, Rangef::new(pane.left(), left), head);
            let rest = head.with_min_x(left).with_max_x(pane.right() - MENU);
            let others = spans.iter().filter(|(_, span)| seen(span));
            for (field, span, clip) in
                std::iter::once(first).chain(others.map(|(field, span)| (*field, *span, rest)))
            {
                let rect = Rect::from_x_y_ranges(span, head.y_range());
                let ui = part(ui, ("head", field.key()), rect, clip);
                let sorted = order.filter(|(key, _)| key == field.key());
                if heading(&ui, rect, &field.name, sorted.map(|(_, down)| *down)) {
                    turned = Some(field.key());
                }
                if let Some(width) = edge(&ui, rect, &field.name) {
                    let width = width.clamp(*WIDTHS.start(), *WIDTHS.end());
                    let key = field.key().to_owned();
                    columns.widths.insert(key, width.round() as u16);
                }
            }
            let corner = head.with_min_x(pane.right() - MENU);
            let mut corner = part(ui, "columns", corner, head);
            toggled = menu(&mut corner, &table.columns, &mut columns);

            let shown = (port.top() / HEIGHT) as usize..(port.bottom() / HEIGHT).ceil() as usize;
            let near = shown.start.saturating_sub(1)..shown.end + 1;
            for (at, line) in lines.iter().enumerate() {
                let near = near.contains(&at);
                if !near && !all {
                    continue;
                }
                let y = origin.y + HEIGHT * (at + 1) as f32;
                let band = Rect::from_x_y_ranges(pane.x_range(), y..=y + HEIGHT);
                let index = match *line {
                    Line::Group(at) => {
                        if fold(ui, band, below, &table.groups[at], today, &mut state.folded) {
                            // Its editor would not see that the focus goes.
                            cells.leave(ui.ctx(), place.path);
                        }
                        continue;
                    }
                    Line::Item(index) => index,
                };
                let row = &table.rows[index];
                let name = band.with_max_x(left);
                let mut line = part(ui, ("title", &row.id), name, name.intersect(below));
                let look = if row.restricted() {
                    Look::Value
                } else {
                    Look::Title
                };
                let text = row.title();
                if cell(&mut line, names, &text, &text, look).clicked() {
                    chosen = Some(index);
                }
                for (field, span) in spans.iter().filter(|(_, span)| near && seen(span)) {
                    let rect = Rect::from_x_y_ranges(*span, band.y_range());
                    let mut ui = part(ui, ("cell", &row.id, field.key()), rect, body);
                    if row.restricted() || field.property().is_none() {
                        let text = row.cell(field);
                        cell(&mut ui, span.span(), &text, &text, Look::Value);
                    } else {
                        cells.show(&mut ui, place, row, field, span.span());
                    }
                }
            }
            let painter = ui.painter().with_clip_rect(pane.intersect(ui.clip_rect()));
            painter.vline(left, pane.y_range(), p.hairline());
        });
    if let Some(key) = turned {
        state.turn(key);
    }
    if turned.is_some() || toggled {
        cells.leave(ui.ctx(), place.path);
        ui.ctx().request_repaint();
    }
    if columns != kept {
        // What is sorted by must be in sight.
        let hidden = |(key, _): &mut (String, bool)| columns.hidden.contains(key);
        state.sort.take_if(hidden);
        if columns == Columns::default() {
            layouts.remove(&view);
        } else {
            layouts.insert(view, columns);
        }
        ui.ctx().request_repaint();
    }
    chosen
}

/// The name of a column, which sorts by it. `sorted` tells whether it does already, and down.
fn heading(ui: &Ui, rect: Rect, name: &str, sorted: Option<bool>) -> bool {
    let p = theme::palette(ui.ctx());
    let rect = rect.shrink2(vec2(EDGE, 0.0));
    let button = ui.interact(rect, ui.id().with("sort"), Sense::click());
    let label = match sorted {
        None => format!("Sort by {name}"),
        Some(false) => format!("Sort by {name}, ascending"),
        Some(true) => format!("Sort by {name}, descending"),
    };
    button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
    let hot = button.hovered() || button.has_focus();
    let ink = if hot || sorted.is_some() {
        p.foreground
    } else {
        p.muted_foreground
    };
    let icon = match sorted {
        Some(false) => Some(Icon::ArrowUp),
        Some(true) => Some(Icon::ArrowDown),
        None => hot.then_some(Icon::named("ArrowUpDown")),
    };
    let start = pos2(rect.left() + 4.0, rect.center().y);
    let room = rect.width() - if icon.is_some() { 22.0 } else { 8.0 };
    let used = controls::text(ui, start, room, name, theme::sans(11.0), ink);
    if let Some(icon) = icon {
        let center = start + vec2(used + 10.0, 0.0);
        let ink = if sorted.is_some() {
            ink
        } else {
            p.muted_foreground
        };
        let glyph = Rect::from_center_size(center, vec2(12.0, 12.0));
        icons::paint(ui.painter(), glyph, icon, ink);
    }
    button.on_hover_text(name).clicked()
}

/// The right edge of a header, which the pointer and the arrow keys move. Returns the width
/// that is asked for.
fn edge(ui: &Ui, rect: Rect, name: &str) -> Option<f32> {
    let line = pos2(rect.right(), rect.center().y);
    let gutter = Rect::from_center_size(line, vec2(EDGE * 2.0, rect.height()));
    let handle = ui
        .interact(gutter, ui.id().with("edge"), Sense::drag())
        .on_hover_and_drag_cursor(egui::CursorIcon::ResizeColumn);
    controls::gutter_handle(ui, &handle, gutter, false);
    let label = format!("Resize column {name}");
    let keys = [Key::ArrowLeft, Key::ArrowRight];
    let width = rect.width();
    let typed = controls::resize_key(ui.ctx(), &handle, &label, keys, width, [8.0, 40.0], WIDTHS);
    if typed.is_some() || !handle.dragged_by(egui::PointerButton::Primary) {
        return typed;
    }
    let pointer = handle.interact_pointer_pos()?.x;
    // The edge keeps its distance to the pointer.
    let grip = handle.id.with("grip");
    if handle.drag_started() {
        ui.data_mut(|d| d.insert_temp(grip, rect.right() - pointer));
    }
    let grip = ui.data(|d| d.get_temp::<f32>(grip)).unwrap_or_default();
    Some(pointer + grip - rect.left())
}

/// Orca's Configure columns. Returns whether a column was shown or hidden.
fn menu(ui: &mut Ui, fields: &[Field], columns: &mut Columns) -> bool {
    let p = theme::palette(ui.ctx());
    let rect = ui.max_rect().shrink(4.0);
    let button = ui.interact(rect, ui.id().with("menu"), Sense::click());
    let label = "Configure columns";
    button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    if button.hovered() || button.has_focus() {
        ui.painter().rect_filled(rect, 4, p.hover(p.card));
    }
    let glyph = Rect::from_center_size(rect.center(), vec2(14.0, 14.0));
    let icon = Icon::named("Columns3");
    icons::paint(ui.painter(), glyph, icon, p.muted_foreground);
    let button = button.on_hover_text(label);
    let mut toggled = false;
    egui::Popup::menu(&button)
        .width(224.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.weak("Columns");
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    for field in fields {
                        let mut on = columns.shows(field);
                        let choice = egui::Checkbox::new(&mut on, &field.name);
                        if ui.add_enabled(!field.is_title(), choice).changed() {
                            toggled = true;
                            if on {
                                columns.hidden.remove(field.key());
                            } else {
                                columns.hidden.insert(field.key().to_owned());
                            }
                        }
                    }
                });
        });
    toggled
}

#[cfg(test)]
mod tests;
