//! The board of a saved view. A card moves to another column by drag and drop or from
//! its menu, which saves the column's field as its cell in the table does.

use super::cells::{Cells, Place};
use super::data::{Row, Table};
use super::render::dot;
use crate::{controls, icons::Icon, theme};
use eframe::egui::{
    self, Color32, Frame, Popup, Rect, RichText, Sense, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use ruca_workspace::github::projects::FieldValue;

const HEIGHT: f32 = 78.0;

/// The ID of the project item being dragged.
struct Dragged(String);

/// The rows of each column. An item whose change is being saved is where it will go.
fn arrange(table: &Table, cells: &Cells) -> Vec<Vec<usize>> {
    let mut columns: Vec<_> = table.board.iter().map(|group| group.rows.clone()).collect();
    let Some(field) = &table.column else {
        return columns;
    };
    for (at, row) in table.rows.iter().enumerate() {
        let Some(write) = cells
            .saving(&row.id)
            .filter(|write| write.edit.field == field.id)
        else {
            continue;
        };
        let value = field
            .property()
            .and_then(|key| write.cell.as_ref()?[key].as_str());
        let id = value.unwrap_or_default();
        let Some(next) = table.board.iter().position(|group| group.id == id) else {
            continue;
        };
        for column in &mut columns {
            column.retain(|row| *row != at);
        }
        let place = columns[next].partition_point(|row| *row < at);
        columns[next].insert(place, at);
    }
    columns
}

/// Draws one card. Reports a click on it and the column chosen from its menu.
fn card(
    ui: &mut Ui,
    table: &Table,
    row: &Row,
    column: usize,
    saving: bool,
) -> (bool, Option<usize>) {
    let p = theme::palette(ui.ctx());
    let title = row.title();
    let facts = row.facts();
    let (rect, mut response) = controls::row(
        ui,
        HEIGHT,
        false,
        !row.restricted(),
        controls::RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        },
        &title,
    );
    let movable = table.movable().is_some() && !row.restricted() && !saving;
    let mut target = None;
    if movable {
        response = response.interact(Sense::click_and_drag());
        response.dnd_set_drag_payload(Dragged(row.id.clone()));
        let at = Rect::from_min_size(
            pos2(rect.right() - 25.0, rect.top() + 5.0),
            vec2(20.0, 20.0),
        );
        let mut corner = ui.new_child(UiBuilder::new().max_rect(at));
        let button =
            controls::small_icon_button(&mut corner, Icon::Ellipsis, &format!("Move {title}"));
        Popup::menu(&button).show(|ui| {
            for (at, group) in table.board.iter().enumerate() {
                if at != column && !group.retired {
                    let name = format!("Move to {}", group.label);
                    if ui.button(name).clicked() {
                        target = Some(at);
                    }
                }
            }
        });
    }
    if ui.is_rect_visible(rect) {
        let x = rect.left() + 9.0;
        let kind = if saving { "Saving…" } else { row.kind() };
        for (offset, label, ink, size) in [
            (14.0, kind, p.muted_foreground, 11.0),
            (36.0, title.as_str(), p.foreground, 13.0),
            (60.0, facts.as_str(), p.muted_foreground, 11.5),
        ] {
            controls::text(
                ui,
                pos2(x, rect.top() + offset),
                rect.width() - 18.0,
                label,
                theme::sans(size),
                ink,
            );
        }
    }
    let clicked = response.on_hover_text(title).clicked() && !row.restricted();
    (clicked, target)
}

pub(super) fn show(ui: &mut Ui, place: Place<'_>, cells: &mut Cells) -> Option<usize> {
    let table = place.table;
    let mut chosen = None;
    // The item and the column it goes to.
    let mut moved = None;
    let p = theme::palette(ui.ctx());
    let columns = arrange(table, cells);
    egui::ScrollArea::horizontal()
        .id_salt("project-board")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (at, (group, rows)) in table.board.iter().zip(&columns).enumerate() {
                    let column = controls::card(p.card, p.border)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(254.0);
                                ui.horizontal(|ui| {
                                    let (rect, _) =
                                        ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                                    ui.painter().circle_filled(
                                        rect.center(),
                                        4.0,
                                        dot(&group.color, &p),
                                    );
                                    ui.weak(rows.len().to_string());
                                    ui.add(
                                        egui::Label::new(RichText::new(&group.label).strong())
                                            .truncate(),
                                    )
                                    .on_hover_text(&group.label);
                                });
                                ui.add_space(4.0);
                                egui::ScrollArea::vertical()
                                    .id_salt(("column", at))
                                    .auto_shrink([false, false])
                                    .show_rows(ui, HEIGHT, rows.len(), |ui, range| {
                                        for index in &rows[range] {
                                            let row = &table.rows[*index];
                                            let saving = cells.saving(&row.id).is_some();
                                            ui.push_id(&row.id, |ui| {
                                                let (clicked, target) = Frame::new()
                                                    .fill(p.background)
                                                    .corner_radius(6)
                                                    .show(ui, |ui| card(ui, table, row, at, saving))
                                                    .inner;
                                                if clicked {
                                                    chosen = Some(*index);
                                                }
                                                if let Some(target) = target {
                                                    moved = Some((row.id.clone(), target));
                                                }
                                            });
                                        }
                                    });
                            });
                        })
                        .response;
                    if table.movable().is_none() || group.retired {
                        continue;
                    }
                    if column.dnd_hover_payload::<Dragged>().is_some() {
                        ui.painter().rect(
                            column.rect,
                            8,
                            Color32::TRANSPARENT,
                            (1.0, p.ring),
                            StrokeKind::Inside,
                        );
                    }
                    if let Some(item) = column.dnd_release_payload::<Dragged>() {
                        moved = Some((item.0.clone(), at));
                    }
                }
            });
        });
    if let Some((item, column)) = moved
        && let Some(field) = table.movable()
        && let Some(row) = table.rows.iter().find(|row| row.id == item)
    {
        let id = &table.board[column].id;
        let value = (!id.is_empty()).then(|| FieldValue::SingleSelectOptionId(id.clone()));
        cells.choose(ui.ctx(), place, row, field, value);
        ui.ctx().request_repaint();
    }
    chosen
}
