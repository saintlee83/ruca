//! Orca's mentions of agents and chats in the `@` picker: the agents running in this workspace's
//! terminals and its other open chats. The message names one, and what the agent gets with it is
//! the command that reads it.

use super::{Uuid, hidden, picker::rank};
use crate::{Desktop, activity, search::fold, tabs::Tab};
use ruca_sessions::chat::mentions::{Mention, Target, parts, split};
use std::{path::Path, sync::OnceLock};

/// An agent or a chat that a message can mention.
pub(crate) struct Peer {
    target: Target,
    title: String,
    agent: &'static str,
    status: &'static str,
}

impl Peer {
    fn new(target: Target, title: &str, agent: &'static str, status: &'static str) -> Self {
        let title = hidden::strip(title, None, None).0;
        let title = title.trim();
        Self {
            target,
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
pub(super) struct Mentions(Vec<(Option<Uuid>, Mention)>);

/// The command that reads chats and terminals, as a shell takes it. Every package has it beside
/// the app; without it nothing is offered.
fn tool() -> Option<&'static str> {
    static TOOL: OnceLock<Option<String>> = OnceLock::new();
    let find = || {
        let name = format!("ruca-session{}", std::env::consts::EXE_SUFFIX);
        let path = ruca_workspace::program::path().ok()?.with_file_name(name);
        path.is_file().then(|| quoted(&path)).flatten()
    };
    // A test has no app to look beside.
    let test = cfg!(test).then_some("ruca-session");
    TOOL.get_or_init(find).as_deref().or(test)
}

/// None for a path that no quotes hold in every shell.
fn quoted(path: &Path) -> Option<String> {
    path.to_str()?;
    // Forward slashes work in every shell of an agent on Windows.
    let path = crate::slash_path(path);
    if path
        .chars()
        .all(|c| c.is_alphanumeric() || "-_./:".contains(c))
    {
        return Some(path.into_owned());
    }
    let unsafe_in_quotes = |c: char| c.is_control() || "\"`$!\\".contains(c);
    (!path.contains(unsafe_in_quotes)).then(|| format!("\"{path}\""))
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
                Some(Peer::new(
                    Target::Terminal(terminal.id()),
                    crate::terminal::strip_spinner(terminal.label()),
                    terminal.running_agent()?,
                    activity::status(terminal),
                ))
            });
        let mut chats: Vec<_> = self
            .native_threads(Some(workspace))
            .filter_map(|(thread, has_turn)| has_turn.then_some(thread))
            .collect();
        chats.sort_by_key(|thread| thread.tab);
        let chats = chats.into_iter().filter_map(|thread| match thread.key {
            activity::ThreadKey::Chat(id) => Some(Peer::new(
                Target::Chat(id),
                &thread.title,
                thread.agent,
                thread.status,
            )),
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
    /// Notes `peer` for the `draft` of `chat`, and gives what names it there.
    pub fn pick(&mut self, chat: Option<Uuid>, draft: &str, peer: &Peer) -> Option<String> {
        self.keep(chat, draft);
        let mine: Vec<_> = self.of(chat).cloned().collect();
        if let Some(known) = mine.iter().find(|known| known.target == peer.target) {
            return Some(known.token());
        }
        let made = |name| Mention::new(name, peer.target, tool()?);
        let mention = unused(made(&peer.title).or_else(|| made(peer.agent))?, &mine);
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
