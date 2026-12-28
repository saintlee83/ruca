//! The workspaces of every project as cards in a column per status.

use crate::controls::{self, RowFill};
use crate::focus;
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::regions::Region;
use crate::side_room::Side;
use crate::sidebar::project_badges;
use crate::theme;
use crate::{Desktop, sidebar};
use eframe::egui::{
    self, Frame, Margin, RichText, Sense, Ui, containers::panel::PanelState, pos2, vec2,
};
use ruca_workspace::workspace_meta::Patch;
use ruca_workspace::{Project, Workspace};

/// The statuses every board starts with, by the id the profile stores and the name shown.
pub const STATUSES: [(&str, &str); 4] = [
    ("todo", "Todo"),
    ("in-progress", "In progress"),
    ("in-review", "In review"),
    ("completed", "Done"),
];

/// The statuses the settings give, as the board and the cards read them. Cards are drawn
/// where the settings are out of reach, so the app sets them here each frame.
static IN_USE: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

/// Takes the settings' statuses for this frame.
pub fn use_statuses(statuses: &[crate::state::BoardStatus]) {
    let wanted: Vec<(String, String)> = statuses
        .iter()
        .map(|s| (s.id.clone(), s.label.clone()))
        .collect();
    let mut in_use = IN_USE.write().unwrap_or_else(|e| e.into_inner());
    if *in_use != wanted {
        *in_use = wanted;
    }
}

/// The statuses in order, by id and name: the settings' ones, or the defaults before them.
pub fn statuses() -> Vec<(String, String)> {
    let in_use = IN_USE.read().unwrap_or_else(|e| e.into_inner());
    if in_use.is_empty() {
        STATUSES
            .iter()
            .map(|(id, label)| ((*id).to_owned(), (*label).to_owned()))
            .collect()
    } else {
        in_use.clone()
    }
}

/// What a status id reads as; one that is not a known id reads as itself.
pub fn status_label(id: &str) -> String {
    statuses()
        .into_iter()
        .find(|(known, _)| known == id)
        .map_or_else(|| id.to_owned(), |(_, label)| label)
}

struct Item {
    project_index: usize,
    project: Project,
    workspace: Workspace,
    title: String,
    status: Option<String>,
    pinned: bool,
}

/// The columns in order: no status, the settings' ones, then any other in use, by name.
fn columns(items: &[Item]) -> Vec<Option<String>> {
    let known = statuses();
    let mut columns: Vec<Option<String>> = vec![None];
    columns.extend(known.iter().map(|(id, _)| Some(id.clone())));
    let mut others: Vec<&String> = items
        .iter()
        .filter_map(|item| item.status.as_ref())
        .filter(|status| !known.iter().any(|(id, _)| id == *status))
        .collect();
    others.sort();
    others.dedup();
    columns.extend(others.into_iter().cloned().map(Some));
    columns
}

/// A `#rrggbb` color, or none for anything else.
fn parse_color(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.strip_prefix('#')?;
    let value = u32::from_str_radix(hex, 16)
        .ok()
        .filter(|_| hex.len() == 6)?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

/// What dropping cards on the board does.
enum Drop {
    Status(Option<String>),
    /// Pins them, or with false lets them go.
    Pin(bool),
}

impl Desktop {
    /// Orca's workspace board: a drawer beside the sidebar with a lane per status.
    pub(crate) fn board_drawer(&mut self, ctx: &egui::Context) {
        if !self.board_open {
            return;
        }
        let quiet = self.form.is_none() && self.prompt.is_none() && self.palette.is_none();
        let quiet = quiet && ctx.memory(|m| m.top_modal_layer().is_none());
        let quiet = quiet && !focus::in_menu(ctx) && !self.tree_has_keys(ctx);
        let quiet = quiet && !crate::diff::find_takes_escape(ctx);
        let id = egui::Id::new("workspace-board");
        let area = PanelState::load(ctx, id).map_or(egui::Rect::NOTHING, |panel| panel.rect);
        // Escape for what is typed elsewhere, such as Vim in a terminal, stays there.
        if quiet
            && !focus::elsewhere(ctx, area)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.board_open = false;
            self.panel_escaped(ctx, Region::Board);
            return;
        }
        let p = theme::palette(ctx);
        // In a narrow window it leaves room for what is beside it, as Orca's sidebars do.
        let right = self.right_sidebar_open && self.side_room.asked(Side::Right);
        let right = f32::from(right) * self.right_least();
        let most = (ctx.available_rect().width() - 320.0 - right).clamp(280.0, 1400.0);
        egui::SidePanel::left(id)
            .frame(controls::surface(p.background).inner_margin(Margin::symmetric(12, 10)))
            .default_width(760.0_f32.min(most))
            .width_range(420.0_f32.min(most)..=most)
            .show(ctx, |ui| self.board(ui));
    }

    fn board_header(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            ui.label(RichText::new("Workspace board").size(15.0).strong());
            // In a narrow board the three buttons keep their place beside it.
            let wide = (ui.available_width() - 92.0).clamp(60.0, 220.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.board_search)
                    .hint_text("Search workspaces")
                    .desired_width(wide),
            );
            if !self.board_search.is_empty()
                && controls::small_icon_button(ui, Icon::Close, "Clear search").clicked()
            {
                self.board_search.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if controls::small_icon_button(ui, Icon::Close, "Close").clicked() {
                    self.board_open = false;
                }
                let settings = controls::small_icon_button(ui, Icon::Settings, "Board settings");
                egui::Popup::menu(&settings)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| self.board_settings(ui));
            });
        });
        ui.label(
            RichText::new("Organize workspaces by status and open workspace cards.")
                .size(12.0)
                .color(p.muted_foreground),
        );
    }

    /// Orca's Board settings: the statuses to rename, color, reorder, remove and add.
    fn board_settings(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Card display").size(12.0).weak());
        let multiple = project_badges::multiple(&self.projects, &self.settings.hidden_projects);
        project_badges::options(ui, &mut self.settings, multiple, |ui, on, label| {
            ui.checkbox(on, label)
        });
        ui.separator();
        ui.label(RichText::new("Statuses").size(12.0).weak());
        let statuses = &mut self.settings.board_statuses;
        let count = statuses.len();
        let (mut swap, mut remove) = (None, None);
        for (at, status) in statuses.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let mut rgb = status
                    .color
                    .as_deref()
                    .and_then(parse_color)
                    .unwrap_or([128, 128, 128]);
                let color = ui.color_edit_button_srgb(&mut rgb);
                controls::name(&color, &format!("Color of {}", status.label));
                if color.changed() {
                    status.color = Some(format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]));
                }
                let label = ui.add(
                    egui::TextEdit::singleline(&mut status.label)
                        .id_salt(&status.id)
                        .char_limit(40)
                        .desired_width(150.0),
                );
                controls::name(&label, "Status name");
                let up = ui.add_enabled_ui(at > 0, |ui| {
                    controls::small_icon_button(ui, Icon::ArrowUp, "Move up")
                });
                if up.inner.clicked() {
                    swap = Some(at - 1);
                }
                let down = ui.add_enabled_ui(at + 1 < count, |ui| {
                    controls::small_icon_button(ui, Icon::ArrowDown, "Move down")
                });
                if down.inner.clicked() {
                    swap = Some(at);
                }
                if controls::small_icon_button(ui, Icon::Trash2, "Remove status").clicked() {
                    remove = Some(at);
                }
            });
        }
        if let Some(at) = swap {
            statuses.swap(at, at + 1);
        }
        if let Some(at) = remove {
            // Workspaces keep a removed status, which then shows as a column of its own.
            statuses.remove(at);
        }
        if ui.button("Add status").clicked() {
            // Never one used before: workspaces keep a removed status's id.
            let id = format!("status-{}", ruca_sessions::Uuid::new_v4().simple());
            statuses.push(crate::state::BoardStatus {
                id,
                label: "New status".to_owned(),
                color: None,
            });
        }
    }

    fn board(&mut self, ui: &mut Ui) {
        self.board_header(ui);
        ui.add_space(8.0);
        let p = theme::palette(ui.ctx());
        let wanted = crate::search::fold(self.board_search.trim());
        let marks = sidebar::project_marks(&self.projects);
        let hidden = &self.settings.hidden_projects;
        let names = self.settings.card_project_name
            && !self.settings.compact_cards
            && project_badges::multiple(&self.projects, hidden);
        let items: Vec<Item> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(_, project)| project_badges::visible(project, hidden))
            .flat_map(|(project_index, project)| {
                let (workspaces, metadata) = self.listed(project);
                workspaces.iter().map(move |workspace| {
                    let meta = metadata.get(&workspace.path);
                    Item {
                        project_index,
                        project: project.clone(),
                        workspace: workspace.clone(),
                        title: sidebar::card_title(workspace, meta).to_owned(),
                        status: meta.and_then(|meta| meta.status.clone()),
                        pinned: meta.is_some_and(|meta| meta.pinned),
                    }
                })
            })
            .filter(|item| {
                if !self.visible_workspace(&item.project, &item.workspace) {
                    return false;
                }
                let branch = item.workspace.branch.as_deref().unwrap_or_default();
                [item.title.as_str(), item.project.name.as_str(), branch]
                    .iter()
                    .any(|text| crate::search::fold(text).contains(&wanted))
            })
            .collect();
        let colors: Vec<(String, Option<[u8; 3]>)> = self
            .settings
            .board_statuses
            .iter()
            .map(|s| (s.id.clone(), s.color.as_deref().and_then(parse_color)))
            .collect();
        let fill = RowFill {
            hover: p.hover(p.card),
            current: p.accent,
        };
        let command = ui.input(|i| i.modifiers.command);
        // Cards dropped on a lane or on Pinned, or sent there from a menu.
        let mut dropped: Option<(Vec<usize>, Drop)> = None;
        let mut opened = None;
        let mut edit_project = None;
        let mut toggled = None;
        let mut create: Option<Option<String>> = None;
        let mut card_rects: Vec<(usize, egui::Rect)> = vec![];
        if items.is_empty() {
            controls::empty_state(ui, "No workspaces match");
        }
        // egui draws a drop zone with the edge of a field.
        ui.visuals_mut().widgets.inactive.bg_stroke = p.hairline();
        // Orca's Pinned: dropping cards here pins them.
        let pinned = items.iter().filter(|item| item.pinned).count();
        let strip = Frame::new()
            .fill(p.card)
            .corner_radius(8)
            .inner_margin(Margin::same(8));
        let (_, pin_drop) = ui.dnd_drop_zone::<Vec<usize>, _>(strip, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("Pinned  {pinned}"))
                    .size(12.5)
                    .color(p.muted_foreground),
            );
        });
        if let Some(cards) = pin_drop {
            dropped = Some(((*cards).clone(), Drop::Pin(true)));
        }
        ui.add_space(8.0);
        let selection_key = egui::Id::new("board-box-start");
        egui::ScrollArea::horizontal()
            .id_salt("board")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Orca's box selection: a drag over the board's free space selects the cards
                // it covers. Laid first, so the cards above it keep their own drags.
                let area = ui.available_rect_before_wrap();
                let background =
                    ui.interact(area, ui.id().with("board-area"), Sense::CLICK | Sense::DRAG);
                let all = controls::all_needed(ui.ctx());
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let height = ui.available_height() - 12.0;
                    for column in columns(&items) {
                        let label = column
                            .as_deref()
                            .map_or_else(|| "No status".to_owned(), status_label);
                        let color = column
                            .as_ref()
                            .and_then(|id| colors.iter().find(|(known, _)| known == id))
                            .and_then(|(_, rgb)| *rgb)
                            .map_or(p.muted_foreground, |[r, g, b]| {
                                egui::Color32::from_rgb(r, g, b)
                            });
                        let cards: Vec<usize> = (0..items.len())
                            .filter(|at| items[*at].status == column)
                            .collect();
                        ui.allocate_ui_with_layout(
                            vec2(240.0, height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                let frame = Frame::new()
                                    .fill(p.card)
                                    .corner_radius(8)
                                    .inner_margin(Margin::same(8));
                                let (_, landed) = ui.dnd_drop_zone::<Vec<usize>, _>(frame, |ui| {
                                    ui.set_width(224.0);
                                    ui.set_min_height(height - 40.0);
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    ui.horizontal(|ui| {
                                        let (dot, _) =
                                            ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                                        ui.painter().circle_filled(dot.center(), 3.5, color);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("{label}  {}", cards.len()))
                                                    .size(12.5)
                                                    .color(p.muted_foreground),
                                            )
                                            .selectable(false),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let name = format!("New workspace in {label}");
                                                if controls::small_icon_button(
                                                    ui,
                                                    Icon::Plus,
                                                    &name,
                                                )
                                                .clicked()
                                                {
                                                    create = Some(column.clone());
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(4.0);
                                    // Orca's lanes scroll below their headers. A drag over the
                                    // free space selects cards.
                                    egui::ScrollArea::vertical()
                                        .id_salt(("lane", &column))
                                        .auto_shrink([false, true])
                                        .scroll_source(egui::scroll_area::ScrollSource {
                                            drag: false,
                                            ..Default::default()
                                        })
                                        .show(ui, |ui| {
                                            for at in cards {
                                                let item = &items[at];
                                                let label = format!(
                                                    "{}, {}",
                                                    item.title, item.project.name
                                                );
                                                let selected = self
                                                    .board_selected
                                                    .contains(&item.workspace.path);
                                                let branch =
                                                    item.workspace.branch.as_deref().filter(|b| {
                                                        !self.settings.compact_cards
                                                            && !b.is_empty()
                                                            && *b != item.title
                                                    });
                                                let name =
                                                    names.then_some(item.project.name.as_str());
                                                let second = name.is_some() || branch.is_some();
                                                let (rect, card) = controls::row(
                                                    ui,
                                                    if second { 46.0 } else { 30.0 },
                                                    selected,
                                                    true,
                                                    fill,
                                                    &label,
                                                );
                                                let card = card.interact(Sense::click_and_drag());
                                                if self.workspace.as_ref()
                                                    == Some(&item.workspace.path)
                                                {
                                                    self.regions.card = Some(card.id);
                                                }
                                                // A box over the board takes what shows, not what is
                                                // scrolled behind a header.
                                                if ui.is_rect_visible(rect) {
                                                    let shown = rect.intersect(ui.clip_rect());
                                                    card_rects.push((at, shown));
                                                }
                                                // The keyboard goes on from a card to its buttons, and a
                                                // menu stays open.
                                                let own = ["project-icon", "project-name"]
                                                    .map(|part| Some(card.id.with(part)));
                                                let reached = all
                                                    || card.has_focus()
                                                    || card.clicked()
                                                    || own.contains(&ui.memory(|m| m.focused()))
                                                    || card.context_menu_opened();
                                                if !reached && !ui.is_rect_visible(rect) {
                                                    continue;
                                                }
                                                if !card.hovered() && !selected {
                                                    ui.painter().rect_filled(rect, 6, p.wash(0.05));
                                                }
                                                let left = rect.left() + 10.0;
                                                let mut title_left = left;
                                                let mut project_clicked = false;
                                                if self.settings.card_project_icon {
                                                    let tile = egui::Rect::from_min_size(
                                                        pos2(left, rect.top() + 7.0),
                                                        vec2(16.0, 16.0),
                                                    );
                                                    project_clicked = project_badges::icon(
                                                        ui,
                                                        &card,
                                                        tile,
                                                        &item.project.name,
                                                        &marks[item.project_index],
                                                        self.settings.mark(&item.project.path),
                                                    );
                                                    title_left += 22.0;
                                                }
                                                let used = controls::text(
                                                    ui,
                                                    pos2(title_left, rect.top() + 15.0),
                                                    rect.right()
                                                        - title_left
                                                        - if item.pinned { 26.0 } else { 10.0 },
                                                    &item.title,
                                                    theme::sans(13.5),
                                                    p.foreground,
                                                );
                                                if item.pinned {
                                                    icons::paint(
                                                        ui.painter(),
                                                        egui::Rect::from_center_size(
                                                            pos2(
                                                                title_left + used + 10.0,
                                                                rect.top() + 15.0,
                                                            ),
                                                            vec2(11.0, 11.0),
                                                        ),
                                                        Icon::Pin,
                                                        p.muted_foreground,
                                                    );
                                                }
                                                if second {
                                                    let metadata = egui::Rect::from_min_max(
                                                        pos2(left, rect.top() + 24.0),
                                                        pos2(
                                                            rect.right() - 10.0,
                                                            rect.top() + 40.0,
                                                        ),
                                                    );
                                                    project_clicked |= project_badges::metadata(
                                                        ui, &card, metadata, name, branch,
                                                    );
                                                }
                                                if project_clicked {
                                                    edit_project = Some(at);
                                                }
                                                let carried: Vec<usize> = if selected {
                                                    (0..items.len())
                                                        .filter(|i| {
                                                            self.board_selected
                                                                .contains(&items[*i].workspace.path)
                                                        })
                                                        .collect()
                                                } else {
                                                    vec![at]
                                                };
                                                card.dnd_set_drag_payload(carried.clone());
                                                if card.clicked() && !project_clicked {
                                                    if command {
                                                        toggled = Some(item.workspace.path.clone());
                                                    } else {
                                                        opened = Some(at);
                                                    }
                                                }
                                                card.context_menu(|ui| {
                                                    self.preview_menu(ui, &item.workspace.path);
                                                    for target in columns(&items) {
                                                        if target == item.status {
                                                            continue;
                                                        }
                                                        let name = target.as_deref().map_or_else(
                                                            || "No status".to_owned(),
                                                            status_label,
                                                        );
                                                        if ui
                                                            .button(format!("Move to {name}"))
                                                            .clicked()
                                                        {
                                                            dropped = Some((
                                                                carried.clone(),
                                                                Drop::Status(target),
                                                            ));
                                                            ui.close();
                                                        }
                                                    }
                                                    ui.separator();
                                                    let pin =
                                                        if item.pinned { "Unpin" } else { "Pin" };
                                                    if ui.button(pin).clicked() {
                                                        dropped = Some((
                                                            carried.clone(),
                                                            Drop::Pin(!item.pinned),
                                                        ));
                                                        ui.close();
                                                    }
                                                    let pick = if selected {
                                                        "Deselect"
                                                    } else {
                                                        "Select"
                                                    };
                                                    if ui.button(pick).clicked() {
                                                        toggled = Some(item.workspace.path.clone());
                                                        ui.close();
                                                    }
                                                });
                                            }
                                        });
                                });
                                if let Some(cards) = landed {
                                    dropped =
                                        Some(((*cards).clone(), Drop::Status(column.clone())));
                                }
                            },
                        );
                    }
                });
                if background.drag_started()
                    && let Some(start) = background.interact_pointer_pos()
                {
                    ui.data_mut(|d| d.insert_temp(selection_key, start));
                }
                let start: Option<egui::Pos2> = ui.data(|d| d.get_temp(selection_key));
                if let (Some(start), Some(now)) = (start, ui.ctx().pointer_latest_pos()) {
                    let area = egui::Rect::from_two_pos(start, now);
                    if background.dragged() {
                        ui.painter().rect(
                            area,
                            2,
                            p.primary.gamma_multiply(0.12),
                            (1.0, p.primary),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if background.drag_stopped() {
                        self.board_selected = card_rects
                            .iter()
                            .filter(|(_, rect)| rect.intersects(area))
                            .map(|(at, _)| items[*at].workspace.path.clone())
                            .collect();
                        ui.data_mut(|d| d.remove::<egui::Pos2>(selection_key));
                    }
                }
                if background.clicked() {
                    self.board_selected.clear();
                }
            });
        if let Some(path) = toggled
            && !self.board_selected.remove(&path)
        {
            self.board_selected.insert(path);
        }
        if let Some(at) = edit_project {
            self.open_settings(ui.ctx(), None);
            self.open_project_page(ui.ctx(), items[at].project.clone());
            self.board_open = false;
        } else if let Some(at) = opened {
            let item = &items[at];
            self.board_selected.clear();
            if self.workspace.as_ref() != Some(&item.workspace.path) {
                self.next = Some(Navigation::Open(
                    item.project.clone(),
                    item.workspace.path.clone(),
                ));
            }
        }
        if let Some(status) = create {
            self.open_worktree_form();
            self.create_status = status;
        }
        if let Some((cards, drop)) = dropped {
            for at in cards {
                let item = &items[at];
                let patch = match &drop {
                    Drop::Status(status) if *status != item.status => Patch {
                        // An empty status clears it.
                        status: Some(status.clone().unwrap_or_default()),
                        ..Default::default()
                    },
                    Drop::Pin(pinned) if *pinned != item.pinned => Patch {
                        pinned: Some(*pinned),
                        ..Default::default()
                    },
                    _ => continue,
                };
                self.save_notes(item.project.clone(), item.workspace.clone(), patch);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_color_is_a_six_digit_hex() {
        assert_eq!(parse_color("#ff8000"), Some([255, 128, 0]));
        assert_eq!(parse_color("ff8000"), None);
        assert_eq!(parse_color("#fff"), None);
        assert_eq!(parse_color("#gg0000"), None);
    }

    fn cards(h: &mut egui_kittest::Harness<'_, Desktop>, root: &std::path::Path, count: usize) {
        h.state_mut().sidebar_open = false;
        h.state_mut().board_open = true;
        let known = h.state().workspaces.len();
        let made = (known..count).map(|n| Workspace {
            path: root.join(format!("card-{n}")),
            branch: Some(format!("card-{n}")),
            head: None,
            is_main: false,
        });
        h.state_mut().workspaces.extend(made);
        h.run_steps(4);
    }

    #[test]
    fn the_buttons_of_a_narrow_board_stay_beside_its_field() -> std::io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let rect = egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(420.0, 600.0));
        let state = egui::containers::panel::PanelState { rect };
        let id = egui::Id::new("workspace-board");
        h.ctx.data_mut(|d| d.insert_persisted(id, state));
        h.state_mut().board_search = "card".into();
        cards(&mut h, root.path(), 3);
        let clear = h.get_by_label("Clear search").rect();
        let level = |rect: &egui::Rect| rect.y_range().contains(clear.center().y);
        let fields = h.get_all_by_role(egui::accesskit::Role::TextInput);
        let field = fields.map(|field| field.rect()).find(level).unwrap();
        let mut end = field.right();
        for name in ["Clear search", "Board settings", "Close"] {
            let mut buttons = h.get_all_by_label(name).map(|button| button.rect());
            let button = buttons.find(level).unwrap();
            assert!(button.left() >= end, "{name}: {button:?} after {end}");
            end = button.right();
        }
        Ok(())
    }

    #[test]
    fn cards_out_of_sight_are_not_laid_out() -> std::io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let mut frames = vec![];
        for count in [100, 400] {
            cards(&mut h, root.path(), count);
            // A screen reader reaches the buttons of every card.
            assert_eq!(h.get_all_by_label("Project icon · project").count(), count);
            let ctx = h.ctx.clone();
            ctx.disable_accesskit();
            for _ in 0..3 {
                let input = h.input().clone();
                let _ = ctx.run(input, |ctx| h.state_mut().show(ctx));
            }
            frames.push(ctx.fonts(|fonts| fonts.num_galleys_in_cache()));
            ctx.enable_accesskit();
        }
        assert!(frames[1] < frames[0] + 10, "{frames:?}");
        Ok(())
    }

    #[test]
    fn the_tab_key_goes_through_the_cards_out_of_sight() -> std::io::Result<()> {
        use egui_kittest::kittest::{NodeT, Queryable};
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        cards(&mut h, root.path(), 60);
        h.get_by_label("card-10, project").focus();
        h.run_steps(2);
        let end = h.get_by_label("card-50, project");
        let above = h.get_by_label("card-49, project").rect();
        let icon = h
            .get_all_by_label("Project icon · project")
            .find(|icon| above.contains(icon.rect().center()))
            .unwrap();
        let (end, icon) = (end.accesskit_node().id(), icon.accesskit_node().id());
        let ctx = h.ctx.clone();
        ctx.disable_accesskit();
        let mut run = |event| {
            let mut input = h.input().clone();
            input.events = vec![event];
            for _ in 0..3 {
                let _ = ctx.run(input.clone(), |ctx| h.state_mut().show(ctx));
                input.events.clear();
            }
            let focus = ctx.memory(|m| m.focused()).unwrap();
            let rect = ctx.read_response(focus).unwrap().rect;
            (egui::accesskit::NodeId(focus.value()), rect.center().y)
        };
        let tab = |modifiers| egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        // Each card and its project's icon.
        for _ in 0..79 {
            run(tab(egui::Modifiers::NONE));
        }
        let (focus, y) = run(tab(egui::Modifiers::NONE));
        assert_eq!(focus, end);
        assert!((0.0..800.0).contains(&y), "{y}");
        // Back from a card that was scrolled away is the icon of the one above it.
        run(egui::Event::PointerMoved(pos2(170.0, 400.0)));
        for _ in 0..10 {
            run(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, 100_000.0),
                modifiers: egui::Modifiers::NONE,
            });
        }
        let (focus, y) = run(egui::Event::PointerMoved(pos2(170.0, 401.0)));
        assert_eq!(focus, end);
        assert!(y > 800.0, "{y}");
        assert_eq!(run(tab(egui::Modifiers::SHIFT)).0, icon);
        Ok(())
    }

    #[test]
    fn a_long_column_scrolls_below_its_header() -> std::io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        cards(&mut h, root.path(), 60);
        let last = "card-59, project";
        let header = h.get_by_label("No status  60").rect();
        assert!(h.get_by_label(last).rect().top() > 800.0);
        let over = header.center() + vec2(0.0, 200.0);
        h.input_mut().events.extend([
            egui::Event::PointerMoved(over),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -100_000.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        h.run_steps(4);
        let shown = h.get_by_label(last).rect();
        assert!(shown.top() > over.y && shown.bottom() < 800.0, "{shown:?}");
        assert_eq!(h.get_by_label("No status  60").rect(), header);
        let boxed = |h: &mut egui_kittest::Harness<'_, Desktop>, from: egui::Pos2, by| {
            let to = from + by;
            for (pos, pressed) in [
                (from, Some(true)),
                (from + by / 2.0, None),
                (to, None),
                (to, Some(false)),
            ] {
                let events = &mut h.input_mut().events;
                events.push(egui::Event::PointerMoved(pos));
                events.extend(pressed.map(|pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }));
                h.run_steps(1);
            }
            h.state().board_selected.len()
        };
        // A box over the header takes none of the cards that are now behind it.
        assert_eq!(boxed(&mut h, header.center(), vec2(30.0, 6.0)), 0);
        let beside = pos2(shown.left() - 4.0, over.y);
        let taken = boxed(&mut h, beside, vec2(60.0, 80.0));
        assert!((2..5).contains(&taken), "{taken}");
        Ok(())
    }

    #[test]
    fn a_card_is_pinned_let_go_and_selected_from_its_menu_by_keys() -> std::io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        h.state_mut().board_open = true;
        h.run_steps(3);
        let card = h.state().regions.card.unwrap();
        let path = h.state().workspace.clone().unwrap();
        let choose = |h: &mut egui_kittest::Harness<'_, Desktop>, entry: &str| {
            h.ctx.memory_mut(|m| m.request_focus(card));
            h.run_steps(2);
            h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
            h.run_steps(4);
            h.get_by_label(entry).focus();
            h.run_steps(2);
            h.key_press(egui::Key::Enter);
            h.run_steps(4);
            // The menu says it once it is saved.
            crate::job::calm::settle(h);
        };
        choose(&mut h, "Pin");
        choose(&mut h, "Unpin");
        choose(&mut h, "Pin");
        choose(&mut h, "Select");
        assert!(h.state().board_selected.contains(&path));
        choose(&mut h, "Deselect");
        assert!(h.state().board_selected.is_empty());
        // Escape closes the menu, and only then the board.
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
        h.run_steps(4);
        for (menu, board) in [(false, true), (false, false)] {
            h.key_press(egui::Key::Escape);
            h.run_steps(4);
            assert_eq!(egui::Popup::is_any_open(&h.ctx), menu);
            assert_eq!(h.state().board_open, board);
        }
        Ok(())
    }

    #[test]
    fn escape_in_a_field_beside_the_board_leaves_it_open() -> std::io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        // Wide enough for the board and the right sidebar.
        h.set_size(vec2(1900.0, 900.0));
        h.state_mut().board_open = true;
        h.state_mut().search.find();
        h.run_steps(5);
        assert!(h.ctx.wants_keyboard_input());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.state().board_open);
        // Nor does it get the Escape that closes a menu of the sidebar, which is drawn first.
        let sidebar = egui::Id::new("project-navigation");
        let sidebar = PanelState::load(&h.ctx, sidebar).unwrap().rect;
        h.get_all_by_label_contains("project")
            .filter(|node| sidebar.contains(node.rect().center()))
            .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .unwrap()
            .click_secondary();
        h.run_steps(4);
        assert!(egui::Popup::is_any_open(&h.ctx));
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(!egui::Popup::is_any_open(&h.ctx));
        assert!(h.state().board_open);
        Ok(())
    }

    #[test]
    fn the_board_leaves_room_in_a_narrow_window() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        h.state_mut().right_sidebar_open = false;
        for (width, room) in [(1000.0, 300.0), (640.0, 40.0), (1000.0, 300.0)] {
            h.set_size(vec2(width, 700.0));
            cards(&mut h, root.path(), 8);
            let id = egui::Id::new("workspace-board");
            let board = PanelState::load(&h.ctx, id).unwrap().rect;
            assert!(width - board.right() >= room, "{width} {board:?}");
        }
        Ok(())
    }

    #[test]
    fn columns_are_the_known_statuses_and_then_the_others_in_use() {
        let item = |status: Option<&str>| Item {
            project_index: 0,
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
            pinned: false,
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
                    .map_or_else(|| "No status".to_owned(), status_label)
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
