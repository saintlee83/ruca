//! Orca's Fork from this response: a new chat beside this one that knows it up to and including a
//! reply. This chat stays as it is, with its draft and a turn that runs.
use super::{
    Chat, Job, PERMISSIONS, Provider, Store, Turn, Uuid, appearance, controls, egui, is_active,
    tabs, transcript,
};
use crate::{icons::Icon, toast};
use egui::{RichText, Ui};
use ruca_sessions::chat::rewind::{Forked, Unshown};
use std::io;

#[derive(Default)]
pub(super) struct State {
    /// The new chat on its way, with its name. One at a time: two presses make one chat.
    going: Option<Job<(Uuid, String)>>,
    /// Where the open chat was forked from.
    pub from: Option<Forked>,
}

impl State {
    /// Under a reply, with its other actions.
    pub fn button(&self, ui: &mut Ui) -> bool {
        ui.add_enabled_ui(self.going.is_none(), |ui| {
            controls::small_icon_button_tip(
                ui,
                Icon::named("GitFork"),
                "Fork from this response",
                "Fork from this response. The new chat includes this whole response, up to the end of its turn.",
            )
        })
        .inner
        .on_disabled_hover_text("Forking this chat…")
        .clicked()
    }

    /// Orca's line under the turns that came along. True when the user asks for the chat they
    /// are from. `waits` has the permission of a chat whose first message is still to come.
    pub fn after(
        &self,
        ui: &mut Ui,
        turn: u64,
        agent: Provider,
        waits: Option<Option<&str>>,
    ) -> bool {
        let from = self.from.as_ref().filter(|from| from.through == Some(turn));
        let Some(from) = from else { return false };
        let Some((_, name)) = &from.source else {
            if let Some(unshown) = from.terminal {
                session(ui, agent, unshown, waits);
                return false;
            }
            transcript::divider(ui, "Forked from another chat");
            return false;
        };
        let p = appearance::palette(ui);
        let name = name.as_deref().unwrap_or("another chat");
        let text = RichText::new(format!("Forked from {name}"))
            .size(12.)
            .color(p.muted_foreground);
        let across = ui.available_rect_before_wrap().x_range();
        let link = ui.vertical_centered(|ui| {
            // A long name leaves a bit of the rule at each side.
            ui.set_max_width(across.span() - 72.);
            ui.add(egui::Button::new(text).frame(false).truncate())
                .on_hover_text("Open the original chat")
        });
        let link = link.inner;
        for x in [
            across.min..=link.rect.left() - 12.,
            link.rect.right() + 12.0..=across.max,
        ] {
            ui.painter().hline(x, link.rect.center().y, (1., p.border));
        }
        link.clicked()
    }
}

/// What stands under the turns of a session of the agent's own.
fn session(ui: &mut Ui, agent: Provider, unshown: Unshown, waits: Option<Option<&str>>) {
    transcript::divider(ui, &format!("From a session of {agent:?}"));
    let mut lines = vec![format!(
        "This is what was said in the session. {agent:?} also knows its tool calls, files and pictures, which are not shown here."
    )];
    if unshown.earlier {
        lines.push("The session has earlier messages that are not shown here.".to_owned());
    }
    if unshown.summarized {
        lines.push(format!(
            "{agent:?} has summarized the session, and knows what was said before that only from the summary."
        ));
    }
    if let Some(mode) = waits {
        let known = PERMISSIONS.iter().find(|(id, ..)| Some(*id) == mode);
        let (label, about) = known.map_or(
            ("Agent settings", "The agent's own settings decide"),
            |(_, label, about)| (*label, *about),
        );
        // Claude starts a copy with its usual effort.
        let keeps = match agent {
            Provider::Codex => "model and effort unless you choose others here",
            _ => "model unless you choose another here, but not its effort",
        };
        lines.push(format!(
            "Nothing runs yet. Your first message goes to a copy of the session, which itself stays as it is. The copy keeps the session's {keeps}. Permission: {label}. {about}."
        ));
    }
    for line in lines {
        ui.label(RichText::new(line).size(12.).weak());
    }
}

impl Chat {
    pub(super) fn fork_from(&mut self, ctx: &egui::Context, sessions: &Store, turn: u64) {
        let Some(chat) = self.current.filter(|_| self.fork.going.is_none()) else {
            return;
        };
        let sessions = sessions.clone();
        self.fork.going = Some(Job::start(ctx, move || {
            let chats = sessions.chats()?;
            let agent = chats.info(chat)?.provider;
            let fork = chats.fork(chat, turn).map_err(|e| {
                io::Error::other(format!(
                    "{agent:?} couldn't fork this chat, which stays as it was. {e}"
                ))
            })?;
            Ok((fork, chats.info(fork)?.title.unwrap_or_default()))
        }));
    }

    /// Opens a fork that is made. The user may be in another chat by now.
    pub(super) fn poll_fork(&mut self, ctx: &egui::Context) {
        let Some(made) = self.fork.going.as_ref().and_then(Job::poll) else {
            return;
        };
        self.fork.going = None;
        self.updated = None;
        match made {
            Ok((id, title)) => self.open_tab = Some(tabs::Open::Fork(id, title)),
            Err(error) => toast::warning(ctx, error.to_string()),
        }
    }

    /// The turn `/fork` goes through: the last one that ended with a reply, unless the context
    /// was cleared since.
    pub(super) fn latest_reply(&self) -> Option<u64> {
        let turns = self.turns.iter().rev().take_while(|t| !t.context_cleared);
        let mut replies = turns.filter(|t| !is_active(t) && !t.answer.trim().is_empty());
        replies.next().map(|turn: &Turn| turn.number)
    }

    /// The chat this one was forked from, in a tab.
    pub(super) fn open_original(&mut self) {
        if let Some(Forked {
            source: Some((id, name)),
            ..
        }) = &self.fork.from
        {
            let title = name.clone().unwrap_or_default();
            self.open_tab = Some(tabs::Open::Conversation(*id, title));
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
