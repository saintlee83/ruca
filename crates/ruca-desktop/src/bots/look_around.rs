//! Look around on a bot's Home, as on Orca's bot page: what the bot suggests, and when it looks.
//! What an agent wrote is shown as plain text. Accepting it adds an item and starts nothing.
use super::{controls, theme};
use crate::job::Job;
use eframe::egui::{self, Context, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats,
        bots::Bot,
        schedule::look_around::{Every, LookAround, supported},
    },
};
use std::io;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Looking {
    /// One change at a time; it ends with what to tell the user, if anything.
    writing: Option<Job<Option<String>>>,
    error: Option<String>,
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
        let Some(result) = self.writing.as_ref().and_then(Job::poll) else {
            return false;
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
    ) {
        if look.suggestions.is_empty() {
            return;
        }
        ui.label(RichText::new(format!("Suggestions · {}", look.suggestions.len())).strong());
        let free = self.writing.is_none();
        for suggestion in &look.suggestions {
            ui.push_id(suggestion.id, |ui| {
                ui.add(egui::Label::new(&suggestion.title).wrap());
                for text in [&suggestion.why, &suggestion.ask] {
                    ui.add(egui::Label::new(RichText::new(text).weak()).wrap());
                }
                ui.horizontal(|ui| {
                    let add = ui.add_enabled(free, egui::Button::new("Add as item"));
                    let add = add.on_hover_text("Adds a planned item. No agent starts.");
                    let dismiss = controls::ghost_button(ui, free, "Dismiss");
                    if add.clicked() || dismiss.clicked() {
                        self.resolve(ui.ctx(), sessions, bot, suggestion.id, add.clicked());
                    }
                });
            });
        }
        ui.add_space(8.);
        ui.separator();
    }

    pub(super) fn settings(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot, look: &LookAround) {
        let id = bot.id;
        ui.add_space(8.);
        if !supported(bot.provider) {
            ui.separator();
            ui.label(RichText::new("Look around").strong());
            ui.weak(format!(
                "Not available for {:?} bots. A look may only read, and Ruca has a read-only mode only for Codex.",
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
        ui.weak(
            "Each look starts Codex in this bot’s workspace and uses your Codex plan, like a short chat. It only reads, without your Codex settings, MCP servers, apps or plugins, and suggests next steps here.",
        );
        if let Some(schedule) = &look.schedule {
            let mut every = look.every;
            ui.add_enabled_ui(free, |ui| {
                let caption = ui.label("How often");
                egui::ComboBox::from_id_salt(("look-around", id))
                    .selected_text(every.map_or("Another schedule", times))
                    .width(ui.available_width().min(260.))
                    .truncate()
                    .show_ui(ui, |ui| {
                        for choice in Every::ALL {
                            ui.selectable_value(&mut every, Some(choice), times(choice));
                        }
                    })
                    .response
                    .labelled_by(caption.id);
            });
            if every != look.every {
                self.write(ui.ctx(), sessions, move |chats| {
                    chats.set_look_around(id, every)?;
                    Ok(None)
                });
            }
            if look.every != Some(Every::WhenAsked) {
                let next = crate::automations::next_run_of(schedule, crate::sidebar::now_ms());
                ui.weak(format!("Next look: {next}, while Ruca runs."));
            }
        }
        // One that was running when it was turned off can still be stopped.
        if let Some(run) = look.last.as_ref().filter(|_| look.running()) {
            let run = run.id;
            ui.horizontal(|ui| {
                ui.spinner();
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
                .add_enabled(free, egui::Button::new("Look now"))
                .clicked()
            {
                self.write(ui.ctx(), sessions, move |chats| {
                    chats.look_now(id, &std::env::current_exe()?)?;
                    Ok(None)
                });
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
}
