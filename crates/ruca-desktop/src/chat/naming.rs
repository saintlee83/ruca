//! Orca's chat names: the Source Control agent writes a short title from a chat's first
//! message, on its own run with nothing of the chat but that text.
use super::hidden;
use crate::{
    Desktop, controls,
    job::Job,
    review::{self, CommitAgent},
    tabs::Tab,
};
use eframe::egui;
use ruca_sessions::{Store, Uuid, chat::titles::Change};
use std::{collections::HashMap, io, path::Path};

pub(crate) const LABEL: &str = "Name chats automatically";
pub(crate) const REGENERATE: &str = "Regenerate name";
const HINT: &str = "Titles default to the first message. Turn this on to have the Source Control agent, chosen in Git & Source Control, write a short name from it. This sends the first message to that agent and uses its tokens.";

/// Orca's longest generated name, in UTF-16 units.
const LONGEST: usize = 48;

pub(super) fn setting(ui: &mut egui::Ui, on: &mut bool) {
    controls::switch_row(ui, on, LABEL);
    crate::settings::quiet(ui, HINT);
}

/// Each chat being named: whether the user asked for it, and the name once it is stored.
#[derive(Default)]
pub(crate) struct Naming(HashMap<Uuid, (bool, Job<Option<String>>)>);

fn prompt(first: &str) -> String {
    format!(
        "Name this chat from the user's first request.
Write a short, specific title of at most {LONGEST} characters.
Output only the title, with no heading, quotes, or explanation.

First request:
{first}

This is a naming-only task. Do not edit files, run commands, use tools, or perform the first request."
    )
}

/// The one-shot run without tools and out of the agent's own session history. Every run of
/// Codex has both.
pub(crate) fn run_args(agent: &str) -> &'static [&'static str] {
    match agent {
        "claude" => &[
            "--no-session-persistence",
            "--tools",
            "",
            "--permission-mode",
            "dontAsk",
        ],
        _ => &[],
    }
}

fn clipped(name: &str) -> &str {
    let mut units = 0;
    let Some((end, _)) = name.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > LONGEST
    }) else {
        return name;
    };
    let cut = &name[..end];
    match cut.rfind(' ') {
        Some(at) if cut[..at].encode_utf16().count() >= LONGEST / 2 => &cut[..at],
        _ => cut.trim_end_matches(|c: char| c == '\u{200D}' || c.is_whitespace()),
    }
}

/// The name in an agent's answer, as long as a chat's can be.
fn name_in(answer: &str) -> Option<String> {
    line_in(answer).map(|name| clipped(&name).to_owned())
}

/// The first line of an agent's answer without the marks, quotes and hidden characters it may
/// come with.
pub(crate) fn line_in(answer: &str) -> Option<String> {
    let text = review::cleaned(&hidden::strip(answer, None, None).0);
    if text.starts_with("<think>") || text.starts_with("◁think▷") {
        return None;
    }
    let line = text.lines().find(|line| !line.trim().is_empty())?;
    let mut name = line.trim().trim_start_matches('#').trim();
    loop {
        let mut bare = name;
        for (open, close) in [
            ("**", "**"),
            ("__", "__"),
            ("\"", "\""),
            ("'", "'"),
            ("`", "`"),
            ("“", "”"),
            ("‘", "’"),
        ] {
            bare = bare
                .strip_prefix(open)
                .and_then(|rest| rest.strip_suffix(close))
                .unwrap_or(bare);
        }
        if let Some((label, rest)) = bare.split_once(':')
            && label.trim().eq_ignore_ascii_case("title")
        {
            bare = rest;
        }
        bare = bare.trim();
        if bare == name {
            break;
        }
        name = bare;
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(name).filter(|name| !name.is_empty())
}

/// Names the chat and stores the name, unless the chat went or was renamed while the agent
/// ran. `first` is Orca's automatic naming, which leaves a chat past its first message alone.
fn generate(
    sessions: &Store,
    id: Uuid,
    first: bool,
    agent: &CommitAgent,
) -> io::Result<Option<String>> {
    let chats = sessions.chats()?;
    let Some((text, revision)) = chats.naming_prompt(id, first)? else {
        return Ok(None);
    };
    let cwd = chats.info(id)?.cwd;
    let answer = review::run_headless(&cwd, agent, run_args(agent.id), prompt(&text), "a name")?;
    let name = name_in(&answer)
        .ok_or_else(|| io::Error::other(format!("{} returned no name.", agent.id)))?;
    Ok(chats
        .change_title(id, revision, Change::Generated(name))?
        .title)
}

impl Desktop {
    /// A name typed on the chat's tab.
    fn typed_tab_title(&self, id: Uuid) -> bool {
        let key = Tab::Conversation(id, String::new()).key();
        self.benches
            .values()
            .any(|tabs| tabs.titles.contains_key(&key))
    }

    /// The project of the workspace a chat is open in.
    pub(crate) fn chat_project(&self, id: Uuid) -> Option<&Path> {
        let key = Tab::Conversation(id, String::new()).key();
        let tab = self
            .benches
            .iter()
            .find(|(_, tabs)| tabs.index_of(&key).is_some());
        let pane = || {
            let mut panes = self.chat_panes.iter();
            Some(panes.find(|(_, chat)| chat.current == Some(id))?.0)
        };
        self.rules_in(tab.map(|(workspace, _)| workspace).or_else(pane)?)
    }

    fn start_naming(&mut self, ctx: &egui::Context, id: Uuid, asked: bool, agent: CommitAgent) {
        let sessions = self.sessions.clone();
        let job = Job::start(ctx, move || generate(&sessions, id, !asked, &agent));
        self.chat_naming.0.insert(id, (asked, job));
    }

    pub(crate) fn regenerate_chat_name(&mut self, ctx: &egui::Context, chat: Option<Uuid>) {
        let refused = match chat {
            None => "Send a message first.",
            Some(id) if self.typed_tab_title(id) => {
                "You named this tab. Clear its name with Change Title first."
            }
            Some(id) => {
                if let Some((asked, _)) = self.chat_naming.0.get_mut(&id) {
                    *asked = true;
                } else if let Some(agent) = self.commit_agent_in(self.chat_project(id)) {
                    self.start_naming(ctx, id, true, agent);
                } else {
                    self.error = Some(
                        "Couldn't name this chat: install Claude or Codex, or choose the Source Control agent in Settings.".to_owned(),
                    );
                    return;
                }
                crate::toast::info(ctx, "Regenerating name…");
                return;
            }
        };
        self.error = Some(format!("Couldn't name this chat: {refused}"));
    }

    /// Names the chats whose first message was just sent, and shows the names that came.
    pub(crate) fn name_chats(&mut self, ctx: &egui::Context) {
        let sent: Vec<(Uuid, bool)> = self
            .chat_panes
            .values_mut()
            .chain(self.conversations.values_mut())
            .filter_map(|chat| chat.sent.take())
            .collect();
        self.name_workspaces(ctx, &sent);
        if self.settings.chat_auto_name {
            for (id, typed) in sent {
                let Some(agent) = self.commit_agent_in(self.chat_project(id)) else {
                    continue;
                };
                // A queued message goes out by itself. A custom command, which Ruca can't limit,
                // only runs when the user does something.
                let runs = typed || agent.command.is_none();
                if runs && !self.chat_naming.0.contains_key(&id) && !self.typed_tab_title(id) {
                    self.start_naming(ctx, id, false, agent);
                }
            }
        }
        let mut done = Vec::new();
        self.chat_naming.0.retain(|id, (asked, job)| {
            let Some(result) = job.poll() else {
                return true;
            };
            done.push((*id, *asked, result));
            false
        });
        for (id, asked, result) in done {
            match result {
                Ok(Some(name)) => {
                    for chat in self
                        .chat_panes
                        .values_mut()
                        .chain(self.conversations.values_mut())
                    {
                        chat.updated = None;
                    }
                    for tab in self.benches.values_mut().flat_map(|tabs| &mut tabs.list) {
                        if let Tab::Conversation(shown, title) = tab
                            && *shown == id
                        {
                            title.clone_from(&name);
                        }
                    }
                    ctx.request_repaint();
                }
                Err(e) if asked => self.error = Some(format!("Couldn't name this chat: {e}")),
                // As in Orca, the chat keeps its first message as its name.
                Ok(None) | Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
