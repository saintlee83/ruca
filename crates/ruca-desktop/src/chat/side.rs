//! Orca's `/btw`: a question asked in a fork beside this chat. This chat goes on, also in the
//! middle of a turn, and its agent learns nothing of the question.
//!
//! The question stays in the composer until the fork is made, which has it in its queue from the
//! same moment on. From there it is sent like any queued message, so that nothing that fails or
//! closes in between loses the question or asks it twice.
use super::{
    Chat, Chats, Icon, Job, Provider, RichText, Store, Uuid, appearance, commands::Row, controls,
    egui, icons, io, queue,
};
use crate::{Desktop, activity::ThreadKey, tabs::Tab, toast};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// The command and its other name, in the order the picker lists them.
const NAMES: [&str; 2] = ["side", "btw"];
const GOING: &str = "Forking this chat…";
const NO_REPLY: &str = "Available after the first reply.";
const TEXT_ONLY: &str = "Side chats take text only. Remove attachments, then send it again.";

#[derive(Default)]
pub(super) struct State {
    /// Why the open chat has no side chat now, as last read.
    pub refusal: Option<String>,
    going: Option<Asked>,
    made: Option<Made>,
}

/// A side chat on its way.
struct Asked {
    chat: Uuid,
    /// What the composer held, which goes once the side chat has it.
    draft: String,
    reply: Option<Uuid>,
    job: Job<Made>,
}

/// A side chat for the window to open, with its question on the way.
struct Made {
    from: Uuid,
    id: Uuid,
    title: String,
    sending: Option<Job<Uuid>>,
    workspace: PathBuf,
}

/// The command `text` starts with, and what follows it.
fn command(text: &str) -> Option<(&'static str, &str)> {
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (token, rest) = text.split_at(end);
    let token = token.strip_prefix('/')?;
    let name = NAMES.into_iter().find(|n| n.eq_ignore_ascii_case(token))?;
    Some((name, rest.trim()))
}

/// The side question in `draft`: what follows the command, with the quotes over it. As in Orca the
/// command stands first, or below quotes and an empty line, where Markdown ends them.
fn question(draft: &str) -> Option<(&'static str, String)> {
    let first = draft.trim_start();
    if !first.starts_with('>') {
        return command(first).map(|(name, rest)| (name, rest.to_owned()));
    }
    let text = draft
        .replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    let (mut at, mut quoted, mut ended) = (0, 0, false);
    for line in text.split_inclusive('\n') {
        let words = line.trim_start_matches(' ');
        let indent = line.len() - words.len();
        let start = at + indent;
        at += line.len();
        if words.trim().is_empty() {
            ended = true;
        } else if indent > 3 {
            return None;
        } else if words.starts_with('>') {
            (quoted, ended) = (at, false);
        } else if ended {
            let (name, rest) = command(&text[start..])?;
            let quote = text[..quoted].trim();
            let all = format!("{quote}\n\n{rest}");
            return Some((name, all.trim_end().to_owned()));
        } else {
            return None;
        }
    }
    None
}

fn unable(agent: Provider) -> String {
    if agent.forks() {
        return "This chat can't be forked, so it has no side chats.".to_owned();
    }
    format!("A side chat is a fork of this one, and {agent:?}'s chats can't be forked.")
}

/// The reply a side question goes on from now, or why it can't be asked.
pub(super) fn reply(chats: &Chats, chat: Uuid) -> io::Result<Result<u64, String>> {
    let agent = chats.info(chat)?.provider;
    if !agent.forks() || !chats.rewinds(chat)? {
        return Ok(Err(unable(agent)));
    }
    Ok(chats.newest_reply(chat)?.map_err(str::to_owned))
}

impl Chat {
    /// The picker's rows, first as in Orca.
    pub(super) fn side_rows(&self) -> impl Iterator<Item = Row> {
        let about = "Ask a side question in a fork beside this chat";
        let about = self.side.refusal.as_deref().unwrap_or(about);
        NAMES
            .map(|name| Row {
                name,
                about: about.to_owned(),
            })
            .into_iter()
    }

    /// The side question the composer holds. It never goes to this chat's agent, unless as the
    /// command of a skill: one that was picked, or any where Ruca has no side chats.
    pub(super) fn side_question(&self, agent: Provider) -> Option<String> {
        let (name, question) = question(&self.prompt)?;
        let picked = self.commands.skill.as_deref() == Some(name);
        let skill = || {
            let mut offers = self.offered.list(agent).iter();
            offers.any(|offer| offer.is_command() && offer.name.eq_ignore_ascii_case(name))
        };
        (!picked && (agent.forks() || !skill())).then_some(question)
    }

    fn side_refusal(&self, agent: Provider) -> Option<String> {
        match self.current {
            Some(_) => self.side.refusal.clone(),
            None if self.bot.is_none() && agent.forks() => Some(NO_REPLY.to_owned()),
            None => Some(unable(agent)),
        }
    }

    /// Whether what the composer holds is on its way to a side chat.
    pub(super) fn side_sent(&self) -> bool {
        let going = self.side.going.as_ref();
        going.is_some_and(|asked| Some(asked.chat) == self.current && asked.draft == self.prompt)
    }

    /// Over the text, as Orca's pill in it.
    pub(super) fn side_strip(&self, ui: &mut egui::Ui, agent: Provider) {
        let Some(question) = self.side_question(agent) else {
            return;
        };
        let p = appearance::palette(ui);
        let state = if self.side_sent() {
            GOING.to_owned()
        } else if let Some(why) = self.side_refusal(agent) {
            why
        } else if question.is_empty() {
            "Ask a side question".to_owned()
        } else {
            "Goes to a fork beside this chat".to_owned()
        };
        controls::strip(ui, 22.0, 0.0, |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.add(icons::widget(Icon::named("GitFork"), 14.0, p.foreground));
            ui.label(RichText::new("Side chat").size(12.0).strong());
            let state = RichText::new(state).size(12.0).color(p.muted_foreground);
            ui.add(egui::Label::new(state).truncate());
        });
    }

    /// Asks the question the composer holds in a new side chat. False if it holds none.
    pub(super) fn ask_beside(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        workspace: &Path,
        agent: Provider,
    ) -> bool {
        let Some(question) = self.side_question(agent) else {
            return false;
        };
        ctx.request_repaint();
        if self.side.going.is_some() {
            if !self.side_sent() {
                self.error =
                    Some("Another side chat is still opening. Try again in a moment.".into());
            }
            return true;
        }
        let Some(chat) = self.current else {
            self.error = self.side_refusal(agent);
            return true;
        };
        if !self.pictures.is_empty() || !self.documents.is_empty() {
            self.error = Some(TEXT_ONLY.to_owned());
            return true;
        }
        self.error = None;
        // A reply that is picked can be all of the question, as a quote can.
        let (question, reply) = self.replies.compose(self.current, &question, true);
        let mentions = self.mentions.named(self.current, &self.prompt);
        let (sessions, workspace) = (sessions.clone(), workspace.to_owned());
        let window = ctx.clone();
        let of_draft = self.recovery.sends();
        let job = Job::start(ctx, move || {
            let chats = sessions.chats()?.of_draft(of_draft);
            let turn = self::reply(&chats, chat)?.map_err(io::Error::other)?;
            let notes = chats.mention_notes(&workspace, &mentions)?;
            let question = Some(question + &notes).filter(|text| !text.is_empty());
            let (id, question) = chats.fork_asking(chat, turn, question).map_err(|e| {
                io::Error::other(format!("{agent:?} couldn't open a side chat. {e}"))
            })?;
            // Not when the tab opens: a window that is covered can draw nothing for a long time.
            let sending = question.and_then(|item| queue::send(&window, &sessions, id, item, None));
            let title = chats.info(id).ok().and_then(|chat| chat.title);
            Ok(Made {
                from: chat,
                id,
                title: title.unwrap_or_default(),
                sending,
                workspace,
            })
        });
        self.side.going = Some(Asked {
            chat,
            draft: self.prompt.clone(),
            reply,
            job,
        });
        true
    }

    /// Takes in a side chat that was made, also of a chat that is not on screen.
    pub(super) fn poll_side(&mut self, ctx: &egui::Context, wait: Duration) {
        let Some(asked) = &self.side.going else {
            return;
        };
        let here = self.current == Some(asked.chat);
        let parked = Some(asked.chat);
        let draft = if here {
            Some(&self.prompt)
        } else {
            self.drafts.get(&parked).map(|(draft, _)| draft)
        };
        // What was written since stays, as in Orca.
        let same = draft == Some(&asked.draft);
        let Some(result) = asked.job.settle(wait) else {
            return;
        };
        let reply = asked.reply;
        self.side.going = None;
        self.updated = None;
        match result {
            Ok(made) => {
                self.side.made = Some(made);
                self.replies.sent(reply);
                if same {
                    if here {
                        self.recovery.clear();
                        self.prompt.clear();
                    } else if let Some((_, mut slot)) = self.drafts.remove(&parked) {
                        slot.clear();
                    }
                    self.mentions.keep(parked, "");
                }
            }
            Err(e) => {
                self.draft_stays(parked);
                if here {
                    self.error = Some(e.to_string());
                } else {
                    toast::warning(ctx, e.to_string());
                }
            }
        }
    }
}

impl Desktop {
    /// Opens the side chats that are made beside the chat each is from, as Orca does: in the other
    /// group of tabs, or a new one at the right, with the keyboard unless the user types by now.
    /// If they went somewhere else since, the tab waits behind the ones on screen.
    pub(crate) fn open_side_chats(&mut self, ctx: &egui::Context) {
        self.place_side_chats(ctx, Duration::ZERO);
    }

    /// When no frame will come any more: the question goes, and the next start shows the tab.
    pub(crate) fn end_side_chats(&mut self) {
        self.place_side_chats(&egui::Context::default(), Duration::from_secs(10));
    }

    fn place_side_chats(&mut self, ctx: &egui::Context, wait: Duration) {
        let mut opened = vec![];
        let chats = self.chat_panes.values_mut().map(|chat| (Tab::Chat, chat));
        let own = self.conversations.iter_mut();
        let own = own.map(|(id, chat)| (Tab::Conversation(*id, String::new()), chat));
        for (tab, chat) in chats.chain(own) {
            chat.poll_side(ctx, wait);
            if let Some(made) = chat.side.made.take() {
                let field = ctx.memory(|m| m.focused());
                // Neither what is written here since the question nor another field, as the one
                // of a palette, loses the keyboard in the middle of a word.
                let free =
                    chat.prompt.is_empty() && (field.is_none() || field == chat.composer_input);
                opened.push((tab, chat.current == Some(made.from), free, made));
            }
        }
        for (source, shown, free, made) in opened {
            let chat = self.conversations.entry(made.id);
            let chat = chat.or_insert_with(|| Chat::of(made.id));
            if let Some(tabs) = self.benches.get_mut(&made.workspace) {
                let in_front = tabs
                    .front()
                    .is_some_and(|front| front.key() == source.key());
                let second = tabs.in_group(tabs.front);
                let tab = tabs.insert_behind(Tab::Conversation(made.id, made.title));
                if shown && in_front && self.workspace.as_ref() == Some(&made.workspace) {
                    tabs.move_to_group(tab, !second, false, false);
                    if free {
                        chat.focus_composer = true;
                        // It takes the keyboard once its question is on the way. What is typed
                        // until then is not for the first chat.
                        ctx.memory_mut(|m| {
                            if let Some(field) = m.focused() {
                                m.surrender_focus(field);
                            }
                        });
                    } else if let Some(source) = tabs.index_of(&source.key()) {
                        tabs.focus(source);
                    }
                }
            }
            if let Some(sending) = made.sending {
                if !wait.is_zero() {
                    sending.settle(wait);
                }
                chat.sends(made.id, sending);
            }
            // Its last reply is no news.
            self.mark_items(&[ThreadKey::Chat(made.id)], true);
            // The tab strip for this frame is drawn already.
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests;
