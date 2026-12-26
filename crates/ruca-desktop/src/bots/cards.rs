//! Opens what a row in a bot's chat leads to.
use super::{Ask, Desktop, Visit, groups};
use crate::{chat::bot_cards::Target, right_sidebar::Activity};
use eframe::egui;

impl Desktop {
    pub(crate) fn open_bot_card(&mut self, ctx: &egui::Context, target: Target) {
        match target {
            Target::Item { bot, number } => {
                let panel = &mut self.bot_list.panel;
                panel.show_item(ctx, &self.sessions, bot, number);
                self.activity = Activity::BotHome;
                self.right_sidebar_open = true;
            }
            Target::Chat { bot, chat, title } => {
                let found = self.sessions.chats().and_then(|chats| chats.bot(bot));
                match found {
                    Ok(found) => {
                        self.request_bot(Visit::recorded(bot, found.cwd, chat, title));
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
            Target::Automation(id) => self.open_automation(id),
            Target::Resume(bot) => self.bot_action(ctx, Ask::Pause(vec![bot], false)),
            Target::Room { group, room, title } => {
                self.bot_action(ctx, Ask::Group(groups::Ask::Open { group, room, title }))
            }
        }
    }
}

#[cfg(test)]
mod tests;
