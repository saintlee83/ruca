//! Saved views. Both layouts use the same ordered item indexes.

use super::cells::{Cells, Place};
use super::data::{Field, ProjectViews, Row, Table, View};
use crate::{controls, theme};
use eframe::egui::{
    self, Color32, Frame, Response, RichText, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};

pub(super) fn tabs(ui: &mut Ui, list: &ProjectViews, active: Option<usize>) -> Option<usize> {
    let mut picked = None;
    let choices = |ui: &mut Ui| {
        for (at, view) in list.views.iter().enumerate() {
            let layout = match view.layout.as_str() {
                "BOARD_LAYOUT" => "Board",
                "TABLE_LAYOUT" => "Table",
                "ROADMAP_LAYOUT" => "Roadmap",
                _ => "Open in GitHub",
            };
            let label = if active.is_none() {
                format!("{}  ·  {layout}", view.label())
            } else {
                view.label()
            };
            if ui
                .selectable_label(active == Some(at), label)
                .on_hover_text(layout)
                .clicked()
                && active != Some(at)
            {
                picked = Some(at);
            }
        }
    };
    if active.is_some() {
        egui::ScrollArea::horizontal()
            .id_salt("views")
            .max_height(30.0)
            .show(ui, |ui| {
                ui.horizontal(choices);
            });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("choose-view")
            .show(ui, choices);
    }
    picked
}

pub(super) fn show(
    ui: &mut Ui,
    place: Place<'_>,
    view: &View,
    board: bool,
    selected: &mut Option<usize>,
    cells: &mut Cells,
) -> Option<String> {
    let Place { project, table, .. } = place;
    let item = selected.and_then(|index| table.rows.get(index));
    let board = board && !table.board.is_empty();
    if item.is_some() || board {
        // The cells are not drawn, so an open editor would never see its focus go.
        cells.leave(ui.ctx(), place.path);
    }
    if let Some(item) = item {
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt(("project-item", &item.id))
            .show(ui, |ui| {
                controls::column(ui, 780.0, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if controls::ghost_button(ui, true, "Back to view").clicked() {
                            *selected = None;
                        }
                        if let Some(url) = item.url(&project.host)
                            && ui.link("Open item in GitHub").clicked()
                        {
                            open = Some(url);
                        }
                    });
                    ui.heading(item.title());
                    ui.weak(item.facts());
                    ui.separator();
                    for field in &table.columns {
                        if field.data_type == "TITLE" {
                            continue;
                        }
                        let value = item.cell(field);
                        if !value.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(&field.name);
                                ui.label(value);
                            });
                        }
                    }
                    if let Some(body) = item.body() {
                        ui.separator();
                        ui.add(egui::Label::new(body).wrap().selectable(true));
                    }
                });
            });
        return open;
    }
    if table.rows.is_empty() {
        controls::empty_state(
            ui,
            if table.total == 0 {
                "No items match this view."
            } else {
                "No items in this view are visible to the selected account."
            },
        );
        return None;
    }
    if table.parent_missing {
        ui.small("This GitHub instance did not provide parent issue data.");
    }
    if view.layout == "BOARD_LAYOUT" && table.board.is_empty() {
        ui.small("This board has no usable single-select or iteration field. Showing its table.");
    }
    if view.layout == "ROADMAP_LAYOUT" && !board {
        ui.small("Showing the roadmap as a table. Open the view in GitHub for its timeline.");
    }
    if board {
        *selected = cards(ui, table);
    } else {
        *selected = grid(ui, place, cells);
    }
    None
}

fn width(field: &Field) -> f32 {
    match field.data_type.as_str() {
        "TITLE" => 312.0,
        "ITEM_TYPE" | "NUMBER" => 104.0,
        "DATE" | "SUB_ISSUES_PROGRESS" => 132.0,
        "REPOSITORY" | "TEXT" => 210.0,
        _ => 166.0,
    }
}

pub(super) const HEIGHT: f32 = 30.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Look {
    Heading,
    Value,
    Title,
    Editable,
    /// An editable cell without a value, showing what to add.
    Empty,
}

pub(super) fn cell(ui: &mut Ui, width: f32, text: &str, name: &str, look: Look) -> Response {
    let heading = look == Look::Heading;
    let clickable = matches!(look, Look::Title | Look::Editable | Look::Empty);
    let p = theme::palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, HEIGHT),
        if clickable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let role = if clickable {
        WidgetType::Button
    } else {
        WidgetType::Label
    };
    response.widget_info(|| WidgetInfo::labeled(role, true, name));
    if ui.is_rect_visible(rect) {
        if heading {
            ui.painter().rect_filled(rect, 0, p.card);
        } else if clickable && (response.hovered() || response.has_focus()) {
            ui.painter().rect_filled(rect, 4, p.hover(p.background));
        }
        let ink = match look {
            Look::Heading | Look::Empty => p.muted_foreground,
            Look::Title => p.link,
            Look::Value | Look::Editable => p.foreground,
        };
        controls::text(
            ui,
            pos2(rect.left() + 9.0, rect.center().y),
            width - 18.0,
            if text.is_empty() { "—" } else { text },
            theme::sans(if heading { 11.0 } else { 12.0 }),
            ink,
        );
        controls::hairline_below(ui, rect);
    }
    response.on_hover_text(text)
}

enum Line<'a> {
    Group(&'a str, usize),
    Item(usize),
}

fn grid(ui: &mut Ui, place: Place<'_>, cells: &mut Cells) -> Option<usize> {
    let table = place.table;
    let mut lines = Vec::new();
    if table.groups.is_empty() {
        lines.extend((0..table.rows.len()).map(Line::Item));
    } else {
        for group in &table.groups {
            lines.push(Line::Group(&group.label, group.rows.len()));
            lines.extend(group.rows.iter().copied().map(Line::Item));
        }
    }
    let mut chosen = None;
    let width_all: f32 = table.columns.iter().map(width).sum();
    let width_all = width_all.max(ui.available_width());
    egui::ScrollArea::horizontal()
        .id_salt("columns")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(width_all);
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            ui.horizontal(|ui| {
                for field in &table.columns {
                    cell(ui, width(field), &field.name, &field.name, Look::Heading);
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("project-rows")
                .auto_shrink([false, false])
                .show_rows(ui, HEIGHT, lines.len(), |ui, range| {
                    for line in &lines[range] {
                        match line {
                            Line::Group(name, count) => {
                                let text = format!("{name}  ·  {count}");
                                cell(ui, width_all, &text, &text, Look::Heading);
                            }
                            Line::Item(index) => {
                                let row = &table.rows[*index];
                                ui.push_id(&row.id, |ui| {
                                    ui.horizontal(|ui| {
                                        for (at, field) in table.columns.iter().enumerate() {
                                            let width = width(field);
                                            if !row.restricted() && field.property().is_some() {
                                                ui.push_id(at, |ui| {
                                                    cells.show(ui, place, row, field, width);
                                                });
                                                continue;
                                            }
                                            let text = row.cell(field);
                                            let title =
                                                !row.restricted() && field.data_type == "TITLE";
                                            let look =
                                                if title { Look::Title } else { Look::Value };
                                            if cell(ui, width, &text, &text, look).clicked() {
                                                chosen = Some(*index);
                                            }
                                        }
                                    });
                                });
                            }
                        }
                    }
                });
        });
    chosen
}

pub(super) fn dot(token: &str, p: &theme::Palette) -> Color32 {
    match token {
        "GREEN" => p.status_success,
        "RED" => p.destructive,
        "YELLOW" | "ORANGE" => p.status_warning,
        "BLUE" => p.link,
        "PURPLE" => Color32::from_rgb(163, 113, 247),
        "PINK" => Color32::from_rgb(219, 97, 162),
        _ => p.muted_foreground,
    }
}

fn card(ui: &mut Ui, row: &Row) -> bool {
    let p = theme::palette(ui.ctx());
    let title = row.title();
    let facts = row.facts();
    let (rect, response) = controls::row(
        ui,
        78.0,
        false,
        !row.restricted(),
        controls::RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        },
        &title,
    );
    if ui.is_rect_visible(rect) {
        let x = rect.left() + 9.0;
        for (offset, label, ink, size) in [
            (14.0, row.kind(), p.muted_foreground, 11.0),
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
    response.on_hover_text(title).clicked() && !row.restricted()
}

fn cards(ui: &mut Ui, table: &Table) -> Option<usize> {
    let mut chosen = None;
    let p = theme::palette(ui.ctx());
    egui::ScrollArea::horizontal()
        .id_salt("project-board")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (at, group) in table.board.iter().enumerate() {
                    controls::card(p.card, p.border)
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
                                    ui.weak(group.rows.len().to_string());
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
                                    .show_rows(ui, 78.0, group.rows.len(), |ui, range| {
                                        for index in &group.rows[range] {
                                            let row = &table.rows[*index];
                                            ui.push_id(&row.id, |ui| {
                                                if Frame::new()
                                                    .fill(p.background)
                                                    .corner_radius(6)
                                                    .show(ui, |ui| card(ui, row))
                                                    .inner
                                                {
                                                    chosen = Some(*index);
                                                }
                                            });
                                        }
                                    });
                            });
                        });
                }
            });
        });
    chosen
}
