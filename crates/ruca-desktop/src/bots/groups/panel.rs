//! The right sidebar's Home and Chats tabs beside a group's room: its members, the items they
//! work on and its threads. An item opened here is the one on its bot's own Home, so a
//! half-typed reply stays with it.
use super::{
    super::{
        manage::{self, Row as Item},
        panel::{Home, no_match},
    },
    *,
};
use std::collections::HashMap;

/// What a group's Home shows; each starts on the group's own items.
#[derive(Default)]
pub(in crate::bots) struct Views(HashMap<Uuid, View>);

#[derive(Default)]
struct View {
    everywhere: bool,
    /// Lists only the items that wait for the owner.
    needs_only: bool,
    /// The members whose items are listed, all of them when none is picked.
    bots: BTreeSet<Uuid>,
    /// The member whose open item is on show.
    item: Option<Uuid>,
}

fn title(ui: &mut Ui, name: &str) {
    ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
}

impl Desktop {
    fn panel_group(&self) -> Option<usize> {
        let shown = self.bot_list.panel.shown()?;
        let groups = &self.bot_list.groups.rows;
        groups.iter().position(|row| row.id == shown)
    }

    /// What the members of the group beside the room need, or none without one.
    pub(in crate::bots) fn group_needs(&self) -> Option<u64> {
        let group = &self.bot_list.groups.rows[self.panel_group()?].group;
        let members = self.bot_list.rows.iter();
        let members = members.filter(|bot| group.members.contains(&bot.bot.id.to_string()));
        Some(members.map(|bot| bot.needs).sum())
    }

    /// Draws a group's Home. False when a bot's tabs show instead.
    pub(in crate::bots) fn group_home(&mut self, ui: &mut Ui) -> bool {
        self.group_tab(ui, |app, ui, at| {
            let needs = app.group_needs().unwrap_or_default();
            let Catalog {
                rows: bots,
                panel,
                groups,
                ..
            } = &mut app.bot_list;
            let row = &groups.rows[at];
            let members: Vec<&Listed> = row
                .group
                .members
                .iter()
                .filter_map(|id| bots.iter().find(|bot| bot.bot.id.to_string() == *id))
                .collect();
            let mut wrote = false;
            for bot in &members {
                let home = panel.homes.entry(bot.bot.id).or_insert_with(Home::new);
                wrote |= home.poll(ui.ctx(), &app.sessions, bot.bot.id);
            }
            let view = panel.groups.0.entry(row.id).or_default();
            if let Some(bot) = view
                .item
                .and_then(|id| members.iter().find(|bot| bot.bot.id == id))
                && let Some(home) = panel.homes.get_mut(&bot.bot.id)
                && home.showing()
            {
                let names: Vec<_> = bots
                    .iter()
                    .map(|bot| (bot.bot.id, bot.bot.role.name.clone()))
                    .collect();
                ui.weak(&bot.bot.role.name);
                let asked = home.ui(ui, &app.sessions, bot, &names);
                if wrote {
                    app.bot_list.invalidate();
                }
                return asked;
            }
            view.item = None;
            let mut asked = None;
            ui.weak(match (needs, row.working.len()) {
                (0, 0) => "Nothing under way".to_owned(),
                (needs, 0) => format!("{needs} need you"),
                (0, working) => format!("{working} working"),
                (needs, working) => format!("{needs} need you · {working} working"),
            });
            let list = egui::ScrollArea::vertical()
                .id_salt("group-home")
                .auto_shrink([false, false]);
            list.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Members").strong());
                    let manage = Icon::named("Users");
                    if controls::small_icon_button(ui, manage, "Manage members…").clicked() {
                        asked = Some(super::super::Ask::Group(Ask::Members(row.id)));
                    }
                });
                if members.is_empty() {
                    ui.weak("No bots in this group");
                }
                for bot in &members {
                    let name = match bot.needs {
                        0 => bot.bot.role.name.clone(),
                        needs => format!("{} · {needs} need you", bot.bot.role.name),
                    };
                    let button = ui.add(egui::Button::new(name).frame(false).truncate());
                    if button.on_hover_text("Open this bot’s chat").clicked() {
                        let visit = Visit::home(bot.bot.id, bot.bot.cwd.clone());
                        asked = Some(super::super::Ask::Visit(visit));
                    }
                }
                ui.add_space(8.);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Items").strong());
                    ui.selectable_value(&mut view.everywhere, false, "This group");
                    ui.selectable_value(&mut view.everywhere, true, "Everywhere")
                        .on_hover_text("Everything its bots work on, from any chat");
                });
                view.bots
                    .retain(|id| members.iter().any(|bot| bot.bot.id == *id));
                let View {
                    everywhere,
                    needs_only,
                    bots: only,
                    ..
                } = view;
                let homes = &panel.homes;
                // What the group works on, before the filters by bot and by need.
                let items = |bot: &Listed| {
                    let items = homes[&bot.bot.id]
                        .items()
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let here = |item: &&Item| *everywhere || row.chats.contains(&item.chat);
                    items.iter().filter(here).collect::<Vec<_>>()
                };
                let filtering = *needs_only || !only.is_empty();
                if filtering || members.iter().any(|bot| !items(bot).is_empty()) {
                    ui.horizontal_wrapped(|ui| {
                        let label = match only.len() {
                            0 => "All bots".to_owned(),
                            1 => "1 bot".to_owned(),
                            bots => format!("{bots} bots"),
                        };
                        let button = ui.button(label).on_hover_text("Whose items are listed");
                        egui::Popup::menu(&button)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| {
                                for bot in &members {
                                    let id = bot.bot.id;
                                    let mut on = only.contains(&id);
                                    let label =
                                        format!("{} · {}", bot.bot.role.name, items(bot).len());
                                    if ui.checkbox(&mut on, label).changed() && !only.remove(&id) {
                                        only.insert(id);
                                    }
                                }
                            });
                        let of = members
                            .iter()
                            .filter(|bot| only.is_empty() || only.contains(&bot.bot.id));
                        let more = of.clone().any(|bot| homes[&bot.bot.id].more_open());
                        let of = of.flat_map(|bot| items(bot));
                        manage::needs_only(ui, needs_only, of, more);
                    });
                }
                let mut any = false;
                let mut loading = false;
                for bot in &members {
                    match panel.homes[&bot.bot.id].items() {
                        Ok(items) => loading |= items.is_none(),
                        Err(error) => {
                            let name = &bot.bot.role.name;
                            let ink = theme::palette(ui.ctx()).destructive;
                            ui.colored_label(ink, format!("Couldn’t read {name}’s items. {error}"));
                        }
                    }
                }
                let mut open = None;
                for (status, start) in super::super::panel::GROUPS {
                    let items: Vec<_> = members
                        .iter()
                        .filter(|bot| only.is_empty() || only.contains(&bot.bot.id))
                        .flat_map(|bot| items(bot).into_iter().map(move |item| (*bot, item)))
                        .filter(|(_, item)| {
                            item.group == status && (!*needs_only || item.needs_owner())
                        })
                        .collect();
                    if items.is_empty() {
                        continue;
                    }
                    any = true;
                    egui::CollapsingHeader::new(format!("{status} · {}", items.len()))
                        .id_salt(status)
                        .default_open(start)
                        .show_unindented(ui, |ui| {
                            for (bot, item) in items {
                                let name = &bot.bot.role.name;
                                let title = format!("#{} · {} · {name}", item.number, item.title);
                                let line = egui::Button::new(&title).frame(false).truncate();
                                if ui.add(line).on_hover_text(&title).clicked() {
                                    open = Some((bot.bot.id, item.number));
                                }
                            }
                        });
                }
                if !any && loading {
                    crate::motion::spinner(ui);
                } else if !any && filtering {
                    let more = members
                        .iter()
                        .filter(|bot| only.is_empty() || only.contains(&bot.bot.id))
                        .map(|bot| &homes[&bot.bot.id])
                        .any(|home| home.more_open() || !*needs_only && home.has_more());
                    if no_match(ui, more) {
                        *needs_only = false;
                        only.clear();
                    }
                } else if !any && view.everywhere {
                    ui.weak("No items yet.");
                } else if !any && !members.is_empty() {
                    ui.weak("No items from this group yet");
                    if ui.button("Show everywhere").clicked() {
                        view.everywhere = true;
                    }
                }
                let older = members.iter().map(|bot| bot.bot.id);
                let older: Vec<_> = older.filter(|id| panel.homes[id].has_more()).collect();
                if !older.is_empty() && ui.button("Show more items").clicked() {
                    for id in older {
                        if let Some(home) = panel.homes.get_mut(&id) {
                            home.read_more();
                        }
                    }
                }
                if let Some((bot, number)) = open
                    && let Some(home) = panel.homes.get_mut(&bot)
                {
                    home.open(ui.ctx(), &app.sessions, bot, number);
                    view.item = Some(bot);
                }
            });
            if wrote {
                app.bot_list.invalidate();
            }
            asked
        })
    }

    /// Draws a group's threads. False when a bot's tabs show instead.
    pub(in crate::bots) fn group_chats(&mut self, ui: &mut Ui) -> bool {
        let open = self.front_room();
        self.group_tab(ui, |app, ui, at| {
            let groups = &app.bot_list.groups;
            let row = &groups.rows[at];
            let p = theme::palette(ui.ctx());
            let mut asked = None;
            let new = ui.add_enabled(groups.change.is_none(), egui::Button::new("New thread"));
            if new.clicked() {
                asked = Some(super::super::Ask::Group(Ask::NewThread(row.id)));
            }
            egui::ScrollArea::vertical()
                .id_salt("group-chats")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let threads = row.threads.iter();
                    let threads = threads.map(|(id, thread)| (*id, thread.title.as_str()));
                    let main = std::iter::once((row.id, row.group.name.as_str()));
                    for (room, title) in main.chain(threads) {
                        let mark = row.mark(ui, Some(room), open);
                        let (rect, response) =
                            controls::row(ui, 26., open == Some(room), true, fill(&p), title);
                        if ui.is_rect_visible(rect) {
                            label(ui, &p, rect, 8., title, mark.map(|mark| mark.ink(&p)));
                        }
                        let response = match mark {
                            Some(mark) => response.on_hover_text(mark.text()),
                            None => response,
                        };
                        if response.clicked() {
                            asked = Some(super::super::Ask::Group(Ask::Open {
                                group: row.id,
                                room,
                                title: title.to_owned(),
                            }));
                        }
                    }
                });
            asked
        })
    }

    fn group_tab(
        &mut self,
        ui: &mut Ui,
        show: impl FnOnce(&mut Self, &mut Ui, usize) -> Option<super::super::Ask>,
    ) -> bool {
        let Some(at) = self.panel_group() else {
            return false;
        };
        let asked = egui::Frame::new()
            .inner_margin(8)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.;
                ui.set_width(ui.available_width());
                title(ui, &self.bot_list.groups.rows[at].group.name);
                let id = self.bot_list.groups.rows[at].id;
                ui.push_id(id, |ui| show(self, ui, at)).inner
            })
            .inner;
        if let Some(asked) = asked {
            self.bot_action(ui.ctx(), asked);
        }
        true
    }
}

#[cfg(test)]
mod tests;
