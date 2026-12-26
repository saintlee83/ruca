//! Saved views. All layouts use the same item indexes.

use super::cells::{Cells, Place};
use super::data::{ProjectViews, View};
use super::{Layout, Shared, grid, roadmap};
use crate::{controls, theme};
use eframe::egui::{self, Color32, Response, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2};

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

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ui: &mut Ui,
    place: Place<'_>,
    view: &View,
    layout: Layout,
    timeline: &mut roadmap::State,
    arranged: &mut grid::State,
    selected: &mut Option<usize>,
    cells: &mut Cells,
    shared: &mut Shared<'_>,
) -> Option<String> {
    let Place { project, table, .. } = place;
    let item = selected.and_then(|index| table.rows.get(index));
    let layout = table.layout(layout);
    if item.is_some() || layout != Layout::Table {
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
                        crate::markdown::text(ui, shared.markdown, body);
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
    if view.layout == "ROADMAP_LAYOUT" && table.roadmap.is_none() {
        ui.small(
            "This roadmap view has no date or iteration field to place items on, so Ruca is listing them instead.",
        );
    }
    *selected = match (layout, &table.roadmap) {
        (Layout::Board, _) => super::board::show(ui, place, cells),
        (Layout::Roadmap, Some(roadmap)) => roadmap::show(ui, place, roadmap, timeline),
        _ => grid::show(ui, place, &view.id, arranged, shared.columns, cells),
    };
    None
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
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (_, rect) = ui.allocate_space(vec2(width, HEIGHT));
    // Every cell has a Ui of its own. A number that egui counts up would be another one once
    // other rows are in sight, and the focus and an open menu would go.
    let response = ui.interact(rect, ui.id().with("cell"), sense);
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
