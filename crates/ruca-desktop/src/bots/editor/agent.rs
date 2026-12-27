//! The question before a bot gets another agent: Orca's words, and all that changes with it.
use crate::{bots::HOME_TITLE, controls, job::Job, theme};
use eframe::egui::{self, RichText};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Provider,
        bots::{
            Bot,
            agent::{Edit, Effects},
        },
        options,
    },
};

#[cfg(all(test, unix))]
mod tests;

/// The Home Chat so far and the name it has now, when it stays as another chat.
pub(super) type Kept = Option<(Uuid, String)>;

pub(super) struct Switch {
    before: Bot,
    edit: Edit,
    permission: Option<&'static str>,
    review: Option<Job<Effects>>,
    /// What changes when the owner agrees, and nothing else.
    shown: Option<Effects>,
    apply: Option<Job<Kept>>,
    error: Option<String>,
}

pub(super) enum Answer {
    Waiting,
    Canceled,
    Switched(Kept),
}

/// Whether `provider` has this permission mode for its chats.
pub(super) fn holds(provider: Provider, mode: &str) -> bool {
    provider != Provider::OpenCode && options::permissions(provider).contains(&mode)
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl Switch {
    /// `permission` is the mode for the chats of every bot.
    pub(super) fn ask(
        ctx: &egui::Context,
        sessions: &Store,
        before: Bot,
        edit: Edit,
        permission: Option<&'static str>,
    ) -> Self {
        let mut switch = Self {
            before,
            edit,
            permission,
            review: None,
            shown: None,
            apply: None,
            error: None,
        };
        switch.look(ctx, sessions);
        switch
    }

    fn look(&mut self, ctx: &egui::Context, sessions: &Store) {
        let (store, edit) = (sessions.clone(), self.edit.clone());
        self.shown = None;
        self.review = Some(Job::start(ctx, move || {
            store.chats()?.review_bot_agent(&edit)
        }));
    }

    fn apply(&mut self, ctx: &egui::Context, sessions: &Store) {
        let Some(shown) = self.shown.clone() else {
            return;
        };
        let (store, edit, permission) = (sessions.clone(), self.edit.clone(), self.permission);
        self.error = None;
        self.apply = Some(Job::start(ctx, move || {
            store.chats()?.switch_bot_agent(&edit, &shown, permission)
        }));
    }

    /// What changes, one line each.
    fn lines(&self, shown: &Effects) -> Vec<String> {
        let (old, new) = (
            format!("{:?}", self.edit.agent),
            format!("{:?}", self.edit.provider),
        );
        let mut lines =
            vec!["Kept: its role, picture, memories, items and automations.".to_owned()];
        if shown.chats > 0 {
            let goes = if shown.chats == 1 { "goes" } else { "go" };
            let mut line = format!(
                "Its {} so far {goes} on with {old}",
                count(shown.chats, "chat", "chats")
            );
            if shown.queued > 0 {
                line += &format!(
                    ", with {}",
                    count(shown.queued, "unsent message", "unsent messages")
                );
            }
            lines.push(line + ".");
        }
        if shown.groups > 0 {
            lines.push(format!(
                "It also starts fresh in {}, without what it said there so far.",
                count(shown.groups, "group", "groups")
            ));
        }
        let (was, now) = (&self.before.settings, &self.edit.settings);
        if was.model.is_some() && now.model.is_none() {
            lines.push(format!(
                "Its model for new chats goes back to the default of {new}."
            ));
        }
        if was.effort.is_some() && now.effort.is_none() {
            lines.push("Its reasoning effort goes back to the default.".into());
        }
        if was.fast && !now.fast {
            lines.push("Its fast mode is turned off.".into());
        }
        if was
            .permission
            .as_deref()
            .is_some_and(|mode| !holds(self.edit.provider, mode))
        {
            lines.push(format!(
                "{new} does not have its permission mode. New chats start with the default instead."
            ));
        }
        if !shown.automations.is_empty() {
            lines.push(format!(
                "Turned off: “{}”. The extra arguments are for {old}. Change them in Automations, then turn it on again.",
                shown.automations.join("”, “")
            ));
        }
        if shown.look_around {
            lines.push("Look around is turned off. It needs a Codex or Claude bot.".into());
        }
        lines
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, sessions: &Store) -> Answer {
        if let Some(found) = self.review.as_ref().and_then(Job::poll) {
            self.review = None;
            match found {
                Ok(effects) => self.shown = Some(effects),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(done) = self.apply.as_ref().and_then(Job::poll) {
            self.apply = None;
            match done {
                Ok(kept) => return Answer::Switched(kept),
                Err(error) => {
                    self.error = Some(error.to_string());
                    // The question shows what there is now before it can be agreed to again.
                    self.look(ctx, sessions);
                }
            }
        }
        let p = theme::palette(ctx);
        let busy = self.apply.is_some();
        let name = &self.edit.role.name;
        let agent = format!("{:?}", self.edit.provider);
        let mut apply = false;
        let modal = egui::Modal::new(egui::Id::new("switch-bot-agent"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 380.);
                ui.label(
                    RichText::new(format!("Switch {name} to {agent}?"))
                        .size(16.)
                        .strong(),
                );
                controls::dialog_body(ui, 130., |ui| {
                    if let Some(shown) = &self.shown {
                        ui.label(if shown.home {
                            format!("{name}’s {HOME_TITLE} starts fresh on {agent}. The current conversation stays among its chats.")
                        } else {
                            format!("New chats of {name} start with {agent}.")
                        });
                        for line in self.lines(shown) {
                            ui.weak(format!("• {line}"));
                        }
                    } else if self.review.is_some() {
                        ui.spinner();
                    }
                    if let Some(error) = &self.error {
                        ui.colored_label(p.destructive, error);
                    }
                });
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    let label = if busy {
                        "Switching…".to_owned()
                    } else {
                        format!("Switch to {agent}")
                    };
                    apply =
                        controls::primary_button(ui, self.shown.is_some() && !busy, &label).clicked();
                    if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if apply {
            self.apply(ctx, sessions);
        } else if !busy && modal.should_close() {
            return Answer::Canceled;
        }
        Answer::Waiting
    }
}
