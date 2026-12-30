//! Look around on a bot's Home, as on Orca's bot page: what the bot suggests, and when it looks.
//! What an agent wrote is shown as plain text. Accepting it adds an item and starts nothing.
use super::{Desktop, Visit, controls, theme};
use crate::{
    chat::FileAction,
    job::Job,
    right_sidebar::Activity,
    terminal::{Link, LinkClick},
};
use eframe::egui::{self, Context, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider,
        bots::Bot,
        schedule::look_around::{
            App, Consent, Every, FOCUS_CHARS, LookAround, focus_text, supported,
        },
    },
};
use std::{collections::HashSet, io};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Looking {
    /// One change at a time; it ends with what to tell the user, if anything.
    writing: Option<Job<Option<String>>>,
    error: Option<String>,
    /// What the owner typed to look for, until it is saved, and whether that was tried.
    focus: Option<String>,
    sent: bool,
    keeping: Option<Job<()>>,
    /// Look now was asked for. It starts once what was typed is saved.
    look_next: bool,
    /// The suggestions that were new when the list came on show, and the pass that last drew it.
    fresh: HashSet<Uuid>,
    pass: u64,
    marking: Option<Job<()>>,
    reviewing: Option<Job<Consent>>,
    reviewed: Option<Consent>,
}

fn times(every: Every) -> &'static str {
    match every {
        Every::WhenAsked => "Only with Look now",
        Every::Morning => "Weekdays, 8 AM",
        Every::TwiceDaily => "Weekdays, 8 AM and 1 PM",
        Every::FourHours => "Weekdays, every 4 hours, 8 AM to 8 PM",
    }
}

impl Looking {
    /// True after a write, so that what is listed can follow it.
    pub(super) fn poll(&mut self, ctx: &Context) -> bool {
        if let Some(result) = self.reviewing.as_ref().and_then(Job::poll) {
            self.reviewing = None;
            match result {
                Ok(review) => self.reviewed = Some(review),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let marked = self.marking.as_ref().and_then(Job::poll).is_some();
        if marked {
            self.marking = None;
        }
        let Some(result) = self.writing.as_ref().and_then(Job::poll) else {
            return marked;
        };
        self.writing = None;
        match result {
            Ok(note) => {
                if let Some(note) = note {
                    crate::toast::info(ctx, note);
                }
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        true
    }

    fn write(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        change: impl FnOnce(&Chats) -> io::Result<Option<String>> + Send + 'static,
    ) {
        let store = sessions.clone();
        self.error = None;
        self.writing = Some(Job::start(ctx, move || change(&store.chats()?)));
    }

    fn resolve(&mut self, ctx: &Context, sessions: &Store, bot: Uuid, id: Uuid, accept: bool) {
        self.write(ctx, sessions, move |chats| {
            let item = chats.resolve_look_suggestion(bot, id, accept)?;
            Ok(item.map(|number| format!("Added to Planned as #{number}.")))
        });
    }

    pub(super) fn suggestions(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        bot: Uuid,
        look: &LookAround,
    ) -> Option<String> {
        let pass = ui.ctx().cumulative_pass_nr();
        if pass > self.pass + 1 {
            self.fresh.clear();
        }
        self.pass = pass;
        if look.suggestions.is_empty() {
            return None;
        }
        let mut opened = None;
        let mut seen = Vec::new();
        ui.label(RichText::new(format!("Suggestions · {}", look.suggestions.len())).strong());
        let free = self.writing.is_none();
        for suggestion in &look.suggestions {
            let fresh = self.fresh.contains(&suggestion.id);
            let title = ui.push_id(suggestion.id, |ui| {
                let title = ui.horizontal_top(|ui| {
                    if suggestion.unseen || fresh {
                        let size = egui::vec2(6., ui.text_style_height(&egui::TextStyle::Body));
                        let (rect, dot) = ui.allocate_exact_size(size, egui::Sense::hover());
                        dot.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "New")
                        });
                        let ink = theme::palette(ui.ctx()).unread;
                        ui.painter().circle_filled(rect.center(), 3., ink);
                    }
                    ui.add(egui::Label::new(&suggestion.title).wrap());
                });
                for text in [&suggestion.why, &suggestion.ask] {
                    ui.add(egui::Label::new(RichText::new(text).weak()).wrap());
                }
                for link in &suggestion.links {
                    // The whole target, never a name for it: a bot wrote it.
                    if ui.link(link).clicked() {
                        opened = Some(link.clone());
                    }
                }
                ui.horizontal(|ui| {
                    let add = ui.add_enabled(free, egui::Button::new("Add as item"));
                    let add = add.on_hover_text("Adds a planned item. No agent starts.");
                    let dismiss = controls::ghost_button(ui, free, "Dismiss");
                    if add.clicked() || dismiss.clicked() {
                        self.resolve(ui.ctx(), sessions, bot, suggestion.id, add.clicked());
                    }
                });
                title.response.rect
            });
            if suggestion.unseen && !fresh && ui.is_rect_visible(title.inner) {
                seen.push(suggestion.id);
            }
        }
        ui.add_space(8.);
        ui.separator();
        // As in a group's room, being on show in the window in use is what makes it seen.
        if !seen.is_empty() && self.marking.is_none() && ui.input(|i| i.focused) {
            self.fresh.extend(&seen);
            let store = sessions.clone();
            self.marking = Some(Job::start(ui.ctx(), move || {
                store.chats()?.mark_look_suggestions_seen(bot, &seen)
            }));
        }
        opened
    }

    pub(super) fn settings(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot, look: &LookAround) {
        let id = bot.id;
        ui.add_space(8.);
        if !supported(bot.provider) {
            ui.separator();
            ui.label(RichText::new("Look around").strong());
            ui.weak(format!(
                "Not available for {:?} bots. A look may only read, and Ruca has a read-only mode only for Codex and Claude.",
                bot.provider
            ));
            return;
        }
        let free = self.writing.is_none();
        let on = look.schedule.is_some();
        let mut wanted = on;
        ui.add_enabled_ui(free, |ui| {
            controls::switch_row(ui, &mut wanted, "Look around")
        });
        if wanted != on {
            self.write(ui.ctx(), sessions, move |chats| {
                chats.set_look_around(id, wanted.then_some(Every::WhenAsked))?;
                Ok(None)
            });
        }
        ui.weak(match bot.provider {
            Provider::Claude => "Each look starts Claude in this bot’s workspace and uses your Claude plan, like a short chat. It can only read and search the files in this workspace, hidden ones included, and suggests next steps here. It runs without your and the workspace’s Claude settings, CLAUDE.md files, hooks, skills, MCP servers and plugins, so a key or gateway set only in those settings isn’t used.",
            _ => "Each look starts Codex in this bot’s workspace and uses your Codex plan, like a short chat. It only reads, without your Codex settings, MCP servers, apps or plugins, and suggests next steps here.",
        });
        if let Some(schedule) = &look.schedule {
            let mut every = look.every;
            ui.add_enabled_ui(free, |ui| {
                let caption = ui.label("How often");
                let combo = egui::ComboBox::from_id_salt(("look-around", id))
                    .selected_text(every.map_or("Another schedule", times))
                    .width(ui.available_width().min(260.))
                    .truncate()
                    .show_ui(ui, |ui| {
                        for choice in Every::ALL {
                            ui.selectable_value(&mut every, Some(choice), times(choice));
                        }
                    })
                    .response;
                controls::label_combo(&combo, caption.id);
            });
            if every != look.every {
                self.write(ui.ctx(), sessions, move |chats| {
                    chats.set_look_around(id, every)?;
                    Ok(None)
                });
            }
            self.focus_field(ui, id, look);
            self.sources(ui, sessions, bot, look);
            if look.every != Some(Every::WhenAsked) && !bot.paused {
                let next = crate::automations::next_run_of(schedule, crate::sidebar::now_ms());
                ui.weak(format!("Next look: {next}, while Ruca runs."));
            }
        }
        // One that was running when it was turned off can still be stopped.
        if let Some(run) = look.last.as_ref().filter(|_| look.running()) {
            let run = run.id;
            ui.horizontal(|ui| {
                crate::motion::spinner(ui);
                ui.label("Looking around…");
                if controls::ghost_button(ui, free, "Stop").clicked() {
                    self.write(ui.ctx(), sessions, move |chats| {
                        chats.stop_look(id, run)?;
                        Ok(None)
                    });
                }
            });
        } else if on {
            if ui
                .add_enabled(free && !self.look_next, egui::Button::new("Look now"))
                .clicked()
            {
                self.look_next = true;
                // A save that failed is tried again.
                self.sent = false;
                ui.ctx().request_repaint();
            }
            if let Some(run) = &look.last {
                let ago = crate::chat::ago(run.created_ms, crate::sidebar::now_ms());
                let result = match (run.state.as_str(), &run.error) {
                    ("completed", _) if look.unreadable => {
                        "Its answer wasn’t a list of suggestions. Read it under Chats.".to_owned()
                    }
                    ("completed", _) if look.suggestions.is_empty() => {
                        "No open suggestions.".to_owned()
                    }
                    ("completed", _) => String::new(),
                    (_, Some(error)) => format!("It didn’t finish. {error}"),
                    _ => "It didn’t finish.".to_owned(),
                };
                ui.weak(format!("Last look: {ago}. {result}").trim_end());
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
        }
    }

    fn sources(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot, look: &LookAround) {
        let id = bot.id;
        let free = self.writing.is_none() && self.reviewing.is_none();
        let active = look.apps.len();
        ui.collapsing(format!("Connected task lists ({active})"), |ui| {
            ui.weak(format!(
                "Review checks your signed-in identity with the service. After you approve, Ruca reads up to six task titles and links per list and shares them with {:?} on every look, including scheduled looks. The agent can quote them in its chat and suggestions. It gets no access to the apps. Turning Look around off disconnects all lists.", bot.provider
            ));
            for app in App::ALL {
                let label = app.name();
                if look.apps.contains(&app) {
                    if controls::ghost_button(ui, free, &format!("Disconnect {label}")).clicked() {
                        self.write(ui.ctx(), sessions, move |chats| {
                            chats.disconnect_look_source(id, app)?;
                            Ok(None)
                        });
                    }
                    continue;
                }
                if ui.add_enabled(free, egui::Button::new(format!("Review {label}"))).clicked() {
                    self.error = None;
                    self.reviewed = None;
                    let store = sessions.clone();
                    self.reviewing = Some(Job::start(ui.ctx(), move || {
                        store.chats()?.review_look_source(id, app)
                    }));
                }
                if let Some(review) = self.reviewed.as_ref()
                    .filter(|review| review.bot() == id && review.app() == app).cloned() {
                    ui.label(format!("{} · {} · {}", review.account(), review.viewer(), app.scope()));
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(free, egui::Button::new(format!("Share {label} titles and links"))).clicked() {
                            self.reviewed = None;
                            self.write(ui.ctx(), sessions, move |chats| {
                                chats.connect_look_source(&review)?;
                                Ok(None)
                            });
                        }
                        if controls::ghost_button(ui, free, "Cancel").clicked() {
                            self.reviewed = None;
                        }
                    });
                }
            }
            if self.reviewing.is_some() { crate::motion::spinner(ui); }
        });
    }

    /// Saves what the owner typed once they leave the field, also when its page went with it.
    /// Every save goes through here, one after another, so that an older text never comes last.
    pub(super) fn keep_focus(&mut self, ctx: &Context, sessions: &Store, bot: Uuid) {
        if let Some(result) = self.keeping.as_ref().and_then(Job::poll) {
            self.keeping = None;
            if let Err(error) = result {
                self.error = Some(error.to_string());
                self.look_next = false;
            }
        }
        if self.keeping.is_some() {
            return;
        }
        if let Some(focus) = self.focus.clone()
            && !self.sent
            && (self.look_next || !ctx.memory(|memory| memory.has_focus(focus_id(bot))))
        {
            self.sent = true;
            self.error = None;
            let store = sessions.clone();
            self.keeping = Some(Job::start(ctx, move || {
                store.chats()?.set_look_focus(bot, &focus)
            }));
        } else if self.look_next && self.writing.is_none() {
            self.look_next = false;
            self.write(ctx, sessions, move |chats| {
                chats.look_now(bot, &ruca_workspace::program::path()?)?;
                Ok(None)
            });
        }
    }

    /// Ruca is closing: what is typed is saved now, as no later frame will.
    pub(super) fn finish_focus(&self, sessions: &Store, bot: Uuid) -> io::Result<()> {
        match &self.focus {
            Some(focus) if !self.sent || self.keeping.is_some() => {
                // A write under way has an older text and must not come last.
                let limit = std::time::Duration::from_secs(3);
                self.keeping.iter().for_each(|job| drop(job.settle(limit)));
                sessions.chats()?.set_look_focus(bot, focus)
            }
            _ => Ok(()),
        }
    }

    fn focus_field(&mut self, ui: &mut Ui, bot: Uuid, look: &LookAround) {
        let field = focus_id(bot);
        let editing = ui.memory(|memory| memory.has_focus(field));
        // Saved: what is stored shows again, so that it follows a change made in another window.
        // An older text may still be on its way there, so only once this one was saved.
        let saved = self.sent && self.keeping.is_none() && self.error.is_none();
        if saved && !editing && self.focus.as_deref().map(focus_text).as_ref() == Some(&look.focus)
        {
            self.focus = None;
        }
        let mut text = self.focus.clone().unwrap_or_else(|| look.focus.clone());
        let caption = ui.label("Look for");
        let input = egui::TextEdit::singleline(&mut text)
            .id(field)
            .char_limit(FOCUS_CHARS)
            .desired_width(ui.available_width().min(420.))
            .hint_text("PRs waiting on me, failing checks, issues due this week");
        let input = ui.add(input).labelled_by(caption.id);
        if input.gained_focus() {
            self.sent = false;
        }
        if input.changed() {
            self.focus = Some(text);
            self.sent = false;
        }
        ui.weak("Optional. Leave empty to look for anything waiting on you.");
    }
}

fn focus_id(bot: Uuid) -> egui::Id {
    egui::Id::new(("look-around-focus", bot))
}

impl Desktop {
    pub(super) fn show_suggestions(&mut self, bot: Uuid) -> io::Result<()> {
        let folder = self.sessions.chats()?.bot(bot)?.cwd;
        self.bot_list.panel.show_list(bot);
        if self.bot_list.panel.shown() == Some(bot) {
            self.activity = Activity::BotHome;
        }
        self.show_side(crate::side_room::Side::Right);
        self.request_bot(Visit::home(bot, folder));
        Ok(())
    }

    /// A bot wrote the link. It opens only as a web address or as a file inside the bot's folder.
    pub(super) fn open_suggestion_link(
        &mut self,
        ctx: &Context,
        bot: Uuid,
        link: String,
    ) -> io::Result<()> {
        if crate::chat::web_link(&link) {
            self.open_link(ctx, Link::Url(link), LinkClick::Open);
            return Ok(());
        }
        let folder = self.sessions.chats()?.bot(bot)?.cwd;
        let workspace = self.workspace.clone().unwrap_or_default();
        if ruca_workspace::reach::real(&workspace).ok().as_ref() != Some(&folder) {
            return Err(io::Error::other(
                "This file is in the bot’s own workspace. Open the bot’s Home Chat first, then the file.",
            ));
        }
        let front = self.benches.get(&workspace).map_or(0, |tabs| tabs.front);
        // A bare path is no address: `#`, `?` and `%` belong to the file's name.
        let link = match link.starts_with("file:") {
            true => link,
            false => format!("#orca-native-chat-file={}", link.replace('%', "%25")),
        };
        self.chat_file_action(ctx, &workspace, front, &workspace, FileAction::Open(link));
        Ok(())
    }
}
