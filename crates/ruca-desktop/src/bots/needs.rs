//! Review local owner requests in a side popover. A reply writes one item
//! event using the revision on display. The bot panel shares the item detail
//! and adds moving, snoozing and editing. It never starts a bot or posts to a connector.
use super::{
    Ask, Desktop, HOME, HOME_TITLE, Visit,
    catalog::Listed,
    controls,
    manage::{self, Edit},
    theme,
};
use crate::{
    chat::{
        attachments::{Copies, Draft},
        hidden,
    },
    job::Job,
};
use eframe::egui::{self, Context, Pos2, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats,
        items::{Assignee, Change, Detail, Items, Status},
    },
};
use std::io;

pub(super) struct Needs {
    bot: Uuid,
    name: String,
    at: Pos2,
    cursors: Vec<u64>,
    loading: Option<Job<Items>>,
    page: Option<io::Result<Items>>,
    selected: Option<Selected>,
}

pub(super) struct Selected {
    number: u64,
    read: Option<Job<Detail>>,
    detail: Option<io::Result<Detail>>,
    draft: String,
    files: Draft,
    copies: Copies,
    edit: Option<Edit>,
    /// The time being typed to snooze until.
    picking: Option<String>,
    request: Uuid,
    saving: Option<Job<()>>,
    /// The write under way leaves the reply unsent.
    keeps_draft: bool,
    /// The bot that takes the item with the write under way.
    pub(super) taker: Option<String>,
    error: Option<String>,
}

impl Selected {
    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        let edited = self.edit.as_ref().is_some_and(Edit::changed);
        if edited || !self.draft.trim().is_empty() || !self.files.is_empty() {
            places.push(format!("Bot’s item #{}", self.number));
        }
    }

    pub(super) fn new(number: u64) -> Self {
        Self {
            number,
            read: None,
            detail: None,
            draft: String::new(),
            files: Draft::default(),
            copies: Copies::default(),
            edit: None,
            picking: None,
            request: Uuid::new_v4(),
            saving: None,
            keeps_draft: false,
            taker: None,
            error: None,
        }
    }

    pub(super) fn idle(&self) -> bool {
        self.draft.is_empty()
            && self.files.is_empty()
            && self.edit.is_none()
            && self.saving.is_none()
    }

    /// A write is under way or has failed: reading again now would hide its outcome.
    pub(super) fn unsettled(&self) -> bool {
        self.saving.is_some() || self.error.is_some()
    }

    /// Shows the item again after a write, ready for the next one.
    pub(super) fn saved(&mut self, ctx: &Context, sessions: &Store, bot: Uuid) {
        let number = self.number;
        let draft = std::mem::take(&mut self.draft);
        let files = std::mem::take(&mut self.files);
        let kept = self.keeps_draft;
        *self = Self::new(number);
        if kept {
            self.draft = draft;
            self.files = files;
        }
        self.load(ctx, sessions, bot, 0);
    }

    pub(super) fn load(&mut self, ctx: &Context, sessions: &Store, bot: Uuid, revision: u64) {
        let store = sessions.clone();
        let number = self.number;
        self.detail = None;
        self.error = None;
        self.read = Some(Job::start(ctx, move || {
            let chats = store.chats()?;
            let mut detail = chats.item_detail(bot, number, revision.saturating_sub(12), 12)?;
            if detail.next_after.is_some() {
                detail =
                    chats.item_detail(bot, number, detail.item.revision.saturating_sub(12), 12)?;
            }
            Ok(detail)
        }));
    }

    pub(super) fn poll(&mut self, ctx: &Context) -> bool {
        if let Some(result) = self.read.as_ref().and_then(Job::poll) {
            self.read = None;
            self.detail = Some(result);
            ctx.request_discard("size the bot reply form after its local item arrives");
        }
        if let Some(result) = self.saving.as_ref().and_then(Job::poll) {
            self.saving = None;
            match result {
                Ok(()) => return true,
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        false
    }

    /// `room` is the height of the scrolling history. `manage` is the bot panel's view, with the listed bots:
    /// any item takes a reply there, and can be moved, snoozed, edited and assigned.
    pub(super) fn body(
        &mut self,
        ui: &mut Ui,
        bot: Uuid,
        sessions: &Store,
        room: f32,
        manage: Option<&[(Uuid, String)]>,
    ) {
        let p = theme::palette(ui.ctx());
        let Some(result) = &self.detail else {
            crate::motion::spinner(ui);
            return;
        };
        let detail = match result {
            Ok(detail) => detail,
            Err(error) => {
                ui.colored_label(p.destructive, error.to_string());
                if ui.button("Retry").clicked() {
                    self.load(ui.ctx(), sessions, bot, 0);
                }
                return;
            }
        };
        let item = &detail.item;
        let snoozed = item
            .snoozed_until_ms
            .filter(|until| *until > crate::sidebar::now_ms());
        // Keep the composer and its actions outside the scrollable history.
        // Reloading a competing comment must never move Save under the cursor.
        egui::ScrollArea::vertical()
            .id_salt(("bot-updates", bot, item.number))
            .auto_shrink([false, false])
            .max_height(room)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("#{} · {}", item.number, item.title)).strong());
                if let Some(bots) = manage {
                    let mut line = manage::STATUSES
                        .iter()
                        .find(|(_, key, _)| *key == item.status)
                        .map_or(item.status.as_str(), |(_, _, name)| *name)
                        .to_owned();
                    line.push_str(" · ");
                    line.push_str(match item.assignee {
                        Assignee::Owner {} => "You",
                        Assignee::Bot { bot_id } => bots
                            .iter()
                            .find(|(id, _)| *id == bot_id)
                            .map_or("Another bot", |(_, name)| name),
                    });
                    if let Some(until) = snoozed {
                        let until = manage::wake_time(until, &jiff::Zoned::now());
                        line.push_str(&format!(" · Snoozed until {until}"));
                    }
                    ui.weak(line);
                }
                if !item.description.is_empty() {
                    ui.label(&item.description);
                }
                if !item.done_means.is_empty() {
                    ui.weak("Done when");
                    ui.label(&item.done_means);
                }
                for event in &detail.events {
                    let change = &event.operation["change"];
                    let label = match change["kind"].as_str() {
                        Some("owner_comment" | "owner_reassign") => "You",
                        Some("comment") => "Comment",
                        _ => "Update",
                    };
                    if let Some(text) = ["text", "note", "reason"]
                        .iter()
                        .find_map(|key| change[*key].as_str())
                    {
                        ui.separator();
                        ui.label(RichText::new(label).weak().size(11.));
                        ui.label(text);
                        for file in &event.files {
                            self.copies.button(ui, sessions, file);
                        }
                    }
                }
            });
        self.copies.preview(ui);
        ui.separator();
        let revision = item.revision;
        let number = self.number;
        if let Some(edit) = &mut self.edit {
            let free = self.saving.is_none();
            ui.push_id(("bot-item", bot, number), |ui| edit.ui(ui, free));
            if !free {
                crate::motion::spinner(ui);
                return;
            }
            let ready = edit.change(number);
            let mut change = None;
            let (reload, discard) = ui
                .horizontal_wrapped(|ui| {
                    if controls::primary_button(ui, ready.is_some(), "Save changes").clicked() {
                        change = ready;
                    }
                    let reload = ui
                        .button("Reload item")
                        .on_hover_text("Keep your changes and review the latest version.");
                    let discard = controls::ghost_button(ui, true, "Discard changes");
                    (reload.clicked(), discard.clicked())
                })
                .inner;
            if let Some(change) = change {
                self.send(ui.ctx(), bot, sessions, revision, change, true);
            } else if reload {
                self.request = Uuid::new_v4();
                self.load(ui.ctx(), sessions, bot, revision);
            } else if discard {
                self.edit = None;
                self.error = None;
            }
            if let Some(error) = &self.error {
                ui.colored_label(p.destructive, error);
            }
            return;
        }
        let actionable = manage.is_some() || item.status == "needs_you" && snoozed.is_none();
        if !actionable {
            ui.weak("This item is no longer waiting for a reply.");
        }
        ui.weak("Saving adds a local comment. Bot execution and item status stay unchanged.");
        let caption = ui.label("Your reply");
        let field = egui::ScrollArea::vertical()
            .id_salt(("bot-draft", bot, item.number))
            .max_height(96.)
            .show(ui, |ui| {
                ui.add_enabled(
                    self.saving.is_none(),
                    egui::TextEdit::multiline(&mut self.draft)
                        .id_salt(("bot-reply", bot, self.number))
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .char_limit(8000),
                )
                .labelled_by(caption.id)
            })
            .inner;
        if field.changed() {
            self.request = Uuid::new_v4();
        }
        if self.saving.is_some() {
            crate::motion::spinner(ui);
            return;
        }
        ui.add_enabled_ui(actionable, |ui| {
            self.files.show(
                ui,
                sessions,
                &field,
                "this reply",
                "This item keeps a private copy. Saving the reply won’t start the bot.",
            )
        });
        let text = self.draft.trim();
        let fits = manage::fits(text, 8000);
        let attached = !self.files.is_empty();
        let valid = actionable && (!text.is_empty() || attached) && fits && self.files.ready();
        let (save, reload) = ui
            .horizontal(|ui| {
                let save = controls::primary_button(ui, valid, "Save reply").clicked();
                let reload = ui
                    .button("Reload item")
                    .on_hover_text("Keep your draft and review the latest changes.")
                    .clicked();
                (save, reload)
            })
            .inner;
        if attached && save {
            let files = self.files.selected();
            let body = if text.is_empty() {
                "Attached files".to_owned()
            } else {
                text.to_owned()
            };
            self.write(ui.ctx(), sessions, false, move |chats, request| {
                let files = files?.read()?;
                chats
                    .comment_with_files(bot, number, revision, request, body, &files)
                    .map(drop)
            });
            return;
        }
        let mut keeps_draft = false;
        let mut change = save.then(|| Change::OwnerComment {
            number,
            text: text.to_owned(),
        });
        let mut assign = None;
        if attached && manage.is_some() {
            ui.weak("Save your reply or remove the files before changing the item.");
        }
        if let Some(bots) = manage.filter(|_| !attached) {
            let closed = manage::closed(&item.status);
            let mut snooze = None;
            let mut edit = false;
            // The typed text goes along as the closing note, so no write drops a draft.
            let status = ui.horizontal_wrapped(|ui| {
                let hint = "The text above is saved with it as a note.";
                let mut chosen = None;
                if closed {
                    let reopen = ui.add_enabled(fits, egui::Button::new("Reopen"));
                    if reopen.on_hover_text(hint).clicked() {
                        chosen = Some(Status::Planned);
                    }
                } else {
                    let done = ui.add_enabled(fits, egui::Button::new("Mark done"));
                    if done.on_hover_text(hint).clicked() {
                        chosen = Some(Status::Done);
                    }
                    let cancel = controls::ghost_button(ui, valid, "Cancel item")
                        .on_hover_text("The text above is saved as the reason.")
                        .on_disabled_hover_text("Write the reason in the reply box first.");
                    if cancel.clicked() {
                        chosen = Some(Status::Canceled);
                    }
                }
                ui.menu_button("Move to", |ui| {
                    // A closed item opens as Planned or In progress. Waiting again rewords the wait.
                    for (status, key, name) in &manage::STATUSES[..if closed { 2 } else { 4 }] {
                        if (*key != item.status || *status == Status::Waiting)
                            && manage::status_choice(ui, *status, name, text)
                        {
                            chosen = Some(*status);
                            ui.close();
                        }
                    }
                });
                if !closed {
                    snooze = manage::snooze_menu(ui, snoozed.is_some(), &mut self.picking);
                    edit = ui.button("Edit").clicked();
                    ui.menu_button("Assign", |ui| {
                        let people = std::iter::once((Assignee::Owner {}, "You")).chain(
                            bots.iter()
                                .map(|(id, name)| (Assignee::Bot { bot_id: *id }, name.as_str())),
                        );
                        for (to, name) in people {
                            let current = to == item.assignee;
                            let row = ui.add_enabled(
                                fits && !current,
                                egui::Button::selectable(current, name),
                            );
                            let row = row.on_hover_text(hint);
                            if row.clicked() {
                                assign = Some((to, name.to_owned()));
                                ui.close();
                            }
                        }
                    });
                }
                chosen
            });
            if let Some(status) = status.inner {
                change = Some(manage::set_status(number, status, text));
            }
            if let Some(until) = manage::snooze_picker(ui, &mut self.picking) {
                snooze = Some(Some(until));
            }
            if let Some(until) = snooze {
                change = Some(Change::Snooze { number, until });
                keeps_draft = true;
            }
            if edit {
                self.edit = Some(Edit::new(&item.title, &item.description, &item.done_means));
                self.error = None;
            }
        }
        if let Some((to, name)) = assign {
            let note = (!text.is_empty()).then(|| text.to_owned());
            self.write(ui.ctx(), sessions, false, move |chats, request| {
                chats
                    .reassign_owner_item(bot, number, revision, request, to, note)
                    .map(drop)
            });
            self.taker = match to {
                Assignee::Bot { bot_id } if bot_id != bot => Some(name),
                _ => None,
            };
        } else if let Some(change) = change {
            self.send(ui.ctx(), bot, sessions, revision, change, keeps_draft);
        } else if reload {
            self.request = Uuid::new_v4();
            self.load(ui.ctx(), sessions, bot, revision);
        }
        if let Some(error) = &self.error {
            ui.colored_label(p.destructive, error);
        }
    }

    fn send(
        &mut self,
        ctx: &Context,
        bot: Uuid,
        sessions: &Store,
        revision: u64,
        change: Change,
        keeps_draft: bool,
    ) {
        self.write(ctx, sessions, keeps_draft, move |chats, request| {
            chats
                .change_item(bot, request, Some(revision), change)
                .map(drop)
        });
    }

    fn write(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        keeps_draft: bool,
        change: impl FnOnce(&Chats, Uuid) -> io::Result<()> + Send + 'static,
    ) {
        let request = self.request;
        let store = sessions.clone();
        self.error = None;
        self.taker = None;
        self.keeps_draft = keeps_draft;
        self.saving = Some(Job::start(ctx, move || change(&store.chats()?, request)));
    }
}

/// The bot's chats that wait for an answer, which is given in the chat itself, as in Orca. Returns
/// the one to open.
pub(super) fn questions(ui: &mut Ui, listed: &Listed) -> Option<Visit> {
    let mut visit = None;
    for row in listed.asking() {
        let title = match row.title.as_str() {
            HOME if row.kind == "thread" => HOME_TITLE,
            title => title,
        };
        // The agent's own words, on one line.
        let asks = row.asks.as_deref().unwrap_or_default();
        let asks = asks.split_whitespace().collect::<Vec<_>>().join(" ");
        let label = format!("{title} waits for you · {}", hidden::reveal(&asks));
        let button = egui::Button::new(&label).frame(false).truncate();
        if ui.add(button).on_hover_text(label).clicked() {
            visit = Some(Visit::existing(listed.bot.id, &listed.bot.cwd, row));
        }
    }
    visit
}

impl Needs {
    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        if let Some(item) = &self.selected {
            item.unsent(places);
        }
    }

    #[cfg(test)]
    pub(super) fn failure(&self) -> Option<&str> {
        self.selected.as_ref()?.error.as_deref()
    }

    pub(super) fn bot(&self) -> Uuid {
        self.bot
    }

    pub(super) fn open(bot: Uuid, name: String, at: Pos2, ctx: &Context, sessions: &Store) -> Self {
        let mut needs = Self {
            bot,
            name,
            at,
            cursors: Vec::new(),
            loading: None,
            page: None,
            selected: None,
        };
        needs.load(ctx, sessions);
        needs
    }

    fn load(&mut self, ctx: &Context, sessions: &Store) {
        let store = sessions.clone();
        let (bot, before) = (self.bot, self.cursors.last().copied());
        self.page = None;
        self.loading = Some(Job::start(ctx, move || {
            store
                .chats()?
                .items(bot, None, Some(Status::NeedsYou), false, before, 25)
        }));
    }

    fn list(&mut self, ui: &mut Ui, sessions: &Store, listed: Option<&Listed>) -> Option<Visit> {
        let mut next = None;
        let asking = listed.is_some_and(|row| row.asking().next().is_some());
        let visit = listed.and_then(|row| questions(ui, row));
        match &self.page {
            Some(Ok(page)) => {
                if page.items.is_empty() && !asking {
                    ui.weak("No items need you.");
                }
                for item in &page.items {
                    let title = format!("#{} · {}", item.number, item.title);
                    if ui
                        .add(egui::Button::new(&title).frame(false).truncate())
                        .on_hover_text(&title)
                        .clicked()
                    {
                        let mut selected = Selected::new(item.number);
                        selected.load(ui.ctx(), sessions, self.bot, item.revision);
                        self.selected = Some(selected);
                    }
                }
                next = page.next_before;
            }
            Some(Err(error)) => {
                ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string());
                if ui.button("Retry").clicked() {
                    self.load(ui.ctx(), sessions);
                }
            }
            None => {
                crate::motion::spinner(ui);
            }
        }
        if !self.cursors.is_empty() || next.is_some() {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.cursors.is_empty(), egui::Button::new("Previous"))
                    .clicked()
                {
                    self.cursors.pop();
                    self.load(ui.ctx(), sessions);
                }
                if ui
                    .add_enabled(next.is_some(), egui::Button::new("Next"))
                    .clicked()
                    && let Some(next) = next
                {
                    self.cursors.push(next);
                    self.load(ui.ctx(), sessions);
                }
            });
        }
        visit
    }

    /// Whether it closes, and the chat to open then. `listed` is the bot as the sidebar has it.
    pub(super) fn show(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        listed: Option<&Listed>,
    ) -> (bool, Option<Visit>) {
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            self.page = Some(result);
            ctx.request_discard("size the bot item list after loading");
        }
        if let Some(selected) = &mut self.selected
            && selected.poll(ctx)
        {
            crate::toast::info(ctx, "Reply saved on the bot item.");
            return (true, None);
        }
        let id = egui::Id::new(("bot-needs", self.bot));
        let area = egui::Area::new(id)
            .kind(egui::UiKind::Modal)
            .order(egui::Order::Foreground)
            .fixed_pos(self.at + egui::vec2(10., 0.))
            .constrain(true)
            .sense(egui::Sense::hover());
        let mut explicit = false;
        let mut visit = None;
        let modal = egui::Modal::new(id)
            .area(area)
            .backdrop_color(egui::Color32::from_black_alpha(36))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 72.).clamp(240., 420.));
                ui.label(
                    RichText::new(format!("Needs you · {}", self.name))
                        .strong()
                        .size(15.),
                );
                if let Some(selected) = &mut self.selected {
                    let room = (ctx.screen_rect().height() - 394.).clamp(90., 268.);
                    selected.body(ui, self.bot, sessions, room, None);
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt(("bot-question", self.bot, self.cursors.last()))
                        .max_height((ctx.screen_rect().height() - 175.).clamp(120., 530.))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            visit = self.list(ui, sessions, listed);
                        });
                }
                ui.horizontal(|ui| {
                    let can_exit = self.selected.as_ref().is_none_or(|s| s.saving.is_none());
                    let clean = self.selected.as_ref().is_none_or(|s| s.draft.is_empty());
                    if self.selected.is_some()
                        && controls::ghost_button(ui, can_exit && clean, "Back").clicked()
                    {
                        self.selected = None;
                        self.load(ctx, sessions);
                    }
                    explicit = controls::ghost_button(
                        ui,
                        can_exit,
                        if clean { "Close" } else { "Discard reply" },
                    )
                    .clicked();
                });
            });
        let close = explicit
            || visit.is_some()
            || (modal.should_close()
                && self
                    .selected
                    .as_ref()
                    .is_none_or(|s| s.draft.is_empty() && s.saving.is_none()));
        (close, visit)
    }
}

impl Desktop {
    pub(crate) fn bot_needs_activity(&mut self, ui: &mut Ui) -> bool {
        if !self.settings.bots.enabled {
            return false;
        }
        self.bot_list.refresh(ui.ctx(), &self.sessions);
        let mut action = None;
        let shown = self
            .bot_list
            .visible(&self.settings)
            .filter(|row| row.needs > 0)
            .collect::<Vec<_>>();
        if shown.is_empty() {
            return false;
        }
        egui::ScrollArea::vertical()
            .id_salt("needs-you-bots")
            .max_height((ui.available_height() * 0.35).max(52.))
            .show(ui, |ui| {
                ui.weak("Needs you");
                for row in shown {
                    let label = format!("{} · {}", row.bot.role.name, row.needs);
                    let button = ui
                        .add(egui::Button::new(&label).frame(false).truncate())
                        .on_hover_text(label);
                    if button.clicked() {
                        action = Some(Ask::Needs(row.bot.id, button.rect.right_top()));
                    }
                }
            });
        ui.separator();
        if let Some(ask) = action {
            self.bot_action(ui.ctx(), ask);
        }
        true
    }
}
