//! How a new chat is set up before its first message: its agent and what the row under the message
//! box offers. It is kept with the message that is not sent, or alone until one was written, and
//! goes with that message.
use super::{
    Chat, Provider, Store, Uuid,
    documents::Destination,
    drafts::{About, Piece},
    egui,
    model_choice::Reasoning,
    model_lists::{Offer, Source},
};
use ruca_sessions::chat::{codex::Selection, options::validate_model};
use serde::{Deserialize, Serialize};

pub(super) const AGENT_GONE: &str = "The agent or bot that your unsent message was for is not available. Check who gets it before you send.";
pub(super) const MODEL_GONE: &str = "The model chosen for your unsent message is not offered any more. The chat uses the default model.";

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
    lost: bool,
}

impl Setup {
    pub fn picks(&mut self) {
        (self.picked, self.used) = (true, false);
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
        let own = (!follows).then(|| self.reasoning.selection(&self.model));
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
    /// possible any more is left at the default. `ours`: the chat was set up otherwise since.
    pub(super) fn set_up_again(
        &mut self,
        ctx: &egui::Context,
        to: Destination<'_>,
        pieces: &[Piece],
        ours: bool,
    ) {
        let read = pieces.iter().map(|piece| (piece.id, piece.read()));
        let (mut bot, mut choice) = (None, None);
        for (id, about) in read {
            match about {
                Some(About::Bot) => bot = Some(id),
                Some(About::Choice(kept)) => choice = Some(kept),
                _ => {}
            }
        }
        self.earlier_plan_mode(to.sessions, choice.is_some());
        if ours || bot.is_none() && choice.is_none() {
            return;
        }
        let known = |bot: &Uuid| {
            crate::bots::enabled(ctx) && self.bots.iter().any(|known| known.id == *bot)
        };
        self.bot = bot.filter(known);
        self.setup.lost |= self.bot != bot;
        (self.model, self.reasoning) = Default::default();
        self.model_query.clear();
        self.updated = None;
        if let Some(choice) = choice {
            // The setting is about programs. Where none was found, the search for them failed.
            let offered = to.workspace.drafts.map_or(&[][..], |host| host.offered);
            let there = |list: &[Provider]| list.is_empty() || list.contains(&choice.agent);
            if there(offered) && there(self.providers.as_deref().unwrap_or_default()) {
                self.provider = choice.agent;
                let listed = choice.model.clone().filter(|_| choice.listed);
                self.take_model(Selection {
                    model: choice.model,
                    effort: choice.effort,
                    fast: choice.fast,
                });
                self.reasoning.explicit |= choice.explicit;
                (self.setup.asks, self.setup.listed) = (listed.is_some(), listed);
            } else {
                self.setup.lost |= self.bot.is_none();
            }
            // Also for another agent: it must not be allowed more than was chosen.
            self.default_permission = choice.default_permission;
            self.permission = match choice.default_permission {
                true => Some(self.behavior.permission.mode().to_owned()),
                false => choice.permission,
            };
            (self.goal_mode, self.plan.new_chat) = (choice.goal, choice.plan);
        }
        // Without words it stays until some were written.
        self.setup.picks();
        // The files that came back were chosen for this agent.
        let id = (self.pictures).paste_scope(to.workspace.cwd, None, self.provider, None);
        (self.documents).moves_to(self.bot.map_or(id, |bot| id.with(bot)));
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

    /// The bot of a new chat can be deleted while its message is written.
    pub(super) fn check_bot(&mut self) {
        let gone = |bot: &mut Uuid| !self.bots.iter().any(|known| known.id == *bot);
        if self.bot.take_if(gone).is_some() && self.current.is_none() {
            self.setup.lost = true;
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
        if self.current.is_some() {
            return;
        }
        if std::mem::take(&mut self.setup.lost) {
            crate::toast::info(ctx, AGENT_GONE);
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
            crate::toast::info(ctx, MODEL_GONE);
        }
    }
}
