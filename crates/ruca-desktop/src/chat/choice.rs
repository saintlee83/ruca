//! How a new chat is set up before its first message: its agent and what the row under the message
//! box offers. It is kept with the message that is not sent, or alone until one was written, and
//! goes with that message.
use super::{
    Chat, Provider, Store, Uuid,
    documents::Destination,
    drafts::{About, Host, Piece, private},
    egui,
    model_choice::Reasoning,
    model_lists::{Offer, Source},
};
use ruca_sessions::chat::{codex::Selection, options::validate_model};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(super) const AGENT_GONE: &str = "The agent or bot chosen for this new chat is not available. Check the agent and the permissions before you send.";
pub(super) const MODEL_GONE: &str =
    "The model chosen for this new chat is not offered any more. It uses the default model.";
pub(super) const FOR_ANOTHER: &str = "This message was written for another agent or bot. Check the agent and the permissions before you send.";
pub(super) const UNREAD: &str = "How this new chat was set up could not be read. Check the agent and the permissions before you send.";

/// As it is stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Choice {
    agent: Provider,
    model: Option<String>,
    /// The agent itself listed the model, so that it can tell when it is gone. Others were typed.
    listed: bool,
    effort: Option<String>,
    fast: bool,
    /// Whether model and effort were picked for this chat. Codex otherwise takes those of the
    /// profile, as they are by then.
    explicit: bool,
    /// None is the agent's own settings.
    permission: Option<String>,
    /// It is what Permissions for new chats says by then.
    default_permission: bool,
    goal: bool,
    plan: bool,
}

#[derive(Default)]
pub(super) struct Setup {
    /// The user set the chat up, and no message that it was for has gone since.
    pub picked: bool,
    /// Something was in the message box since.
    used: bool,
    /// That of the new chat while the pane shows another chat.
    pub parked: Option<Choice>,
    /// The model that the agent has listed.
    listed: Option<String>,
    /// The agent is to be asked whether it still has that one.
    asks: bool,
    /// The chat came back while the installed agents were still looked for.
    waits: bool,
    /// What is not as it was chosen, until the user chooses again or the message is sent.
    note: Option<&'static str>,
}

impl Setup {
    pub fn picks(&mut self) {
        (self.picked, self.used) = (true, false);
        (self.waits, self.note) = (false, None);
    }

    pub fn sent(&mut self) {
        (self.picked, self.note) = (false, None);
    }

    /// It is kept also while nothing is written, as in Orca.
    pub fn stands_alone(&self) -> bool {
        self.picked
    }

    /// Whether the message box is `filled` now. Once it is emptied, the choice goes along.
    pub fn goes_with(&mut self, filled: bool) {
        self.picked &= filled || !self.used;
        self.used = filled;
    }
}

impl Chat {
    /// The user has set up the new chat.
    pub(super) fn picks(&mut self) {
        if self.current.is_none() {
            self.setup.picks();
        }
    }

    /// `here`: the pane shows the new chat, and not another one.
    pub(super) fn choice_of_new_chat(&self, here: bool) -> Choice {
        if let Some(parked) = self.setup.parked.as_ref().filter(|_| !here) {
            return parked.clone();
        }
        let explicit = self.reasoning.explicit;
        let follows = self.provider == Provider::Codex && !explicit;
        // A piece with a credential is not kept, and the permissions would be lost with it.
        let model = self.model.clone().filter(|model| !private(model));
        let own = (!follows).then(|| self.reasoning.selection(&model));
        let Selection {
            model,
            effort,
            fast,
        } = own.unwrap_or_default();
        Choice {
            agent: self.provider,
            listed: model.is_some() && self.setup.listed == model,
            model,
            effort,
            fast,
            explicit,
            permission: (self.permission.clone()).filter(|_| !self.default_permission),
            default_permission: self.default_permission,
            goal: self.goal_mode,
            plan: self.plan.new_chat,
        }
    }

    /// A message of a new chat came back with `pieces`, which say how that was set up. What is not
    /// possible any more is left at the default, but the agent is never allowed more than was
    /// chosen. `ours`: the chat was set up otherwise since.
    pub(super) fn set_up_again(
        &mut self,
        ctx: &egui::Context,
        to: Destination<'_>,
        pieces: &[Piece],
        ours: bool,
    ) {
        let (mut bot, mut choice, mut unread) = (None, None, false);
        for piece in pieces {
            match piece.read() {
                Some(About::Bot) => bot = Some(piece.id),
                Some(About::Choice(kept)) => choice = Some(kept),
                None => unread |= piece.sets_up(),
                _ => {}
            }
        }
        self.earlier_plan_mode(to.sessions, choice.is_some());
        if ours {
            // The limits were not among what was chosen since.
            self.plan.new_chat |= choice.as_ref().is_some_and(|kept| kept.plan);
            if self.default_permission {
                let limits = choice.filter(|kept| !kept.default_permission);
                // A bot has limits of its own, and each agent its own settings.
                let own = |kept: &Choice| kept.permission.is_none() && kept.agent != self.provider;
                if unread {
                    self.ask_first(UNREAD);
                } else if self.bot.is_none() && (bot.is_some() || limits.as_ref().is_some_and(own))
                {
                    self.ask_first(FOR_ANOTHER);
                } else if let Some(kept) = limits {
                    (self.default_permission, self.permission) = (false, kept.permission);
                }
            }
            return;
        }
        if bot.is_none() && choice.is_none() && !unread {
            return;
        }
        let known = |bot: &Uuid| {
            crate::bots::enabled(ctx) && self.bots.iter().any(|known| known.id == *bot)
        };
        self.bot = bot.filter(known);
        // Without words it stays until some were written.
        self.setup.picks();
        (self.model, self.reasoning) = Default::default();
        self.model_query.clear();
        self.updated = None;
        if let Some(choice) = choice {
            self.default_permission = choice.default_permission;
            self.permission = match choice.default_permission {
                true => Some(self.behavior.permission.mode().to_owned()),
                false => choice.permission,
            };
            (self.goal_mode, self.plan.new_chat) = (choice.goal, choice.plan);
            let host = to.workspace.drafts;
            let waits = host.is_some_and(|host| host.searching);
            if waits || self.offers(host, choice.agent) {
                self.provider = choice.agent;
                let listed = choice.model.clone().filter(|_| choice.listed);
                self.take_model(Selection {
                    model: choice.model,
                    effort: choice.effort,
                    fast: choice.fast,
                });
                self.reasoning.explicit |= choice.explicit;
                (self.setup.asks, self.setup.listed) = (listed.is_some(), listed);
                self.setup.waits = waits;
            } else if self.bot.is_none() {
                self.leave_agent(host);
            }
        }
        if unread {
            self.ask_first(UNREAD);
        }
        if self.bot != bot {
            self.ask_first(AGENT_GONE);
        }
        self.keep_files(to.workspace.cwd);
    }

    /// The files of the draft are for the agent or bot that is shown now.
    fn keep_files(&mut self, cwd: &Path) {
        let id = (self.pictures).paste_scope(cwd, None, self.provider, None);
        (self.documents).moves_to(self.bot.map_or(id, |bot| id.with(bot)));
    }

    /// Whether a new chat can be held with `agent`. The setting is about programs: where none was
    /// found, the search for them failed.
    fn offers(&self, host: Option<Host<'_>>, agent: Provider) -> bool {
        let there = |list: &[Provider]| list.is_empty() || list.contains(&agent);
        there(host.map_or(&[], |host| host.offered))
            && there(self.providers.as_deref().unwrap_or_default())
    }

    /// The agent that was chosen is not there: another one gets the message, once the user agrees.
    fn leave_agent(&mut self, host: Option<Host<'_>>) {
        let offered = host.map_or(&[][..], |host| host.offered);
        let another = offered.iter().find(|agent| self.offers(host, **agent));
        self.provider = another.copied().unwrap_or(self.provider);
        (self.model, self.reasoning) = Default::default();
        self.updated = None;
        if self.permission.is_none() {
            // The settings of the one that is gone do not hold for another.
            self.ask_first(AGENT_GONE);
        }
        self.setup.note = Some(AGENT_GONE);
    }

    /// It is not known what the agent was allowed, so it asks before it does anything.
    fn ask_first(&mut self, note: &'static str) {
        (self.default_permission, self.permission) = (false, Some("ask".to_owned()));
        self.setup.note = Some(note);
    }

    /// Whether the agent of a chat that came back may still be found. Once the search has ended
    /// without it, the chat leaves it, and what is kept stays until the user changes something.
    pub(super) fn awaits_agent(&mut self, host: Option<Host<'_>>, cwd: &Path) -> bool {
        if !self.setup.waits || self.current.is_some() {
            return false;
        }
        if host.is_some_and(|host| host.searching) {
            return true;
        }
        self.setup.waits = false;
        if self.bot.is_none() && !self.offers(host, self.provider) {
            let kept = self.pieces(None, true);
            self.leave_agent(host);
            self.keep_files(cwd);
            let shown = self.pieces(None, true);
            self.recovery.shows(&self.prompt, &kept, &shown);
        }
        false
    }

    /// What the user has to know before the message goes, in the message box: a notice at the
    /// edge of the window would be gone before it is read.
    pub(super) fn setup_note(&self, ui: &mut egui::Ui) {
        if let Some(note) = self.setup.note.filter(|_| self.current.is_none()) {
            let label = ui.colored_label(ui.visuals().warn_fg_color, note);
            ui.ctx().accesskit_node_builder(label.id, |node| {
                node.set_live(egui::accesskit::Live::Polite);
            });
            if note == AGENT_GONE && self.bot.is_none() {
                crate::settings::install::chat_button(ui, self.provider, false);
            }
        }
    }

    fn take_model(&mut self, pick: Selection) {
        let agent = self.provider;
        let named = |model: &String| validate_model(agent, model).is_ok();
        if self.bot.is_some() {
            return;
        }
        if pick.model.as_ref().is_none_or(named) && pick.validate(agent).is_ok() {
            self.model = pick.model;
            (self.reasoning.effort, self.reasoning.fast) = (pick.effort, pick.fast);
        } else {
            self.default_model();
        }
    }

    /// The agent's own default, also for Codex, whose last choice can be the one that is gone.
    fn default_model(&mut self) {
        self.model = None;
        self.reasoning = Reasoning::explicit(self.provider == Provider::Codex);
        self.setup.listed = None;
    }

    /// The bot of a new chat can be deleted while its message is written. The agent that gets it
    /// then does not have the bot's limits.
    pub(super) fn check_bot(&mut self, cwd: &Path) {
        let gone = |bot: &mut Uuid| !self.bots.iter().any(|known| known.id == *bot);
        if self.bot.take_if(gone).is_none() {
            return;
        }
        if self.current.is_none() {
            self.ask_first(AGENT_GONE);
            self.keep_files(cwd);
        } else if let Some(parked) = &mut self.setup.parked {
            (parked.default_permission, parked.permission) = (false, Some("ask".to_owned()));
        }
    }

    /// Notes whether the agent lists the model of a new chat, and leaves one that it listed before
    /// and does not any more.
    pub(super) fn check_model(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        source: &Source,
        offer: &Offer,
    ) {
        // Gemini lists fewer without a sign-in, so that one it leaves out is not gone.
        if self.current.is_some() || self.setup.waits || self.provider == Provider::Gemini {
            return;
        }
        let Some(model) = &self.model else { return };
        if !offer.told {
            if std::mem::take(&mut self.setup.asks) {
                source.ask(ctx, sessions);
            }
        } else if offer.models.iter().any(|(id, _)| id == model) {
            if self.setup.listed.as_ref() != Some(model) {
                self.setup.listed = Some(model.clone());
            }
        } else if self.setup.listed.as_ref() == Some(model) {
            self.default_model();
            self.setup.note = Some(MODEL_GONE);
        }
    }
}
