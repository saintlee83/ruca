//! The workspaces of every project as cards in a column per status.

use crate::controls::{self, RowFill};
use crate::navigation::Navigation;
use crate::theme;
use crate::{Desktop, sidebar};
use eframe::egui::{self, Frame, Margin, RichText, Ui, pos2, vec2};
use ruca_workspace::workspace_meta::Patch;
use ruca_workspace::{Project, Workspace};

/// The statuses every board starts with, by the id the profile stores and the name shown.
pub const STATUSES: [(&str, &str); 4] = [
    ("todo", "Todo"),
    ("in-progress", "In progress"),
    ("in-review", "In review"),
    ("completed", "Done"),
];

/// What a status id reads as; one that is not a known id reads as itself.
pub fn status_label(id: &str) -> &str {
    let known = STATUSES.iter().find(|(known, _)| *known == id);
    known.map_or(id, |(_, label)| label)
}

struct Item {
    project: Project,
    workspace: Workspace,
    title: String,
    status: Option<String>,
}

/// The columns in order: no status, the known ones, then any other in use, by name.
fn columns(items: &[Item]) -> Vec<Option<String>> {
    let mut columns: Vec<Option<String>> = vec![None];
    columns.extend(STATUSES.iter().map(|(id, _)| Some((*id).to_owned())));
    let mut others: Vec<&String> = items
        .iter()
        .filter_map(|item| item.status.as_ref())
        .filter(|status| !STATUSES.iter().any(|(id, _)| id == status))
        .collect();
    others.sort();
    others.dedup();
    columns.extend(others.into_iter().cloned().map(Some));
    columns
}

impl Desktop {
    pub(crate) fn board(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let items: Vec<Item> = self
            .projects
            .iter()
            .flat_map(|project| {
                let (workspaces, metadata) = self.listed(project);
                workspaces.iter().map(move |workspace| {
                    let meta = metadata.get(&workspace.path);
                    Item {
                        project: project.clone(),
                        workspace: workspace.clone(),
                        title: sidebar::card_title(workspace, meta).to_owned(),
                        status: meta.and_then(|meta| meta.status.clone()),
                    }
                })
            })
            .collect();
        let fill = RowFill {
            hover: p.hover(p.card),
            current: p.accent,
        };
        // A card dropped on a column, or sent there from its menu.
        let mut moved: Option<(usize, Option<String>)> = None;
        let mut opened = None;
        egui::ScrollArea::horizontal()
            .id_salt("board")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.add_space(12.0);
                    let height = ui.available_height() - 12.0;
                    for column in columns(&items) {
                        let label = column.as_deref().map_or("No status", status_label);
                        let cards: Vec<usize> = (0..items.len())
                            .filter(|at| items[*at].status == column)
                            .collect();
                        ui.allocate_ui_with_layout(
                            vec2(240.0, height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.add_space(12.0);
                                let frame = Frame::new()
                                    .fill(p.card)
                                    .corner_radius(8)
                                    .inner_margin(Margin::same(8));
                                let (_, dropped) = ui.dnd_drop_zone::<usize, _>(frame, |ui| {
                                    ui.set_width(224.0);
                                    ui.set_min_height(height - 40.0);
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("{label}  {}", cards.len()))
                                                .size(12.5)
                                                .color(p.muted_foreground),
                                        )
                                        .selectable(false),
                                    );
                                    ui.add_space(4.0);
                                    for at in cards {
                                        let item = &items[at];
                                        let label =
                                            format!("{}, {}", item.title, item.project.name);
                                        let (rect, card) =
                                            controls::row(ui, 46.0, false, true, fill, &label);
                                        // A card stands out from its column until the pointer
                                        // gives it the row's own highlight.
                                        if !card.hovered() {
                                            ui.painter().rect_filled(rect, 6, p.wash(0.05));
                                        }
                                        let left = rect.left() + 10.0;
                                        controls::text(
                                            ui,
                                            pos2(left, rect.top() + 15.0),
                                            rect.width() - 20.0,
                                            &item.title,
                                            theme::sans(13.5),
                                            p.foreground,
                                        );
                                        controls::text(
                                            ui,
                                            pos2(left, rect.top() + 32.0),
                                            rect.width() - 20.0,
                                            &item.project.name,
                                            theme::sans(12.0),
                                            p.muted_foreground,
                                        );
                                        // The card itself is what is dragged: a drag source
                                        // laid over it would take its clicks.
                                        let card = card.interact(egui::Sense::click_and_drag());
                                        card.dnd_set_drag_payload(at);
                                        if card.clicked() {
                                            opened = Some(at);
                                        }
                                        card.context_menu(|ui| {
                                            for target in columns(&items) {
                                                if target == item.status {
                                                    continue;
                                                }
                                                let name = target
                                                    .as_deref()
                                                    .map_or("No status", status_label);
                                                if ui.button(format!("Move to {name}")).clicked() {
                                                    moved = Some((at, target));
                                                    ui.close();
                                                }
                                            }
                                        });
                                    }
                                });
                                if let Some(at) = dropped {
                                    moved = Some((*at, column.clone()));
                                }
                            },
                        );
                    }
                    ui.add_space(12.0);
                });
            });
        if let Some(at) = opened {
            let item = &items[at];
            if self.workspace.as_ref() != Some(&item.workspace.path) {
                self.next = Some(Navigation::Open(
                    item.project.clone(),
                    item.workspace.path.clone(),
                ));
            }
        }
        if let Some((at, status)) = moved
            && items[at].status != status
        {
            let item = &items[at];
            let patch = Patch {
                // An empty status clears it.
                status: Some(status.unwrap_or_default()),
                ..Default::default()
            };
            let saved = self
                .store
                .workspace_metadata(&item.project, &item.workspace, patch);
            match saved {
                Ok(_) => self.reload_metadata(&item.project),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_the_known_statuses_and_then_the_others_in_use() {
        let item = |status: Option<&str>| Item {
            project: Project {
                path: "/p".into(),
                name: "p".into(),
                kind: ruca_workspace::ProjectKind::Folder,
            },
            workspace: Workspace {
                path: "/p".into(),
                branch: None,
                head: None,
                is_main: true,
            },
            title: String::new(),
            status: status.map(str::to_owned),
        };
        let items = [
            item(Some("waiting")),
            item(Some("todo")),
            item(None),
            item(Some("blocked")),
        ];
        let names: Vec<_> = columns(&items)
            .iter()
            .map(|column| {
                column
                    .as_deref()
                    .map_or("No status", status_label)
                    .to_owned()
            })
            .collect();
        assert_eq!(
            names,
            [
                "No status",
                "Todo",
                "In progress",
                "In review",
                "Done",
                "blocked",
                "waiting"
            ]
        );
    }
}
