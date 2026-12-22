//! Both the trailing button and the row's context menu act on the exact
//! published revision that supplied the label, even after the list reorders.
use super::{Action, Destination, Row, kind_name, size, title};
use crate::{
    controls::{self, RowFill},
    icons::Icon,
    theme,
};
use eframe::egui::{self, Rect, RichText, Ui, pos2, vec2};
use std::collections::BTreeMap;

fn actions(ui: &mut Ui, row: &Row) -> Option<Action> {
    let mut action = None;
    if controls::menu_item(ui, Icon::named("Eye"), "View details").clicked() {
        action = Some(Action::Read(row.clone(), Destination::Drawer));
    }
    if controls::menu_item(ui, Icon::Globe, "Open in Ruca Browser").clicked() {
        action = Some(Action::Read(row.clone(), Destination::Browser));
    }
    ui.separator();
    if controls::menu_item(ui, Icon::Copy, "Copy source").clicked() {
        action = Some(Action::Read(row.clone(), Destination::Clipboard));
    }
    if controls::menu_item(ui, Icon::Copy, "Copy artifact ID").clicked() {
        crate::toast::copy(ui.ctx(), row.slug.clone(), "artifact ID");
        ui.close();
    }
    ui.separator();
    if ui
        .add(controls::menu_row(
            ui,
            Icon::Trash2,
            RichText::new("Delete artifact").color(theme::palette(ui.ctx()).destructive),
        ))
        .clicked()
    {
        action = Some(Action::Delete(row.clone()));
    }
    if action.is_some() {
        ui.close();
    }
    action
}

pub(super) fn list(
    ui: &mut Ui,
    rows: &[&Row],
    selected: Option<&str>,
    picked: &mut BTreeMap<String, u64>,
    now: u64,
) -> Option<Action> {
    let p = theme::palette(ui.ctx());
    let mut action = None;
    let show_size = ui.available_width() >= 550.;
    let show_date = ui.available_width() >= 436.;
    let show_type = ui.available_width() >= 300.;
    let columns = |ui: &Ui, rect: Rect, name: &str, meta: Option<&Row>| {
        let y = rect.center().y;
        let mut right = rect.right() - 36.;
        let small = theme::sans(12.);
        let mut column = |width: f32, text: &str| {
            right -= width;
            controls::text(
                ui,
                pos2(right, y),
                width - 6.,
                text,
                small.clone(),
                p.muted_foreground,
            );
        };
        if show_size {
            column(
                65.,
                &meta.map_or_else(|| "Size".to_owned(), |m| size(m.byte_size)),
            );
        }
        if show_date {
            let updated = meta.map_or_else(
                || "Updated".to_owned(),
                |m| {
                    crate::agent_list::iso_ms(&m.updated_at)
                        .map_or_else(|| m.updated_at.clone(), |at| crate::chat::ago(at, now))
                },
            );
            column(105., &updated);
        }
        if show_type {
            column(78., meta.map_or("Type", |m| kind_name(&m.content_type)));
        }
        let x = rect.left() + 34.;
        let room = (right - x - 8.).max(0.);
        if let Some(row) = meta {
            controls::text(
                ui,
                pos2(x, y - 8.),
                room,
                name,
                theme::sans(13.5),
                p.foreground,
            );
            controls::text(
                ui,
                pos2(x, y + 9.),
                room,
                &format!("{} · revision {}", row.file_name, row.revision),
                theme::sans(11.5),
                p.muted_foreground,
            );
        } else {
            controls::text(ui, pos2(x, y), room, name, small, p.muted_foreground);
        }
    };
    let fill = RowFill {
        hover: p.hover(p.background),
        current: p.accent,
    };
    egui::ScrollArea::vertical()
        .id_salt("artifact-table")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.;
            let check = |ui: &mut Ui, rect: Rect, checked: &mut bool, label: &str| {
                let area = Rect::from_center_size(
                    pos2(rect.left() + 15., rect.center().y),
                    vec2(20., 20.),
                );
                let response = ui
                    .put(area, egui::Checkbox::without_text(checked))
                    .on_hover_text(label);
                ui.ctx()
                    .accesskit_node_builder(response.id, |node| node.set_label(label));
                response.changed()
            };
            let (header, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 30.), egui::Sense::hover());
            let right = ui.clip_rect().right().min(header.right());
            columns(ui, header.with_max_x(right), "Title", None);
            let mut all = rows
                .iter()
                .all(|row| picked.get(&row.slug) == Some(&row.revision));
            if check(ui, header, &mut all, "Select all shown") {
                if all {
                    picked.extend(rows.iter().map(|r| (r.slug.clone(), r.revision)));
                } else {
                    picked.clear();
                }
            }
            for row in rows {
                ui.push_id((&row.slug, row.revision), |ui| {
                    let name = title(row);
                    let (rect, response) =
                        controls::row(ui, 46., selected == Some(&row.slug), true, fill, name);
                    if !ui.is_rect_visible(rect) {
                        return;
                    }
                    let rect = rect.with_max_x(right.min(rect.right()));
                    columns(ui, rect, name, Some(row));
                    ui.painter()
                        .hline(rect.x_range(), rect.bottom(), p.hairline());
                    let mut marked = picked.get(&row.slug) == Some(&row.revision);
                    if check(ui, rect, &mut marked, &format!("Select {name}")) {
                        if marked {
                            picked.insert(row.slug.clone(), row.revision);
                        } else {
                            picked.remove(&row.slug);
                        }
                    }
                    let area = Rect::from_center_size(
                        pos2(rect.right() - 16., rect.center().y),
                        vec2(24., 24.),
                    );
                    let button = ui.put(area, |ui: &mut Ui| {
                        controls::small_icon_button_tip(
                            ui,
                            Icon::Ellipsis,
                            &format!("Actions for {name}"),
                            "More artifact actions",
                        )
                    });
                    if response.clicked() {
                        action = Some(Action::Read((*row).clone(), Destination::Drawer));
                    }
                    let mut menu = |ui: &mut Ui| {
                        if let Some(chosen) = actions(ui, row) {
                            action = Some(chosen);
                        }
                    };
                    response
                        .clone()
                        .on_hover_text(format!("{name}\n{} · {}", row.file_name, row.updated_at))
                        .context_menu(&mut menu);
                    egui::Popup::menu(&button).show(menu);
                });
            }
        });
    action
}
