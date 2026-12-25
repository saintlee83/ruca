use super::{
    Ask, Catalog, Desktop, Icon, Preferences, Visit,
    catalog::{Listed, Show, Sort, requires_attention, unread, working},
    controls, icons, theme,
};
use crate::theme::Palette;
use eframe::egui::{
    self, Align, Label, Layout, Rect, RichText, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ruca_sessions::{Uuid, chat::bots::inbox::Entry};

impl Desktop {
    pub(crate) fn bots_section(&mut self, ui: &mut Ui, p: &Palette) {
        if !self.settings.bots.enabled {
            return;
        }
        self.bot_list.refresh(ui.ctx(), &self.sessions);
        let mut asked = None;
        let searching = self.bot_list.search.is_some();
        ui.add_space(if self.settings.bots.above_projects {
            4.
        } else {
            10.
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            let folded = self.settings.bots_folded;
            if controls::small_icon_button(
                ui,
                if folded {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                if folded {
                    "Expand bots"
                } else {
                    "Collapse bots"
                },
            )
            .clicked()
            {
                self.settings.bots_folded = !folded;
            }
            let title = ui.add(
                Label::new(RichText::new("Bots").size(12.).color(p.muted_foreground))
                    .selectable(false)
                    .sense(Sense::click()),
            );
            controls::name_button(&title, "Bots", "");
            if title.clicked() {
                self.settings.bots_folded = !folded;
            }
            title.context_menu(|ui| self.bot_options(ui, &mut asked));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = controls::small_icon_button(ui, Icon::Plus, "New bot or group");
                egui::Popup::menu(&add).show(|ui| {
                    if controls::menu_item(ui, Icon::Plus, "New bot").clicked() {
                        asked = Some(Ask::Create(None));
                    }
                    if controls::menu_item(ui, Icon::Download, "Import bot…").clicked() {
                        asked = Some(Ask::Import);
                    }
                    let pair = self.bot_list.rows.len() > 1;
                    if ui
                        .add_enabled(
                            pair,
                            controls::menu_row(ui, Icon::named("Users"), "New group"),
                        )
                        .on_disabled_hover_text("A group needs 2 or more bots.")
                        .clicked()
                    {
                        asked = Some(Ask::Group(super::groups::Ask::Create));
                    }
                });
                let options = controls::small_icon_button(ui, Icon::Sliders, "Bot options");
                let prefs = &self.settings.bots;
                if prefs.show != Show::All || prefs.workspace_only || prefs.hide_paused {
                    ui.painter().circle_filled(
                        options.rect.right_top() + vec2(-3., 3.),
                        2.5,
                        p.primary,
                    );
                }
                egui::Popup::menu(&options)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| self.bot_options(ui, &mut asked));
                if controls::small_icon_button(ui, Icon::Search, "Search bots").clicked() {
                    self.settings.bots_folded = false;
                    if self.bot_list.search.take().is_none() {
                        self.bot_list.search = Some(String::new());
                    }
                }
            });
        });
        if !self.settings.bots_folded {
            self.bot_rows(ui, p, &mut asked, !searching);
        }
        if let Some(asked) = asked {
            self.bot_action(ui.ctx(), asked);
        }
    }

    fn bot_options(&mut self, ui: &mut Ui, asked: &mut Option<Ask>) {
        ui.set_min_width(202.);
        let prefs = &mut self.settings.bots;
        ui.weak("Sort by");
        for (sort, label) in [
            (Sort::Manual, "Manual"),
            (Sort::Activity, "Agent Activity"),
            (Sort::Recent, "Recent activity"),
            (Sort::Name, "Name"),
            (Sort::Created, "Newest first"),
        ] {
            let response = ui.selectable_value(&mut prefs.sort, sort, label);
            if sort == Sort::Manual {
                response.on_hover_text("Drag bot rows to arrange them. New bots appear first.");
            } else if sort == Sort::Activity {
                response
                    .on_hover_text("Bots needing attention first, then unread and working bots.");
            }
        }
        ui.separator();
        ui.weak("Show");
        for show in [
            Show::All,
            Show::Awake,
            Show::Working,
            Show::Unread,
            Show::Attention,
        ] {
            ui.selectable_value(&mut prefs.show, show, show.label());
        }
        ui.checkbox(&mut prefs.workspace_only, "Current workspace only");
        ui.checkbox(&mut prefs.hide_paused, "Hide paused bots");
        ui.separator();
        let label = if prefs.above_projects {
            "Move below Projects"
        } else {
            "Move above Projects"
        };
        if controls::menu_item(
            ui,
            if prefs.above_projects {
                Icon::ArrowDown
            } else {
                Icon::ArrowUp
            },
            label,
        )
        .clicked()
        {
            prefs.above_projects = !prefs.above_projects;
            ui.close();
        }
        if controls::menu_item(ui, Icon::Refresh, "Refresh bots").clicked() {
            self.bot_list.invalidate();
            ui.close();
        }
        if controls::menu_item(ui, Icon::Settings, "Bot settings").clicked() {
            *asked = Some(Ask::Settings);
            ui.close();
        }
    }

    fn bot_rows(&mut self, ui: &mut Ui, p: &Palette, asked: &mut Option<Ask>, focus_search: bool) {
        if let Some(text) = &mut self.bot_list.search {
            let close = ui
                .horizontal(|ui| {
                    let id = egui::Id::new("bot-search");
                    let input = ui.add(
                        egui::TextEdit::singleline(text)
                            .id(id)
                            .desired_width((ui.available_width() - 34.).max(50.))
                            .hint_text("Search bots and chats"),
                    );
                    // A fast press and release can arrive together. Give the
                    // field focus after it has processed the outside click.
                    if focus_search {
                        input.request_focus();
                    }
                    controls::small_icon_button(ui, Icon::Close, "Close bot search").clicked()
                        || ((input.has_focus() || input.lost_focus())
                            && ui.input(|i| i.key_pressed(egui::Key::Escape)))
                })
                .inner;
            if close {
                self.bot_list.search = None;
            }
        }
        if let Some(error) = self.bot_list.error.as_ref() {
            ui.colored_label(p.destructive, "Could not load bots")
                .on_hover_text(error);
            if ui.small_button("Retry").clicked() {
                self.bot_list.invalidate();
            }
            return;
        }
        if self.bot_list.loading() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.));
                ui.weak("Loading bots…");
            });
            return;
        }
        if self.bot_list.rows.is_empty() {
            ui.label(
                RichText::new("No bots yet.")
                    .size(12.)
                    .color(p.muted_foreground),
            );
            if !self.settings.bots.skip_intro {
                let preferred = self.preferred_bot_provider();
                let intro = egui::Frame::new()
                    .corner_radius(7)
                    .fill(p.wash(0.04))
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("Give a local agent a role and a workspace.").size(12.),
                        );
                        ui.add_space(5.);
                        ui.horizontal_wrapped(|ui| {
                            let label = preferred.map_or_else(
                                || "Set up a bot".to_string(),
                                |agent| format!("New {agent:?} bot"),
                            );
                            if ui.small_button(label).clicked() {
                                *asked = Some(Ask::Create(preferred));
                            }
                            if ui.small_button("Import from another app").clicked() {
                                *asked = Some(Ask::Import);
                            }
                            if ui.small_button("Skip").clicked() {
                                self.settings.bots.skip_intro = true;
                            }
                        });
                    });
                intro.response.context_menu(|ui| {
                    if ui.button("Hide introduction").clicked() {
                        self.settings.bots.skip_intro = true;
                        ui.close();
                    }
                });
            }
            return;
        }
        let active = self.workspace.as_deref();
        let groups =
            self.bot_list
                .shown_groups(&self.settings.bots, &self.settings.hidden_bots, active);
        let shown = self
            .bot_list
            .filtered(&self.settings.bots, &self.settings.hidden_bots, active);
        let prefs = &self.settings.bots;
        let paused = if prefs.hide_paused {
            let all = Preferences {
                hide_paused: false,
                ..prefs.clone()
            };
            let all = self
                .bot_list
                .filtered(&all, &self.settings.hidden_bots, active);
            all.len() - shown.len()
        } else {
            0
        };
        let nothing = shown.is_empty() && groups.is_empty();
        let searching = self
            .bot_list
            .search
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty());
        if paused > 0 && (nothing || searching) {
            ui.horizontal_wrapped(|ui| {
                ui.weak(match (searching, paused) {
                    (false, _) => "Paused bots are hidden.".to_owned(),
                    (true, 1) => "1 paused match".to_owned(),
                    (true, count) => format!("{count} paused matches"),
                });
                if ui.small_button("Show paused bots").clicked() {
                    self.settings.bots.hide_paused = false;
                }
            });
        } else if nothing {
            if self.bot_list.visible(&self.settings).next().is_none() {
                ui.weak("All bots are hidden.");
                if ui.small_button("Manage hidden bots").clicked() {
                    *asked = Some(Ask::Settings);
                }
            } else {
                ui.weak("No matching bots.");
                if ui.small_button("Clear bot filters").clicked() {
                    self.bot_list.search = None;
                    self.settings.bots.show = Show::All;
                    self.settings.bots.workspace_only = false;
                }
            }
        }
        let current_chat = self.front_chat();
        let Catalog {
            rows,
            expanded,
            pictures,
            ..
        } = &mut self.bot_list;
        let now = crate::sidebar::now_ms();
        let mut moved = None;
        for &index in &shown {
            let item = &rows[index];
            let bot = &item.bot;
            ui.push_id(("bot-row", bot.id), |ui| {
                if let Some((_, name)) = self.renaming_bot.as_mut().filter(|(id, _)| *id == bot.id)
                {
                    let field =
                        ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    controls::name(&field, "Bot name");
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.renaming_bot = None;
                    } else if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        *asked = Some(Ask::Rename(bot.id, name.trim().to_owned()));
                    } else if field.lost_focus() {
                        self.renaming_bot = None;
                    } else {
                        field.request_focus();
                    }
                    return;
                }
                let (rect, row) = controls::row(
                    ui,
                    28.,
                    false,
                    true,
                    controls::RowFill {
                        hover: p.hover(p.worktree_sidebar),
                        current: p.worktree_sidebar_accent,
                    },
                    &bot.role.name,
                );
                let row = if self.settings.bots.sort == Sort::Manual {
                    let row = row.interact(Sense::click_and_drag());
                    if let Some(placement) = super::order::Move::pointer(ui, &row, bot.id) {
                        moved = Some(placement);
                    }
                    row
                } else {
                    row
                };
                if ui.is_rect_visible(rect) {
                    let mark = Rect::from_center_size(
                        pos2(rect.left() + 14., rect.center().y),
                        vec2(18., 18.),
                    );
                    pictures
                        .get_mut()
                        .paint(ui, &self.sessions, bot, mark, p.foreground);
                    let mut right = rect.right() - 8.;
                    if let Some(status) = item.status() {
                        let ink = match status {
                            "Needs attention" | "Unavailable" => p.destructive,
                            "Working" => p.status_warning,
                            "Paused" => p.muted_foreground,
                            _ => p.unread,
                        };
                        let tag =
                            controls::truncated(ui, status, theme::sans(11.), ink, f32::INFINITY);
                        if right - rect.left() - tag.size().x > 92. {
                            right -= tag.size().x;
                            ui.painter().galley(
                                pos2(right, rect.center().y - tag.size().y / 2.),
                                tag,
                                ink,
                            );
                            right -= 7.;
                        } else {
                            ui.painter()
                                .circle_filled(pos2(right - 3., rect.center().y), 3.5, ink);
                            right -= 13.;
                        }
                    }
                    controls::text(
                        ui,
                        pos2(rect.left() + 29., rect.center().y),
                        right - rect.left() - 29.,
                        &bot.role.name,
                        theme::sans(13.),
                        if bot.paused {
                            p.muted_foreground
                        } else {
                            p.foreground
                        },
                    );
                }
                let hint = format!(
                    "{}\n{}\n{}",
                    bot.role.purpose,
                    item.description(),
                    item.error
                        .as_deref()
                        .or_else(|| item.status())
                        .unwrap_or("Open Home Chat")
                );
                ui.ctx()
                    .accesskit_node_builder(row.id, |node| node.set_description(hint.clone()));
                let row = row.on_hover_text(hint);
                if row.clicked() {
                    *asked = Some(Ask::Visit(Visit::home(bot.id, bot.cwd.clone())));
                }
                row.context_menu(|ui| {
                    if controls::menu_item(ui, Icon::Pin, "Open Home Chat").clicked() {
                        *asked = Some(Ask::Visit(Visit::home(bot.id, bot.cwd.clone())));
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::Plus, "New chat").clicked() {
                        *asked = Some(Ask::Visit(Visit::new_chat(bot.id, bot.cwd.clone())));
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::Automations, "New automation…").clicked() {
                        *asked = Some(Ask::Automation(bot.id));
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::History, "Chats and runs").clicked() {
                        *asked = Some(Ask::History(bot.id));
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::Copy, "Copy link").clicked() {
                        crate::toast::copy(
                            ui.ctx(),
                            crate::links::to_bot(bot.id),
                            "the bot’s link",
                        );
                        ui.close();
                    }
                    ui.separator();
                    if controls::menu_item(ui, Icon::Pencil, "Rename…").clicked() {
                        self.renaming_bot = Some((bot.id, bot.role.name.clone()));
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::Settings, "Edit bot…").clicked() {
                        *asked = Some(Ask::Edit(bot.id));
                        ui.close();
                    }
                    let (icon, label) = pause_item(bot.paused);
                    if controls::menu_item(ui, icon, label).clicked() {
                        *asked = Some(Ask::Pause(bot.id, !bot.paused));
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::Smile, "Bot picture…").clicked() {
                        *asked = Some(Ask::Picture(bot.id));
                        ui.close();
                    }
                    ui.separator();
                    if controls::menu_item(ui, Icon::EyeOff, "Hide from sidebar").clicked() {
                        *asked = Some(Ask::Hide(bot.id));
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::Trash2, "Delete bot…").clicked() {
                        *asked = Some(Ask::Delete(bot.id));
                        ui.close();
                    }
                });
                if item.needs > 0 {
                    ui.horizontal(|ui| {
                        ui.add_space(22.);
                        let button = ui.add(
                            egui::Button::new(
                                RichText::new(format!("Needs you · {}", item.needs))
                                    .color(p.status_warning)
                                    .size(12.),
                            )
                            .frame(false),
                        );
                        if button.clicked() {
                            *asked = Some(Ask::Needs(bot.id, button.rect.right_top()));
                        }
                    });
                }
                if let Some(label) = item.new_suggestions() {
                    ui.horizontal(|ui| {
                        ui.add_space(22.);
                        let label = RichText::new(label).color(p.unread).size(12.);
                        if ui.add(egui::Button::new(label).frame(false)).clicked() {
                            *asked = Some(Ask::Suggestions(bot.id));
                        }
                    });
                }
                recent_chats(ui, p, item, expanded, current_chat, now, asked);
            });
        }
        if let Some(moved) = moved {
            moved.apply(&mut self.settings.bots, rows, &shown);
        }
        self.group_rows(ui, p, &groups, asked);
    }
}

pub(super) fn pause_item(paused: bool) -> (Icon, &'static str) {
    if paused {
        (Icon::Play, "Resume bot")
    } else {
        (Icon::named("Pause"), "Pause bot")
    }
}

fn recent_chats(
    ui: &mut Ui,
    p: &Palette,
    item: &Listed,
    expanded: &mut std::collections::HashSet<Uuid>,
    current: Option<Uuid>,
    now: u64,
    asked: &mut Option<Ask>,
) {
    let bot = &item.bot;
    let open = expanded.contains(&bot.id);
    let count = item.recent().count();
    for row in item.recent().take(if open { 12 } else { 3 }) {
        if activity_line(ui, p, row, current == Some(row.session_id), now, 22.) {
            *asked = Some(Ask::Visit(Visit::existing(bot.id, &bot.cwd, row)));
        }
    }
    if count > 3 || item.more {
        ui.horizontal(|ui| {
            ui.add_space(22.);
            let label = if open { "Show less" } else { "Show more" };
            if ui.small_button(label).clicked() && !expanded.remove(&bot.id) {
                expanded.insert(bot.id);
            }
            if open && (count > 12 || item.more) && ui.small_button("See all").clicked() {
                *asked = Some(Ask::History(bot.id));
            }
        });
    }
}

pub(super) fn activity_line(
    ui: &mut Ui,
    p: &Palette,
    row: &Entry,
    current: bool,
    now: u64,
    indent: f32,
) -> bool {
    let kind = if row.kind == "thread" { "Chat" } else { "Run" };
    let state = match row.state.as_str() {
        "running" | "queued" => "Working",
        "completed" => "Done",
        "interrupted" => "Interrupted",
        "failed" => "Failed",
        "idle" => "Idle",
        "pending" => "Pending",
        other => other,
    };
    let age = crate::chat::ago(row.finished_ms.unwrap_or(row.created_ms), now);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 23.));
    let rect = rect.with_min_x(rect.left() + indent);
    let response = ui.interact(
        rect,
        ui.id().with(("bot-activity", row.session_id)),
        Sense::click(),
    );
    let title = if row.kind == "thread" && row.title == super::HOME {
        super::HOME_TITLE
    } else {
        &row.title
    };
    let label = format!("{kind} · {title}");
    let detail = format!(
        "{state} · {age}{}",
        if unread(row) { " · Unread" } else { "" }
    );
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, current, &label));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_description(detail.clone()));
    if ui.is_rect_visible(rect) {
        if current || response.hovered() || response.has_focus() {
            ui.painter().rect_filled(
                rect,
                5,
                if current {
                    p.worktree_sidebar_accent
                } else {
                    p.hover(p.worktree_sidebar)
                },
            );
        }
        let ink = if requires_attention(row) {
            p.destructive
        } else if working(row) {
            p.status_warning
        } else if unread(row) {
            p.unread
        } else {
            p.muted_foreground
        };
        let icon = if row.kind == "thread" {
            Icon::Chat
        } else {
            Icon::Play
        };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 11., rect.center().y), vec2(12., 12.)),
            icon,
            ink,
        );
        let text = if current || unread(row) {
            p.foreground
        } else {
            p.muted_foreground
        };
        let age = controls::truncated(
            ui,
            &age,
            theme::sans(11.),
            p.muted_foreground,
            f32::INFINITY,
        );
        let mut right = rect.right() - 5.;
        if rect.width() > age.size().x + 95. {
            right -= age.size().x;
            ui.painter().galley(
                pos2(right, rect.center().y - age.size().y / 2.),
                age,
                p.muted_foreground,
            );
            right -= 5.;
        }
        controls::text(
            ui,
            pos2(rect.left() + 23., rect.center().y),
            right - rect.left() - 23.,
            title,
            theme::sans(12.),
            text,
        );
    }
    response
        .on_hover_text(format!("{label}\n{detail}"))
        .clicked()
}
