//! The right sidebar's Home and Chats tabs beside a bot's chat, as on Orca's bot page.
//! Beside a group's room they are the group's, drawn by `groups::panel`.
//! Every read runs in the background. Each bot keeps its own state here, so an
//! answer that arrives late and a half-typed reply stay with the bot they belong to.
use super::{
    Ask, Desktop, Icon,
    catalog::{Listed, POLL},
    controls,
    history::History,
    look_around::Looking,
    manage::{Bulk, Row, needs_only},
    memory::Memory,
    needs::{self, Selected},
    skills::Skills,
    theme,
    tools::Tools,
};
use crate::{
    job::Job,
    right_sidebar::{Activity, BOT_ITEMS},
    side_room::Side,
};
use eframe::egui::{self, Context, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats,
        schedule::{Schedule, look_around::LookAround},
    },
};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    time::Instant,
};

/// Orca's groups in its order, and whether each starts open.
pub(super) const GROUPS: [(&str, bool); 6] = [
    ("Needs you", true),
    ("In progress", true),
    ("Waiting", true),
    ("Planned", false),
    ("Snoozed", false),
    ("Closed", false),
];
const PAGE: u16 = 50;

#[derive(Default)]
pub(super) struct Panel {
    /// The chat in front, and its bot once `looking` has answered.
    front: Option<Uuid>,
    owner: Option<Uuid>,
    looking: Option<Job<Option<Uuid>>>,
    /// The bot, or the group, whose tabs show.
    bot: Option<Uuid>,
    /// The workspace's own tab, shown again beside anything but a bot's chat.
    before: Activity,
    /// The tab last shown for each bot and group.
    places: HashMap<Uuid, Activity>,
    /// The bots beside whose chats the user closed the sidebar.
    pub(super) closed: BTreeSet<Uuid>,
    /// Whether the workspace's own sidebar is open, while a bot's chat is in front.
    own_open: Option<bool>,
    /// Whether the sidebar was open before the tab in front last changed.
    was_open: Option<bool>,
    /// The user's own switch while the chat's bot was still being looked up.
    chose: Option<bool>,
    pub(super) homes: HashMap<Uuid, Home>,
    pub(super) groups: super::groups::panel::Views,
    chats: HashMap<Uuid, History>,
    /// Shown under each bot in Settings.
    pub(super) memories: HashMap<Uuid, Memory>,
    pub(super) tools: HashMap<Uuid, Tools>,
    pub(super) skills: HashMap<Uuid, Skills>,
}

impl Panel {
    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        for home in self.homes.values() {
            for item in home.opened.values() {
                item.unsent(places);
            }
            if home.bulk.written() {
                places.push("Note on a bot’s items".into());
            }
        }
        if self.memories.values().any(super::memory::Memory::unsent) {
            places.push("Memory of a bot".into());
        }
        if self.tools.values().any(super::tools::Tools::unsent) {
            places.push("Tool of a bot".into());
        }
    }

    /// These editors live outside chat history and would otherwise disappear with the bot.
    pub(super) fn editing(&self, id: Uuid) -> bool {
        self.tools.get(&id).is_some_and(Tools::editing_or_busy)
            || self.memories.get(&id).is_some_and(Memory::editing_or_busy)
            || self.homes.get(&id).is_some_and(|home| {
                home.bulk.written() || home.opened.values().any(|item| !item.idle())
            })
    }

    /// Ends the tidy-ups under way: Settings no longer shows them.
    pub(super) fn stop_tidying(&mut self) {
        self.memories.values_mut().for_each(Memory::leave);
    }

    #[cfg(test)]
    pub(super) fn shows(&self, bot: Uuid) -> bool {
        self.bot == Some(bot)
    }

    fn remember(&mut self, bot: Uuid, open: bool) {
        if open {
            self.closed.remove(&bot);
        } else {
            self.closed.insert(bot);
        }
    }

    pub(super) fn forget(&mut self, bot: Uuid) {
        self.places.remove(&bot);
        self.closed.remove(&bot);
        self.homes.remove(&bot);
        self.chats.remove(&bot);
        self.tools.remove(&bot);
        self.skills.remove(&bot);
        if let Some(mut memory) = self.memories.remove(&bot) {
            memory.leave();
        }
    }

    pub(super) fn shown(&self) -> Option<Uuid> {
        self.bot
    }

    /// Shows an item on its bot's Home, which stands beside that bot's chats.
    pub(super) fn show_item(&mut self, ctx: &Context, sessions: &Store, bot: Uuid, number: u64) {
        let home = self.homes.entry(bot).or_insert_with(Home::new);
        home.open(ctx, sessions, bot, number);
    }

    /// Goes back to the list on a bot's Home, which its next visit shows.
    pub(super) fn show_list(&mut self, bot: Uuid) {
        self.places.insert(bot, Activity::BotHome);
        self.closed.remove(&bot);
        if let Some(home) = self.homes.get_mut(&bot) {
            home.shown = None;
        }
    }
}

struct Board {
    items: Vec<Row>,
    /// More open items, and more closed ones, than were read.
    more: [bool; 2],
    schedules: Vec<Schedule>,
    look: LookAround,
}

pub(super) struct Home {
    /// Pages read of the open and the closed items.
    pages: [usize; 2],
    reading: Option<Job<Board>>,
    read: Option<Instant>,
    board: Option<Board>,
    error: Option<String>,
    /// Items opened here that still hold a draft or an unfinished write, and the one on show.
    opened: HashMap<u64, Selected>,
    shown: Option<u64>,
    /// Lists only the items that wait for the owner. Kept until Ruca closes, as in Orca.
    needs_only: bool,
    pub(super) bulk: Bulk,
    looking: Looking,
}

fn rows(
    chats: &Chats,
    bot: Uuid,
    closed: bool,
    pages: usize,
    items: &mut Vec<Row>,
) -> io::Result<bool> {
    let mut before = None;
    for _ in 0..pages {
        let board = chats.owner_board(bot, &[], closed, before, PAGE)?;
        for item in board["items"].as_array().into_iter().flatten() {
            let group = match item["status"].as_str() {
                _ if closed => "Closed",
                _ if !item["snoozedUntilMs"].is_null() => "Snoozed",
                Some("needs_you") => "Needs you",
                Some("working") => "In progress",
                Some("waiting") => "Waiting",
                _ => "Planned",
            };
            items.push(Row {
                chat: item["chatId"].as_str().unwrap_or_default().to_owned(),
                number: item["item"].as_u64().unwrap_or_default(),
                revision: item["revision"].as_u64().unwrap_or_default(),
                title: item["title"].as_str().unwrap_or_default().to_owned(),
                status: item["status"].as_str().unwrap_or_default().to_owned(),
                group,
            });
        }
        before = board["nextBefore"].as_u64();
        if before.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn read(store: &Store, bot: Uuid, pages: [usize; 2]) -> io::Result<Board> {
    let chats = store.chats()?;
    let mut items = Vec::new();
    let more = [
        rows(&chats, bot, false, pages[0], &mut items)?,
        rows(&chats, bot, true, pages[1], &mut items)?,
    ];
    let mut schedules = chats.schedules(Some(bot))?;
    schedules.sort_by_key(|schedule| (!schedule.enabled, schedule.next_ms));
    Ok(Board {
        items,
        more,
        schedules,
        look: chats.look_around(bot)?,
    })
}

/// Said in place of the items when a filter leaves none. True to clear it.
pub(super) fn no_match(ui: &mut Ui, more: bool) -> bool {
    ui.weak(if more {
        "No items match among those read so far."
    } else {
        "No items match."
    });
    ui.button("Clear filters").clicked()
}

impl Home {
    pub(super) fn new() -> Self {
        Self {
            pages: [1, 1],
            reading: None,
            read: None,
            board: None,
            error: None,
            opened: HashMap::new(),
            shown: None,
            needs_only: false,
            bulk: Bulk::default(),
            looking: Looking::default(),
        }
    }

    /// The items read so far, if any were, or why there are none.
    pub(super) fn items(&self) -> Result<Option<&[Row]>, &str> {
        match (&self.board, &self.error) {
            (Some(board), _) => Ok(Some(&board.items)),
            (None, Some(error)) => Err(error),
            (None, None) => Ok(None),
        }
    }

    /// Whether an opened item covers the list.
    pub(super) fn showing(&self) -> bool {
        self.shown.is_some()
    }

    pub(super) fn has_more(&self) -> bool {
        let board = self.board.as_ref();
        board.is_some_and(|board| board.more.contains(&true))
    }

    /// Whether it has open items that were not read yet.
    pub(super) fn more_open(&self) -> bool {
        self.board.as_ref().is_some_and(|board| board.more[0])
    }

    pub(super) fn read_more(&mut self) {
        self.pages = self.pages.map(|pages| pages + 1);
        self.reload();
    }

    /// Reads again now. An answer still under way predates the change and is dropped.
    fn reload(&mut self) {
        self.reading = None;
        self.read = None;
    }

    /// True after a write, so the counts elsewhere can follow it.
    pub(super) fn poll(&mut self, ctx: &Context, sessions: &Store, bot: Uuid) -> bool {
        let mut wrote = self.bulk.poll();
        wrote |= self.looking.poll(ctx);
        let mut left = None;
        for (number, item) in &mut self.opened {
            if item.poll(ctx) {
                wrote = true;
                if let Some(taker) = item.taker.take() {
                    crate::toast::info(ctx, format!("#{number} is now with {taker}."));
                    left = Some(*number);
                } else {
                    item.saved(ctx, sessions, bot);
                }
            }
        }
        if let Some(number) = left {
            self.opened.remove(&number);
            self.shown = self.shown.filter(|shown| *shown != number);
        }
        let shown = self.shown;
        self.opened
            .retain(|number, item| shown == Some(*number) || !item.idle());
        if wrote {
            self.reload();
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.read = Some(Instant::now());
            match result {
                Ok(board) => {
                    self.board = Some(board);
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if self.reading.is_none() {
            let wait = self
                .read
                .map_or(Default::default(), |at| POLL.saturating_sub(at.elapsed()));
            if wait.is_zero() {
                let (store, pages) = (sessions.clone(), self.pages);
                self.reading = Some(Job::start(ctx, move || read(&store, bot, pages)));
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        wrote
    }

    pub(super) fn open(&mut self, ctx: &Context, sessions: &Store, bot: Uuid, number: u64) {
        self.shown = Some(number);
        let item = self
            .opened
            .entry(number)
            .or_insert_with(|| Selected::new(number));
        if !item.unsettled() {
            item.load(ctx, sessions, bot, 0);
        }
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        listed: &Listed,
        bots: &[(Uuid, String)],
    ) -> Option<Ask> {
        let bot = listed.bot.id;
        if let Some(item) = self.shown.and_then(|number| self.opened.get_mut(&number)) {
            let room = (ui.available_height() - 290.).max(90.);
            let back = controls::ghost_button(ui, true, "Back")
                .on_hover_text("An unsent reply stays with its item.")
                .clicked();
            egui::ScrollArea::vertical()
                .id_salt(("bot-item", bot, self.shown))
                .auto_shrink([false, false])
                .show(ui, |ui| item.body(ui, bot, sessions, room, Some(bots)));
            if back {
                self.shown = None;
            }
            return None;
        }
        if let Some(board) = &self.board {
            // Nothing is changed that is not in the list.
            self.bulk.keep_listed(&board.items, self.needs_only);
            self.bulk.bar(ui, bot, sessions, &board.items);
        }
        egui::ScrollArea::vertical()
            .id_salt(("bot-home", bot))
            .auto_shrink([false, false])
            .show(ui, |ui| self.list(ui, sessions, listed))
            .inner
    }

    fn list(&mut self, ui: &mut Ui, sessions: &Store, listed: &Listed) -> Option<Ask> {
        let bot = listed.bot.id;
        let mut asked = None;
        if let Some(error) = &self.error {
            let ink = theme::palette(ui.ctx()).destructive;
            ui.colored_label(ink, format!("Couldn’t read this bot’s items. {error}"));
            if ui.button("Retry").clicked() {
                self.read = None;
            }
        }
        let Some(board) = &self.board else {
            if self.error.is_none() {
                crate::motion::spinner(ui);
            }
            return None;
        };
        let link = self.looking.suggestions(ui, sessions, bot, &board.look);
        asked = link.map(|link| Ask::Link(bot, link)).or(asked);
        if board.items.is_empty() {
            ui.weak(format!(
                "No items yet. When {} takes something on, it shows up here.",
                listed.bot.role.name
            ));
        } else {
            // What waits for the owner is never among the closed ones.
            let more = board.more[0];
            needs_only(ui, &mut self.needs_only, board.items.iter(), more);
            let none =
                !board.items.iter().any(Row::needs_owner) && listed.asking().next().is_none();
            if self.needs_only && none && no_match(ui, more) {
                self.needs_only = false;
            }
        }
        let mut open = None;
        let mut more = None;
        for (group, start) in GROUPS {
            let only = self.needs_only;
            let items = board.items.iter();
            let items = items.filter(|i| i.group == group && (!only || i.needs_owner()));
            let needs_you = group == "Needs you";
            let asking = if needs_you {
                listed.asking().count()
            } else {
                0
            };
            let count = asking + items.clone().count();
            if count == 0 {
                continue;
            }
            let part = usize::from(group == "Closed");
            let plus = if board.more[part] { "+" } else { "" };
            egui::CollapsingHeader::new(format!("{group} · {count}{plus}"))
                .id_salt((bot, group))
                .default_open(start)
                .show_unindented(ui, |ui| {
                    if needs_you && let Some(visit) = needs::questions(ui, listed) {
                        asked = Some(Ask::Visit(visit));
                    }
                    for item in items {
                        let draft = self.opened.contains_key(&item.number);
                        let draft = if draft { " · Draft" } else { "" };
                        let title = format!("#{} · {}{draft}", item.number, item.title);
                        ui.horizontal(|ui| {
                            self.bulk.checkbox(ui, item);
                            let row = egui::Button::new(&title).frame(false).truncate();
                            if ui.add(row).on_hover_text(&title).clicked() {
                                open = Some(item.number);
                            }
                        });
                    }
                    if part == 1 && board.more[1] && ui.button("Show more closed").clicked() {
                        more = Some(1);
                    }
                });
        }
        if board.more[0] && ui.button("Show more items").clicked() {
            more = Some(0);
        }
        ui.add_space(8.);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Automations").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if controls::small_icon_button(ui, Icon::Plus, "New automation").clicked() {
                    asked = Some(Ask::Automation(bot));
                }
            });
        });
        if board.schedules.is_empty() {
            ui.weak("No automations yet.");
        }
        let now = crate::sidebar::now_ms();
        for schedule in &board.schedules {
            let name = crate::chat::hidden::reveal(&schedule.name);
            let row = egui::Button::new(name).frame(false).truncate();
            let row = ui.add(row).on_hover_text("Open on Automations page");
            if row.clicked() {
                asked = Some(Ask::OpenAutomation(schedule.id));
            }
            let next = crate::automations::next_run_of(schedule, now);
            ui.weak(if schedule.enabled && listed.bot.paused {
                "Bot paused".into()
            } else if schedule.enabled {
                format!("Next run: {next}")
            } else {
                next
            });
        }
        self.looking
            .settings(ui, sessions, &listed.bot, &board.look);
        if let Some(part) = more {
            self.pages[part] += 1;
            self.reload();
        }
        if let Some(number) = open {
            self.open(ui.ctx(), sessions, bot, number);
        }
        asked
    }
}

impl Desktop {
    pub(super) fn front_chat(&self) -> Option<Uuid> {
        match self.front_tab()? {
            crate::tabs::Tab::Conversation(id, _) => Some(*id),
            crate::tabs::Tab::Chat => self
                .chat_panes
                .get(self.workspace.as_ref()?)?
                .conversation(),
            _ => None,
        }
    }

    pub(crate) fn bot_shown(&self) -> bool {
        self.bot_list.panel.bot.is_some()
    }

    /// Whether the Home beside the chat in front shows one item in place of the list.
    pub(crate) fn bot_item_shown(&self) -> bool {
        let panel = &self.bot_list.panel;
        let home = panel.bot.and_then(|bot| panel.homes.get(&bot));
        self.right_sidebar_open
            && self.activity == Activity::BotHome
            && home.is_some_and(|home| home.shown.is_some())
    }

    pub(crate) fn leave_bot_item(&mut self) {
        let panel = &mut self.bot_list.panel;
        if let Some(home) = panel.bot.and_then(|bot| panel.homes.get_mut(&bot)) {
            home.shown = None;
        }
    }

    fn shown_bot(&self) -> Option<&Listed> {
        let bot = self.bot_list.panel.bot?;
        self.bot_list.rows.iter().find(|row| row.bot.id == bot)
    }

    pub(crate) fn bot_needs(&self) -> u64 {
        self.shown_bot()
            .map(|row| row.needs)
            .or_else(|| self.group_needs())
            .unwrap_or_default()
    }

    /// The tab the workspace shows without a bot's chat in front.
    pub(crate) fn workspace_activity(&self) -> Activity {
        if self.activity.of_bot() {
            self.bot_list.panel.before
        } else {
            self.activity
        }
    }

    /// Opens a bot's tabs when its chat comes to the front, on the tab last picked there,
    /// and goes back to the workspace's own tab when it leaves.
    pub(crate) fn follow_bot_chat(&mut self, ctx: &Context) {
        for (bot, home) in &mut self.bot_list.panel.homes {
            home.looking.keep_focus(ctx, &self.sessions, *bot);
        }
        let front = self.front_chat().filter(|_| self.settings.bots.enabled);
        // Kept up to date while the bot shows: the user may look at Home again before leaving.
        let before = self.workspace_activity();
        let open = self.right_sidebar_open;
        let panel = &mut self.bot_list.panel;
        panel.before = before;
        let was_open = *panel.was_open.get_or_insert(open);
        if panel.front != front {
            panel.front = front;
            panel.owner = None;
            panel.chose = None;
            panel.looking = front.map(|chat| {
                let store = self.sessions.clone();
                Job::start(ctx, move || store.chats()?.bot_of_chat(chat))
            });
        }
        if let Some(job) = &panel.looking {
            let Some(found) = job.poll() else {
                return;
            };
            panel.looking = None;
            // Unreadable counts as no bot: the workspace's tabs work without the answer.
            panel.owner = found.ok().flatten();
        }
        let group = match self.front_tab() {
            Some(crate::tabs::Tab::Room(group, ..)) if self.settings.bots.enabled => Some(*group),
            _ => None,
        };
        let owner = group.or(self.bot_list.panel.owner);
        if owner.is_some() {
            self.bot_list.refresh(ctx, &self.sessions);
        }
        // The Automations page's own helpers are not listed and get no tabs.
        let bot = owner.filter(|id| {
            self.bot_list.rows.iter().any(|row| row.bot.id == *id)
                || self.bot_list.groups.row(*id).is_some()
        });
        let listed = bot.filter(|id| self.bot_list.rows.iter().any(|row| row.bot.id == *id));
        if (listed.is_some() || owner.is_none())
            && let Some(open) = self.bot_list.panel.chose.take()
            && let Some(bot) = listed
        {
            self.bot_list.panel.remember(bot, open);
        }
        if self.bot_list.panel.bot == bot {
            self.bot_list.panel.was_open = Some(open);
            return;
        }
        let panel = &mut self.bot_list.panel;
        if let Some(left) = panel.bot {
            panel.places.insert(left, self.activity);
        }
        panel.bot = bot;
        let hidden = &self.settings.activity_hidden;
        let first = || {
            BOT_ITEMS
                .iter()
                .find(|item| !hidden.iter().any(|key| key == item.4))
                .map(|item| item.0)
        };
        self.activity = bot
            .and_then(|bot| panel.places.get(&bot).copied().or_else(first))
            .unwrap_or(before);
        let own = panel.own_open.unwrap_or(was_open);
        // Opened or closed on the way here: that choice is newer than the remembered one.
        if open == was_open {
            self.right_sidebar_open = match listed {
                Some(bot) if panel.closed.contains(&bot) => false,
                Some(_) if first().is_some() => true,
                _ => own,
            };
        }
        panel.own_open = listed.map(|_| own);
        panel.was_open = Some(self.right_sidebar_open);
    }

    /// The user's own switch. Beside a bot's chat it is a choice for that bot only.
    pub(crate) fn toggle_right_sidebar(&mut self) {
        self.right_sidebar_open = !self.right_sidebar_open;
        let panel = &mut self.bot_list.panel;
        match panel.bot {
            Some(bot) if panel.own_open.is_some() && panel.looking.is_none() => {
                panel.remember(bot, self.right_sidebar_open);
            }
            _ => panel.chose = Some(self.right_sidebar_open),
        }
    }

    /// Whether the right sidebar is open beside anything but a bot's chat.
    pub(crate) fn workspace_right_sidebar(&self) -> bool {
        let own = self.bot_list.panel.own_open;
        own.unwrap_or(self.right_sidebar_open || self.side_room.tucked(Side::Right))
    }

    /// Saves what was typed on a bot's Home before Ruca closes.
    pub(crate) fn finish_look_focus(&self) {
        for (bot, home) in &self.bot_list.panel.homes {
            if let Err(error) = home.looking.finish_focus(&self.sessions, *bot) {
                eprintln!("Ruca could not save what a bot looks for: {error}");
            }
        }
    }

    pub(crate) fn bot_home(&mut self, ui: &mut Ui) {
        if self.group_home(ui) {
            return;
        }
        self.bot_tab(ui, |app, ui, at| {
            let listed = &app.bot_list.rows[at];
            let bot = listed.bot.id;
            let homes = &mut app.bot_list.panel.homes;
            let home = homes.entry(bot).or_insert_with(Home::new);
            let wrote = home.poll(ui.ctx(), &app.sessions, bot);
            let bots: Vec<_> = app
                .bot_list
                .rows
                .iter()
                .map(|row| (row.bot.id, row.bot.role.name.clone()))
                .collect();
            let asked = home.ui(ui, &app.sessions, listed, &bots);
            if wrote {
                app.bot_list.invalidate();
            }
            asked
        });
    }

    pub(crate) fn bot_chats(&mut self, ui: &mut Ui) {
        if self.group_chats(ui) {
            return;
        }
        let current = self.front_chat();
        self.bot_tab(ui, |app, ui, at| {
            let bot = &app.bot_list.rows[at].bot;
            app.bot_list
                .panel
                .chats
                .entry(bot.id)
                .or_insert_with(|| History::open(bot, ui.ctx(), &app.sessions))
                .panel(ui, &app.sessions, current)
                .map(Ask::Visit)
        });
    }

    fn bot_tab(
        &mut self,
        ui: &mut Ui,
        show: impl FnOnce(&mut Self, &mut Ui, usize) -> Option<Ask>,
    ) {
        let bot = self.bot_list.panel.bot;
        let Some(at) = self
            .bot_list
            .rows
            .iter()
            .position(|row| Some(row.bot.id) == bot)
        else {
            return;
        };
        let asked = egui::Frame::new()
            .inner_margin(8)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.;
                ui.set_width(ui.available_width());
                let name = RichText::new(&self.bot_list.rows[at].bot.role.name).strong();
                ui.add(egui::Label::new(name).truncate());
                ui.push_id(bot, |ui| show(self, ui, at)).inner
            })
            .inner;
        if let Some(asked) = asked {
            self.bot_action(ui.ctx(), asked);
        }
    }
}

#[cfg(test)]
mod tests;
