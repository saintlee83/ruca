use super::*;
use crate::{checks_panel::Status, shortcuts};
use eframe::egui::Response;

#[cfg(test)]
mod tests;

/// The payload of a tab being dragged along the activity bar.
#[derive(Clone, Copy)]
struct ActivityDrag(&'static str);

fn activity_button(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(36.0, HEADER_HEIGHT), Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, active, label));
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.ctx());
        let hot = response.hovered() || response.has_focus();
        // Orca's E′: the selected tab as a 28-point pill, like the strip's.
        let pill = Rect::from_center_size(rect.center(), vec2(28.0, 28.0));
        if active {
            ui.painter()
                .rect_filled(pill, theme::CARD_RADIUS, p.tab_active);
        } else if hot {
            ui.painter()
                .rect_filled(pill, theme::CARD_RADIUS, p.pill_hover());
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
            icon,
            if active || hot {
                p.foreground
            } else {
                p.muted_foreground
            },
        );
    }
    response
}

enum Edit {
    Move(&'static str, &'static str),
    Hide(&'static str),
    Show(&'static str),
    Side(bool),
    Reset,
}

struct LayoutItems {
    visible: Vec<Item>,
    hidden: Vec<Item>,
    strip: Vec<Item>,
    overflow: Vec<Item>,
    side: bool,
}

impl LayoutItems {
    fn new(
        settings: &crate::state::Settings,
        items: Vec<Item>,
        active: Activity,
        side: bool,
        room: usize,
    ) -> Self {
        let (visible, hidden): (Vec<Item>, Vec<Item>) = arranged(items, &settings.activity_order)
            .into_iter()
            .partition(|item| !settings.activity_hidden.iter().any(|h| h == item.4));
        // A shortcut may open a hidden tab. Preserve both the preference
        // and the route back to the currently displayed panel under More.
        let hidden_active = hidden.iter().copied().find(|item| item.0 == active);
        let reserve = hidden_active.is_some() || visible.len() > room;
        let count = room.saturating_sub(usize::from(reserve)).min(visible.len());
        let mut strip = visible[..count].to_vec();
        if count > 0
            && let Some(current) = visible[count..].iter().find(|i| i.0 == active)
        {
            strip[count - 1] = *current;
        }
        let overflow = visible
            .iter()
            .copied()
            .filter(|i| !strip.iter().any(|s| s.0 == i.0))
            .chain(hidden_active)
            .collect();
        Self {
            visible,
            hidden,
            strip,
            overflow,
            side,
        }
    }

    fn menu(&self, ui: &mut Ui, at: Option<usize>, edit: &mut Option<Edit>) {
        if let Some(at) = at {
            let key = self.strip[at].4;
            let dirs = if self.side {
                ["Move up", "Move down"]
            } else {
                ["Move left", "Move right"]
            };
            for (label, to) in [(dirs[0], at.checked_sub(1)), (dirs[1], Some(at + 1))] {
                let neighbour = to.and_then(|idx| self.strip.get(idx));
                if ui
                    .add_enabled(neighbour.is_some(), egui::Button::new(label))
                    .clicked()
                    && let Some(other) = neighbour
                {
                    *edit = Some(Edit::Move(key, other.4));
                }
            }
            if self.visible.len() > 1 && ui.button("Hide").clicked() {
                *edit = Some(Edit::Hide(key));
            }
            ui.separator();
        }
        for item in &self.hidden {
            if ui.button(format!("Show {}", item.2)).clicked() {
                *edit = Some(Edit::Show(item.4));
            }
        }
        if ui.button("Reset tab order").clicked() {
            *edit = Some(Edit::Reset);
        }
        ui.separator();
        ui.weak("Activity Bar Position");
        for (side, name) in [(false, "Top"), (true, "Side")] {
            if ui.radio(side == self.side, name).clicked() {
                *edit = Some(Edit::Side(side));
            }
        }
        if edit.is_some() {
            ui.close();
        }
    }

    fn apply(&self, app: &mut Desktop, edit: Edit) {
        match edit {
            Edit::Move(source, target) => {
                // Only the strip slots can move. Hidden tabs, tabs under
                // More, and Git-only tabs in a folder keep their places.
                let mut keys: Vec<_> = self.strip.iter().map(|i| i.4).collect();
                let (Some(from), Some(to)) = (
                    keys.iter().position(|k| *k == source),
                    keys.iter().position(|k| *k == target),
                ) else {
                    return;
                };
                let moved = keys.remove(from);
                keys.insert(to, moved);
                let mut reordered = keys.into_iter();
                let folder = app.has_folder_tools()
                    || app
                        .settings
                        .activity_order
                        .iter()
                        .any(|key| key == "attached-worktrees");
                app.settings.activity_order = arranged(
                    app.activity_items(true, folder),
                    &app.settings.activity_order,
                )
                .into_iter()
                .map(|item| {
                    if self.strip.iter().any(|i| i.4 == item.4) {
                        reordered.next().unwrap_or(item.4).to_owned()
                    } else {
                        item.4.to_owned()
                    }
                })
                .collect();
            }
            Edit::Hide(key) => {
                let Some(at) = self.visible.iter().position(|item| item.4 == key) else {
                    return;
                };
                let Some(next) = self
                    .visible
                    .get(at + 1)
                    .or_else(|| at.checked_sub(1).and_then(|i| self.visible.get(i)))
                else {
                    return;
                };
                if self.visible[at].0 == app.activity {
                    app.show_activity(next.0);
                }
                app.settings.activity_hidden.push(key.to_owned());
            }
            Edit::Show(key) => app.settings.activity_hidden.retain(|h| h != key),
            Edit::Reset => {
                app.settings.activity_order.clear();
                app.settings.activity_hidden.clear();
            }
            Edit::Side(side) => app.settings.activity_bar_side = side,
        }
    }
}

impl Desktop {
    pub(super) fn activity_bar(
        &mut self,
        ui: &mut Ui,
        git: bool,
        checks: Option<Status>,
        side: bool,
    ) {
        let room = if side {
            ui.available_height() / HEADER_HEIGHT
        } else {
            ui.available_width() / (36.0 + ui.spacing().item_spacing.x)
        };
        let tabs = LayoutItems::new(
            &self.settings,
            self.activity_items(git, self.has_folder_tools()),
            self.activity,
            side,
            room.floor().max(1.0) as usize,
        );
        let (mut edit, mut picked) = (None, None);
        for (at, (activity, icon, label, command, key)) in tabs.strip.iter().copied().enumerate() {
            let active = self.activity == activity;
            let indicator = checks.filter(|_| activity == Activity::Checks);
            let label = indicator.map_or(label, Status::label);
            let needs = if activity == Activity::BotHome {
                self.bot_needs()
            } else {
                0
            };
            let counted = format!("{label} · Needs you · {needs}");
            let label = if needs > 0 { &counted } else { label };
            let response = activity_button(ui, icon, label, active);
            if let Some(dot) = indicator {
                dot.paint(ui, response.rect, active);
            }
            if needs > 0 {
                let at = response.rect.center() + vec2(8.0, -8.0);
                let ink = theme::palette(ui.ctx()).status_warning;
                ui.painter().circle_filled(at, 3.0, ink);
            }
            if response.drag_started() {
                response.dnd_set_drag_payload(ActivityDrag(key));
            }
            if let Some(dragged) = response.dnd_release_payload::<ActivityDrag>()
                && dragged.0 != key
            {
                edit = Some(Edit::Move(dragged.0, key));
            }
            response.context_menu(|ui| tabs.menu(ui, Some(at), &mut edit));
            let tip = command.map_or_else(
                || label.to_owned(),
                |command| shortcuts::tip(ui.ctx(), &self.settings.shortcuts, label, command),
            );
            if response.on_hover_text(tip).clicked() {
                picked = Some(activity);
            }
        }
        if !tabs.overflow.is_empty() {
            let more = controls::small_icon_button(ui, Icon::Ellipsis, "More sidebar tabs");
            let overflow =
                checks.filter(|_| tabs.overflow.iter().any(|item| item.0 == Activity::Checks));
            if let Some(dot) = overflow
                && dot != Status::Passing
            {
                dot.paint(ui, more.rect, false);
            }
            more.context_menu(|ui| tabs.menu(ui, None, &mut edit));
            egui::Popup::menu(&more)
                .id(more.id.with("more"))
                .show(|ui| {
                    for (activity, _, label, ..) in tabs.overflow.iter().copied() {
                        let status = overflow.filter(|_| activity == Activity::Checks);
                        if ui
                            .selectable_label(
                                activity == self.activity,
                                status.map_or(label, Status::label),
                            )
                            .clicked()
                        {
                            picked = Some(activity);
                            ui.close();
                        }
                    }
                });
        }
        if side {
            let rest = ui.available_rect_before_wrap();
            ui.interact(rest, ui.id().with("activity-space"), Sense::click())
                .context_menu(|ui| tabs.menu(ui, None, &mut edit));
        }
        if let Some(activity) = picked {
            self.show_activity(activity);
        }
        if let Some(edit) = edit {
            tabs.apply(self, edit);
            ui.ctx().request_repaint();
        }
    }
}
