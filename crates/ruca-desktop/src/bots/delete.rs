//! The question before a bot or a group is deleted, and what its end leaves to close.
use super::{Desktop, controls, theme};
use crate::{chat::room::Replies, job::Job, tabs::Tab};
use eframe::egui::{self, RichText};
use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, bots, groups::management as groups},
};
use std::io;

#[cfg(test)]
pub(super) mod tests;

#[derive(Clone)]
enum Contents {
    Bot(bots::delete::Contents),
    Group(groups::Contents),
}

/// A bot or group the question is about.
struct Line {
    id: Uuid,
    name: String,
    /// What is deleted when the owner agrees, and nothing else, or why it stays.
    shown: Option<Result<Contents, String>>,
    /// Why it stayed when the owner agreed last.
    refused: Option<String>,
}

/// One that was agreed to: what is gone with it, or why it stayed.
type Ended = (Uuid, Result<groups::Gone, String>);

pub(super) struct Deleting {
    group: bool,
    /// More than one only for bots.
    lines: Vec<Line>,
    review: Option<Job<Vec<Result<Contents, String>>>>,
    delete: Option<Job<Vec<Ended>>>,
    /// Those that went before another one could not.
    gone: Vec<String>,
    error: Option<String>,
}

pub(super) fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(super) fn list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Contents {
    fn goes(&self) -> String {
        match self {
            Self::Bot(bot) => {
                let mut parts = vec!["its settings".to_owned()];
                for (n, one, many) in [
                    (bot.items, "item", "items"),
                    (bot.memories, "memory", "memories"),
                    (bot.skills, "skill", "skills"),
                    (bot.automations, "automation", "automations"),
                    (bot.queued, "unsent message", "unsent messages"),
                ] {
                    if n > 0 {
                        parts.push(count(n, one, many));
                    }
                }
                let mut text = format!("This deletes {}.", list(&parts));
                if bot.groups > 0 {
                    text += &format!(" It also leaves {}.", count(bot.groups, "group", "groups"));
                }
                text
            }
            Self::Group(group) => format!(
                "This deletes {} with {}.",
                count(group.threads, "thread", "threads"),
                count(group.messages, "message", "messages")
            ),
        }
    }

    fn stays(&self) -> String {
        let (always, whose, chats, silent) = match self {
            Self::Bot(bot) => (
                "The files in its folder are not touched.",
                "Its",
                bot.chats,
                bot.silent,
            ),
            Self::Group(group) => (
                "Its bots are not deleted.",
                "Their",
                group.chats,
                group.silent,
            ),
        };
        let stays = match chats {
            0 => always.to_owned(),
            1 => format!("{always} {whose} 1 chat stays as an ordinary chat."),
            _ => format!("{always} {whose} {chats} chats stay as ordinary chats."),
        };
        match silent {
            0 => stays,
            1 => format!(
                "{stays} 1 chat without a message is deleted, with anything you wrote there and did not send."
            ),
            _ => format!(
                "{stays} {silent} chats without a message are deleted, with anything you wrote there and did not send."
            ),
        }
    }
}

/// Why one of several bots has to stay: a group keeps a bot, so the last of its bots is refused
/// once those before it in the list are gone.
fn last_of_groups(chats: &Chats, ids: &[Uuid], found: &mut [Result<Contents, String>]) {
    let (mut groups, mut after) = (vec![], None);
    // Unread groups are no reason to stop: the store refuses the last bot all the same.
    while let Ok(page) = chats.groups(after, 50) {
        after = page.last().and_then(|group| group.id.parse().ok());
        let more = page.len() == 50 && after.is_some();
        groups.extend(page);
        if !more {
            break;
        }
    }
    for (id, found) in ids.iter().zip(found) {
        let id = id.to_string();
        if found.is_err() {
            continue;
        }
        if let Some(group) = groups.iter().find(|group| group.members == [id.as_str()]) {
            *found = Err(format!(
                "Without it, the group “{}” would have no bot left. Add another bot to it or delete the group first.",
                group.name
            ));
            continue;
        }
        for group in &mut groups {
            group.members.retain(|member| *member != id);
        }
    }
}

impl Deleting {
    pub(super) fn bots(ctx: &egui::Context, sessions: &Store, bots: Vec<(Uuid, String)>) -> Self {
        Self::open(ctx, sessions, false, bots)
    }

    pub(super) fn group(ctx: &egui::Context, sessions: &Store, id: Uuid, name: &str) -> Self {
        Self::open(ctx, sessions, true, vec![(id, name.to_owned())])
    }

    fn open(
        ctx: &egui::Context,
        sessions: &Store,
        group: bool,
        named: Vec<(Uuid, String)>,
    ) -> Self {
        let line = |(id, name)| Line {
            id,
            name,
            shown: None,
            refused: None,
        };
        let mut deleting = Self {
            group,
            lines: named.into_iter().map(line).collect(),
            review: None,
            delete: None,
            gone: vec![],
            error: None,
        };
        deleting.look(ctx, sessions);
        deleting
    }

    fn look(&mut self, ctx: &egui::Context, sessions: &Store) {
        let (store, group) = (sessions.clone(), self.group);
        let ids: Vec<Uuid> = self.lines.iter().map(|line| line.id).collect();
        for line in &mut self.lines {
            line.shown = None;
        }
        self.review = Some(Job::start(ctx, move || {
            let chats = store.chats()?;
            let look = |id: &Uuid| {
                Ok(if group {
                    Contents::Group(chats.review_group_deletion(*id)?)
                } else {
                    Contents::Bot(chats.review_bot_deletion(*id)?)
                })
            };
            let mut found: Vec<_> = ids
                .iter()
                .map(|id| look(id).map_err(|error: io::Error| error.to_string()))
                .collect();
            if !group && ids.len() > 1 {
                last_of_groups(&chats, &ids, &mut found);
            }
            Ok(found)
        }));
    }

    fn start(&mut self, ctx: &egui::Context, sessions: &Store) {
        let shown = |line: &Line| Some((line.id, line.shown.clone()?.ok()?));
        let agreed: Vec<_> = self.lines.iter().filter_map(shown).collect();
        if agreed.is_empty() {
            return;
        }
        for line in &mut self.lines {
            line.refused = None;
        }
        let store = sessions.clone();
        self.error = None;
        self.delete = Some(Job::start(ctx, move || {
            let chats = store.chats()?;
            // One that has to stay does not keep the others.
            let delete = |(id, shown)| {
                let gone = match &shown {
                    Contents::Bot(shown) => chats.delete_bot(id, shown).map(|chats| groups::Gone {
                        chats,
                        ..Default::default()
                    }),
                    Contents::Group(shown) => chats.delete_group(id, shown),
                };
                (id, gone.map_err(|error| error.to_string()))
            };
            Ok(agreed.into_iter().map(delete).collect())
        }));
    }

    /// Whether to delete, and whether to close.
    fn show(&self, ctx: &egui::Context) -> (bool, bool) {
        let p = theme::palette(ctx);
        let busy = self.delete.is_some();
        let several = self.lines.len() > 1;
        let title = match self.lines.as_slice() {
            [only] => format!("Delete {}?", only.name),
            lines => format!("Delete {} bots?", lines.len()),
        };
        let mut delete = false;
        let line = |ui: &mut egui::Ui, line: &Line| {
            // Alone, the title has its name.
            if several {
                ui.label(RichText::new(&line.name).strong());
            }
            match &line.shown {
                Some(Ok(shown)) => {
                    ui.label(shown.goes());
                    if let Contents::Bot(bot) = shown
                        && !bot.tool_and_skill_names.is_empty()
                    {
                        ui.label("Tools, skill copies and links to remove");
                        ui.push_id(line.id, |ui| {
                            controls::line_list(
                                ui,
                                "bot-settings",
                                &bot.tool_and_skill_names,
                                |name| crate::chat::hidden::reveal(name),
                            );
                        });
                    }
                    if let Contents::Bot(bot) = shown
                        && !bot.saved_copies.is_empty()
                    {
                        ui.label("Saved file copies to delete");
                        ui.push_id(line.id, |ui| {
                            controls::line_list(ui, "saved-files", &bot.saved_copies, |name| {
                                crate::chat::hidden::reveal(name)
                            });
                        });
                    }
                    ui.weak(shown.stays());
                }
                Some(Err(error)) => {
                    ui.colored_label(p.destructive, error);
                }
                None if self.review.is_some() => {
                    crate::motion::spinner(ui);
                }
                None => {}
            }
            let same =
                matches!(&line.shown, Some(Err(error)) if Some(error) == line.refused.as_ref());
            if let Some(refused) = line.refused.as_ref().filter(|_| !same) {
                ui.colored_label(p.destructive, refused);
            }
        };
        let modal = egui::Modal::new(egui::Id::new("delete-bot-or-group"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 360.);
                ui.label(RichText::new(title).size(16.).strong());
                if !self.gone.is_empty() {
                    ui.label(format!("Deleted {}.", list(&self.gone)));
                }
                if several {
                    let room = (ctx.screen_rect().height() - 220.).clamp(80., 420.);
                    egui::ScrollArea::vertical()
                        .max_height(room)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for (at, one) in self.lines.iter().enumerate() {
                                if at > 0 {
                                    ui.add_space(8.);
                                }
                                line(ui, one);
                            }
                        });
                } else if let [only] = self.lines.as_slice() {
                    controls::dialog_body(ui, 120., |ui| line(ui, only));
                }
                if let Some(error) = &self.error {
                    controls::dialog_error(ui, error);
                }
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    let ready = |line: &&Line| matches!(line.shown, Some(Ok(_)));
                    let ready = self.lines.iter().filter(ready).count();
                    let label = match (busy, self.group) {
                        (true, _) => "Deleting…".to_owned(),
                        (_, true) => "Delete group".to_owned(),
                        _ if several && ready > 0 => {
                            format!("Delete {}", count(ready as u64, "bot", "bots"))
                        }
                        _ if several => "Delete bots".to_owned(),
                        _ => "Delete bot".to_owned(),
                    };
                    delete = controls::destructive_button(ui, ready > 0 && !busy, &label).clicked();
                    let close = if self.gone.is_empty() {
                        "Cancel"
                    } else {
                        "Close"
                    };
                    if controls::ghost_button(ui, !busy, close).clicked() {
                        ui.close();
                    }
                });
            });
        (delete, !busy && modal.should_close())
    }
}

impl Desktop {
    pub(crate) fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(deleting) = &mut self.bot_list.deleting else {
            return;
        };
        if let Some(found) = deleting.review.as_ref().and_then(Job::poll) {
            deleting.review = None;
            match found {
                Ok(found) => {
                    for (line, shown) in deleting.lines.iter_mut().zip(found) {
                        // The name it has now: that is the one the owner agrees to.
                        if let Ok(Contents::Bot(bot)) = &shown {
                            line.name.clone_from(&bot.name);
                        }
                        line.shown = Some(shown);
                    }
                }
                Err(error) => deleting.error = Some(error.to_string()),
            }
        }
        if let Some(done) = deleting.delete.as_ref().and_then(Job::poll) {
            deleting.delete = None;
            let group = deleting.group;
            let mut gone = vec![];
            match done {
                Ok(done) => {
                    for (id, result) in done {
                        let Some(at) = deleting.lines.iter().position(|line| line.id == id) else {
                            continue;
                        };
                        match result {
                            Ok(with) => {
                                deleting.gone.push(deleting.lines.remove(at).name);
                                gone.push((id, with));
                            }
                            Err(error) => deleting.lines[at].refused = Some(error),
                        }
                    }
                }
                Err(error) => deleting.error = Some(error.to_string()),
            }
            if deleting.error.is_none() && deleting.lines.iter().all(|line| line.refused.is_none())
            {
                self.bot_list.deleting = None;
            } else {
                // The question shows what there is now before it can be agreed to again.
                deleting.look(ctx, &self.sessions);
            }
            for (id, with) in gone {
                self.deleted(id, group, &with);
            }
        }
        let Some(deleting) = &mut self.bot_list.deleting else {
            return;
        };
        if !deleting.group && deleting.delete.is_none() {
            for line in &mut deleting.lines {
                if !matches!(line.shown, Some(Ok(_))) {
                    continue;
                }
                let changed = self.new_bot.as_ref().is_some_and(|editor| {
                    let mut places = Vec::new();
                    if editor.edits(line.id) {
                        editor.unsent(&mut places);
                    }
                    !places.is_empty()
                });
                let renaming = self
                    .renaming_bot
                    .as_ref()
                    .is_some_and(|(id, name)| *id == line.id && *name != line.name);
                if changed || renaming || self.bot_list.panel.editing(line.id) {
                    line.shown = Some(Err(format!(
                        "Finish editing {} first. Save or cancel its open tool, memory or item changes and finish any sign-in before deleting this bot.",
                        crate::chat::hidden::reveal(&line.name)
                    )));
                }
            }
        }
        let (delete, close) = deleting.show(ctx);
        if delete {
            deleting.start(ctx, &self.sessions);
        } else if close {
            self.bot_list.deleting = None;
        }
    }

    /// Lets a deletion that was agreed to end before Ruca quits, for the last save.
    pub(crate) fn finish_bot_deletion(&mut self) {
        if let Some(deleting) = self.bot_list.deleting.take()
            && let Some(job) = deleting.delete
            && let Some(Ok(done)) = job.settle(crate::sidebar::END_LIMIT)
        {
            for (id, result) in done {
                if let Ok(gone) = result {
                    self.deleted(id, deleting.group, &gone);
                }
            }
        }
    }

    fn deleted(&mut self, id: Uuid, group: bool, gone: &groups::Gone) {
        for room in &gone.threads {
            self.chat_text.forget_room(*room);
        }
        for tabs in self.benches.values_mut() {
            tabs.retain(|tab| match tab {
                Tab::Room(of, ..) => *of != id,
                Tab::Conversation(chat, _) => gone.chats.iter().all(|(gone, ..)| gone != chat),
                _ => true,
            });
        }
        for (chat, cwd, account) in &gone.chats {
            if let Some(mut chat) = self.conversations.remove(chat) {
                chat.let_draft_go();
            }
            self.chat_text.forget_chat(cwd, *chat, account.as_deref());
        }
        let replies = &mut self.settings.bots.group_replies;
        if group {
            self.bot_list.rooms.retain(|_, room| room.group() != id);
            replies.remove(&id);
        } else {
            replies.retain(|_, reply| *reply != Replies::Bot(id));
            for room in self.bot_list.rooms.values_mut() {
                room.invalidate();
            }
            self.settings.bots.order.retain(|bot| *bot != id);
            self.settings.bots.notifications.remove(&id);
            let key = id.to_string();
            self.settings.hidden_bots.retain(|bot| *bot != key);
            self.bot_list.panel.forget(id);
            self.bot_list.rows.retain(|row| row.bot.id != id);
            self.renaming_bot.take_if(|(bot, _)| *bot == id);
            self.new_bot.take_if(|draft| draft.edits(id));
        }
        self.bot_list.invalidate();
    }
}
