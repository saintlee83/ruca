//! Orca's mentions of agents and chats in the `@` picker: the agents running in this workspace's
//! terminals and its other open chats. The message names one, and what the agent gets with it is
//! the read command and, when the recipient has a live composer, a one-use
//! address to propose a draft to the current window.

use super::{Uuid, hidden, picker::rank};
use crate::cli_requests::contact::{BUSY, ChatKey, STALE};
use crate::{Desktop, activity, search::fold, tabs::Tab};
use ruca_sessions::chat::mentions::{Mention, Target, parts, split};
use ruca_workspace::simplified_path;
use std::path::Path;

// The session database can retain a Windows verbatim drive prefix that the
// workspace catalog omits. Compare the recorded paths without resolving a
// moved folder again while a draft is under review.
fn same_workspace(recorded: &Path, workspace: &Path) -> bool {
    simplified_path(recorded) == simplified_path(workspace)
}

impl super::Chat {
    pub(crate) fn contact_key(&self, id: Uuid, workspace: &Path) -> Option<ChatKey> {
        if self.current != Some(id)
            || !self.loaded
            || self.loaded_workspace.as_deref() != Some(workspace)
        {
            return None;
        }
        let info = self.list.iter().find(|item| item.id == id)?;
        if info.provider == super::Provider::Unsupported
            || info.imported.is_some()
            || !same_workspace(&info.cwd, workspace)
            || info.account.as_ref().is_some_and(|account| !account.active)
        {
            return None;
        }
        Some(ChatKey {
            scope: self.composer_scope,
            created: info.created_ms,
            provider: info.provider,
            thread: self.thread.clone(),
            account: info.account.as_ref().map(|a| a.name.clone()),
        })
    }

    fn contact_empty(&self) -> bool {
        self.prompt.is_empty()
            && self.mentions.2 != Some(self.current)
            && self.pictures.is_empty()
            && self.pictures.ready()
            && !self.documents.has_pasted()
            && self.documents.is_empty()
            && self.documents.ready()
            && self.recovery.settled()
            && !self.submitting()
            && !self.answering()
            && self.queued.is_empty()
            && !self.goal_mode
            && self.editing.is_none()
            && !self.asks.waiting()
            && !self.replies.selected(self.current)
            && self.before.is_none()
    }

    pub(crate) fn check_contact(
        &mut self,
        sessions: &super::Store,
        id: Uuid,
        workspace: &Path,
        key: &ChatKey,
        text: Option<String>,
    ) -> Result<(), String> {
        if !self.contact_empty() {
            return Err(BUSY.into());
        }
        let chats = sessions.chats().map_err(|_| STALE)?;
        chats
            .with_idle_contact(id, |info, thread| {
                if !same_workspace(&info.cwd, workspace)
                    || info.provider != key.provider
                    || info.created_ms != key.created
                    || info.imported.is_some()
                    || info.account.as_ref().is_some_and(|a| !a.active)
                    || info.account.as_ref().map(|a| &a.name) != key.account.as_ref()
                    || thread != key.thread.as_deref()
                {
                    return Err(STALE.into());
                }
                if let Some(text) = text {
                    self.hold_queue();
                    self.mentions.keep(self.current, "");
                    self.commands.skill = None;
                    self.picker.quiet = Some(text.clone());
                    self.prompt = text;
                    self.keep_draft(self.current);
                }
                Ok(())
            })
            .map_err(|_| BUSY)?
            .ok_or(BUSY)?
    }
}

/// An agent or a chat that a message can mention.
pub(crate) struct Peer {
    target: Target,
    title: String,
    agent: &'static str,
    status: &'static str,
    offer: Option<crate::cli_requests::contact::Offer>,
}

impl Peer {
    fn new(target: Target, title: &str, agent: &'static str, status: &'static str) -> Self {
        let title = hidden::strip(title, None, None).0;
        let title = title.trim();
        Self {
            target,
            offer: None,
            title: if title.is_empty() { agent } else { title }.to_owned(),
            agent,
            status,
        }
    }

    pub fn id(&self) -> Uuid {
        match self.target {
            Target::Chat(id) | Target::Terminal(id) => id,
        }
    }
}

/// The mentions picked for each conversation's draft. They count while the draft names them.
#[derive(Default)]
pub(super) struct Mentions(
    Vec<(Option<Uuid>, Mention)>,
    Vec<(Option<Uuid>, String)>,
    /// An editor with IME composition or a pending operation on its last frame.
    Option<Option<Uuid>>,
);

/// The command that reads chats and terminals, as a shell takes it. Every package has it beside
/// the app; without it nothing is offered.
fn tool() -> Option<&'static str> {
    // A test has no app to look beside.
    let test = cfg!(test).then_some("ruca-session");
    ruca_sessions::own_programs::session_command().or(test)
}

impl Desktop {
    /// What a message written in `workspace` can mention, in the order of its tabs.
    pub(crate) fn peers(&self, workspace: &Path) -> Vec<Peer> {
        if tool().is_none() {
            return vec![];
        }
        let tabs = self.benches.get(workspace).into_iter();
        let terminals = tabs
            .flat_map(|tabs| &tabs.list)
            .filter_map(|tab| match tab {
                Tab::Terminal(split) => Some(split.leaves()),
                _ => None,
            })
            .flatten()
            .filter(|terminal| !terminal.ended)
            .filter_map(|terminal| {
                let title = crate::terminal::strip_spinner(terminal.label());
                let mut peer = Peer::new(
                    Target::Terminal(terminal.id()),
                    title,
                    terminal.running_agent()?,
                    activity::status(terminal),
                );
                peer.offer = self.offer_terminal_draft(workspace, terminal, title);
                Some(peer)
            });
        let mut chats: Vec<_> = self
            .native_threads(Some(workspace))
            .filter_map(|(thread, has_turn)| has_turn.then_some(thread))
            .collect();
        chats.sort_by_key(|thread| thread.tab);
        let chats = chats.into_iter().filter_map(|thread| match thread.key {
            activity::ThreadKey::Chat(id) => {
                let mut peer =
                    Peer::new(Target::Chat(id), &thread.title, thread.agent, thread.status);
                peer.offer = self.offer_chat_draft(workspace, id, thread.tab);
                Some(peer)
            }
            activity::ThreadKey::Terminal(_) => None,
        });
        terminals.chain(chats).collect()
    }
}

/// The picker's rows for what follows the `@`, folded, the better ones first.
pub(super) fn rows<'a>(
    peers: &'a [Peer],
    current: Option<Uuid>,
    query: &str,
) -> Vec<(&'a Peer, String)> {
    let mut found: Vec<_> = peers
        .iter()
        .filter(|peer| current.is_none_or(|id| peer.target != Target::Chat(id)))
        .map(|peer| (fold(&peer.title), peer))
        .filter(|(title, peer)| title.contains(query) || peer.agent.contains(query))
        .collect();
    // One that is only of that kind of agent comes last.
    found.sort_by_key(|(title, _)| rank(title, query).unwrap_or(u8::MAX));
    let found = found.into_iter().take(8);
    found
        .map(|(_, peer)| {
            let kind = match peer.target {
                Target::Chat(_) => "Chat",
                Target::Terminal(_) => "Agent",
            };
            let title: String = peer.title.chars().take(60).collect();
            (peer, format!("{kind} · {title} · {}", peer.status))
        })
        .collect()
}

impl Mentions {
    /// File tokens stay ordinary text when copied or sent, and carry no command.
    pub fn file(&mut self, chat: Option<Uuid>, token: String) {
        if !self
            .1
            .iter()
            .any(|(id, text)| *id == chat && *text == token)
        {
            self.1.push((chat, token));
        }
    }

    /// Remove one occurrence at a time, through the editor so one undo restores it.
    pub fn pills(
        &mut self,
        ui: &mut eframe::egui::Ui,
        field: eframe::egui::Id,
        chat: Option<Uuid>,
        draft: &mut String,
        enabled: bool,
    ) {
        self.2 = (!enabled || super::composer::has_preedit(ui, field)).then_some(chat);
        if !draft.contains('@') {
            return;
        }
        let peers = self.of(chat).map(|mention| {
            let kind = match mention.target {
                Target::Chat(_) => "Chat",
                Target::Terminal(_) => "Agent",
            };
            (kind, mention.token())
        });
        let files = self
            .1
            .iter()
            .filter(|(id, _)| *id == chat)
            .map(|(_, text)| ("File", text.clone()));
        let mut chips: Vec<_> = peers
            .chain(files)
            .filter_map(|(kind, token)| {
                let (start, _) = draft.match_indices(&token).find(|(start, _)| {
                    let end = start + token.len();
                    // An agent or chat mention expands wherever its token remains in the draft,
                    // including before a full stop or a Korean particle.
                    kind != "File"
                        || draft[end..]
                            .chars()
                            .next()
                            .is_none_or(|c| c.is_whitespace() || ",;:!?)]}".contains(c))
                })?;
                Some((start, kind, token))
            })
            .collect();
        if chips.is_empty() {
            return;
        }
        chips.sort_by_key(|(at, _, _)| *at);
        let mut remove = None;
        eframe::egui::ScrollArea::vertical()
            .id_salt(field.with("mentions"))
            .max_height(66.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (at, kind, token) in &chips {
                        let label = token.trim_start_matches('@').trim_matches('"');
                        let name = hidden::reveal(label);
                        let text = format!("{kind} · {name}  ×");
                        let button = eframe::egui::Button::new(text)
                            .corner_radius(10.)
                            .truncate();
                        let response = ui.add_enabled(enabled, button);
                        crate::controls::name(&response, &format!("Remove {kind} mention {name}"));
                        if response.on_hover_text(format!("Remove {token}")).clicked() {
                            let end = at + token.len();
                            remove = Some(*at..end + usize::from(draft[end..].starts_with(' ')));
                        }
                    }
                });
            });
        if let Some(range) = remove {
            super::composer::replace(ui, field, draft, range, "");
        }
    }

    /// Notes `peer` for the `draft` of `chat`, and gives what names it there.
    pub fn pick(&mut self, chat: Option<Uuid>, draft: &str, peer: &Peer) -> Option<String> {
        self.pick_with(chat, draft, peer, || {
            let offer = peer.offer.as_ref()?;
            ruca_sessions::chat::mentions::draft_command()?;
            Some(offer.issue())
        })
    }

    fn pick_with(
        &mut self,
        chat: Option<Uuid>,
        draft: &str,
        peer: &Peer,
        address: impl FnOnce() -> Option<Uuid>,
    ) -> Option<String> {
        self.keep(chat, draft);
        if let Some((_, known)) = self
            .0
            .iter_mut()
            .find(|(of, m)| *of == chat && m.target == peer.target)
        {
            // Keep the token already present in the draft, but a deliberate
            // pick always replaces its expired or previously used address.
            known.address = address();
            return Some(known.token());
        }
        let mine: Vec<_> = self.of(chat).cloned().collect();
        let made = |name| Mention::new(name, peer.target, tool()?);
        let mut mention = unused(made(&peer.title).or_else(|| made(peer.agent))?, &mine);
        mention.address = address();
        let token = mention.token();
        self.0.push((chat, mention));
        Some(token)
    }

    /// Takes back `text`, a sent message that returns to the `draft` of `chat`, and gives what
    /// goes there. A name that stands for something else in the draft gets a number.
    pub fn restore(&mut self, chat: Option<Uuid>, draft: &str, text: &str) -> String {
        self.keep(chat, draft);
        let mut back = String::new();
        for part in parts(text) {
            let (said, sent) = split(part);
            let mut said = said.to_owned();
            for (index, mention) in sent.iter().enumerate() {
                let token = mention.token();
                let mut taken: Vec<_> = self.of(chat).cloned().collect();
                let known = |known: &Mention| (known.token(), known.target);
                if taken.iter().any(|m| known(m) == known(mention)) {
                    continue;
                }
                taken.extend_from_slice(&sent[index + 1..]);
                let mut mention = unused(mention.clone(), &taken);
                mention.address = None;
                // The app can stand elsewhere than when this was sent.
                if let Some(tool) = tool() {
                    mention.tool = tool.to_owned();
                }
                said = said.replace(&token, &mention.token());
                self.0.push((chat, mention));
            }
            back.push_str(&said);
        }
        back
    }

    fn of(&self, chat: Option<Uuid>) -> impl Iterator<Item = &Mention> {
        let mine = self.0.iter().filter(move |(of, _)| *of == chat);
        mine.map(|(_, mention)| mention)
    }

    /// Those that `text`, written for `chat`, names.
    pub fn named(&self, chat: Option<Uuid>, text: &str) -> Vec<Mention> {
        let named = self.of(chat).filter(|m| text.contains(&m.token()));
        named.cloned().collect()
    }

    /// Forgets what `draft`, the text of `chat` that is not sent, does not name.
    pub fn keep(&mut self, chat: Option<Uuid>, draft: &str) {
        self.0
            .retain(|(of, mention)| *of != chat || draft.contains(&mention.token()));
        self.1
            .retain(|(of, token)| *of != chat || draft.contains(token));
    }
}

/// `mention` by a name that none of `taken` has.
fn unused(mention: Mention, taken: &[Mention]) -> Mention {
    let mut new = mention.clone();
    let mut number = 2;
    while taken.iter().any(|known| known.token() == new.token()) {
        new = mention.numbered(number);
        number += 1;
    }
    new
}

#[cfg(test)]
mod tests;
