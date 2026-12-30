//! Hand to bot…: gives a workspace to a bot, in a new chat of that bot. Unlike Orca, the
//! workspace stays where it is. The bot is told which agents are open there; they are not told.
use super::{
    Bot, Desktop, HOME, Uuid, Visit, catalog::Listed, controls, egui, visit::set_start_permission,
};
use crate::{activity::ThreadKey, chat::attachments::Draft, job::Job, onboarding::named};
use egui::RichText;
use ruca_sessions::chat::Chats;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const GOAL_LIMIT: usize = 4000;

/// Sends the first message of a chat, which starts the bot's agent.
type Send = Arc<dyn Fn(&Chats, Uuid, &str) -> io::Result<u64> + std::marker::Send + Sync>;

pub(super) struct HandOver {
    path: PathBuf,
    name: String,
    goal: String,
    files: Draft,
    picked: Option<Uuid>,
    /// Each tried bot's request for a chat, kept so that trying again never starts two.
    requests: HashMap<Uuid, Uuid>,
    job: Option<(Bot, Job<Uuid>)>,
    error: Option<String>,
    send: Send,
}

impl HandOver {
    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        if !self.goal.trim().is_empty() || !self.files.is_empty() {
            places.push(crate::unsent::titled("Goal for a bot", &self.name));
        }
    }
}

enum Asked {
    Close,
    NewBot,
    /// The bot picked, and the message as the dialog showed it.
    Send(Box<Bot>, io::Result<String>),
}

/// A branch's kind of change, which says nothing about what a bot is for.
const KINDS: [&str; 13] = [
    "fix", "feat", "feature", "chore", "refactor", "docs", "test", "perf", "build", "ci", "wip",
    "hotfix", "bugfix",
];

fn words(name: &str) -> Vec<&str> {
    let last = name.rsplit('/').find(|part| !part.is_empty());
    last.unwrap_or(name)
        .split(|c: char| matches!(c, '-' | '_' | '.') || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect()
}

/// "fix-relay-reconnect" becomes "Relay Reconnect", as in Orca.
fn suggested_name(workspace: &str) -> String {
    let mut words = words(workspace);
    if words.len() > 1 && KINDS.contains(&words[0].to_lowercase().as_str()) {
        words.remove(0);
    }
    let name: Vec<_> = words.into_iter().map(named).collect();
    name.join(" ").chars().take(64).collect()
}

/// The first line of the workspace's note, or else its branch in words.
fn suggested_purpose(note: Option<&str>, branch: Option<&str>) -> String {
    let note = note.and_then(|note| note.lines().map(str::trim).find(|line| !line.is_empty()));
    let purpose = note.map_or_else(
        || named(&words(branch.unwrap_or_default()).join(" ")),
        str::to_owned,
    );
    purpose.chars().take(200).collect()
}

/// The agents by name and state only: a tab's title can hold a terminal's own text.
fn listed(agents: &[(&'static str, &'static str)]) -> String {
    let agents: Vec<_> = agents
        .iter()
        .map(|(agent, status)| format!("{} ({})", named(agent), status.to_lowercase()))
        .collect();
    agents.join(", ")
}

/// What the bot is told, after Orca's own words.
fn message(
    path: &Path,
    name: &str,
    goal: &str,
    agents: &[(&'static str, &'static str)],
) -> io::Result<String> {
    let path = path.to_str().unwrap_or("\0");
    if path.chars().any(char::is_control) {
        return Err(io::Error::other(
            "This workspace’s folder name cannot be passed on to a bot.",
        ));
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let (team, count) = match agents.len() {
        0 => ("It has no agents open.".to_owned(), String::new()),
        count => (
            format!(
                "Agents open in it: {}. They go on by themselves, may change its files, and do not know about you. Do not stop them or type into their terminals; ask your owner if you need something from them.",
                listed(agents)
            ),
            format!(" ({count} {})", if count == 1 { "agent" } else { "agents" }),
        ),
    };
    let lead = format!(
        "[Your owner handed you the workspace {name}. Its path is {path}; use full paths under it when pointing at its files (relative paths resolve against your home folder). {team}]"
    );
    let goal = goal.trim();
    Ok(if goal.is_empty() {
        format!(
            "{lead}\n\nYour owner gave no goal for it yet. Run no commands. Reply with exactly this one line and nothing else, then wait: \"I've taken over {name}{count}. What should I do with it?\""
        )
    } else {
        format!(
            "{lead}\n\nRead its commits and changes to see where things stand. Then tell your owner in a few lines where things stand, and start on what they asked.\n\nYour owner's words:\n{goal}"
        )
    })
}

/// Opens the chat of `request` and sends the message once. A second try with the same request
/// finds the message already there and leaves it alone.
fn deliver(
    chats: &Chats,
    bot: &Bot,
    workspace: &Path,
    request: Uuid,
    message: &str,
    permission: Option<&str>,
    send: &Send,
) -> io::Result<Uuid> {
    let current = chats.bot(bot.id).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => io::Error::other("This bot was deleted. Pick another one."),
        _ => error,
    })?;
    if current.cwd != bot.cwd {
        return Err(io::Error::other("This bot’s folder has moved."));
    }
    if current.provider != bot.provider
        || current.settings != bot.settings
        || current.role.revision()? != bot.role.revision()?
    {
        return Err(io::Error::other(
            "This bot changed. Check its current agent and permissions before handing over the workspace.",
        ));
    }
    if !workspace.is_dir() {
        return Err(io::Error::other(
            "This workspace’s folder is no longer there.",
        ));
    }
    // Named, as an unnamed blank chat can be given to another request before this one sends.
    let chat = chats.open_bot_thread(bot.id, &format!("Hand-over {request}"))?;
    if !chats.history(chat, None, 1)?.is_empty() {
        return Ok(chat);
    }
    let recipient = chats.info(chat)?;
    if recipient.provider != current.provider || recipient.cwd != current.cwd {
        return Err(io::Error::other(
            "This chat belongs to an earlier bot configuration. Reopen Hand to bot.",
        ));
    }
    set_start_permission(chats, &current, chat, permission)?;
    send(chats, chat, message)?;
    Ok(chat)
}

impl HandOver {
    fn new(path: PathBuf, name: String, send: Send) -> Self {
        Self {
            path,
            name,
            goal: String::new(),
            files: Draft::default(),
            picked: None,
            requests: HashMap::new(),
            job: None,
            error: None,
            send,
        }
    }

    fn show(
        &mut self,
        ctx: &egui::Context,
        bots: &[&Listed],
        sessions: &ruca_sessions::Store,
        agents: &[(&'static str, &'static str)],
    ) -> Option<Asked> {
        let busy = self.job.is_some();
        let mut asked = None;
        let modal = egui::Modal::new(egui::Id::new("hand-to-bot"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 68.).clamp(286., 420.));
                let title = format!("Hand {} to a bot", self.name);
                ui.label(RichText::new(title).size(16.).strong());
                let rest = if self.error.is_some() { 190. } else { 140. };
                let message = controls::dialog_body(ui, rest, |ui| {
                    ui.weak("The bot works on it from a new chat in the bot’s own folder.");
                    ui.weak(match agents {
                        [] => "No agents are open in it.".to_owned(),
                        _ => format!(
                            "Agents open in it: {}. They go on by themselves; the bot is told about them.",
                            listed(agents)
                        ),
                    });
                    ui.add_space(4.);
                    let new = controls::ghost_button(ui, !busy, "New bot…");
                    if new.on_hover_text("Set one up for this workspace").clicked() {
                        asked = Some(Asked::NewBot);
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("hand-to-bot-list")
                        .max_height((ctx.screen_rect().height() - 410.).clamp(90., 280.))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for row in bots {
                                let on = self.picked == Some(row.bot.id);
                                let name = &row.bot.role.name;
                                let pick = ui
                                    .add_enabled(!busy, egui::RadioButton::new(on, name))
                                    .on_hover_text(&row.bot.role.purpose);
                                if pick.clicked() {
                                    self.picked = Some(row.bot.id);
                                }
                                ui.indent(row.bot.id, |ui| {
                                    let mut detail = row.description();
                                    if row.bot.paused {
                                        detail.insert_str(0, "Paused · ");
                                    }
                                    let detail = RichText::new(detail).weak().size(12.);
                                    ui.add(egui::Label::new(detail).truncate());
                                });
                            }
                        });
                    let caption = "What should it do with this? (optional)";
                    let caption = ui.label(RichText::new(caption).weak().size(12.5));
                    let field = ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.goal)
                            .hint_text("e.g. get it merged by Friday")
                            .char_limit(GOAL_LIMIT)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(caption.id);
                    ui.add_enabled_ui(!busy, |ui| {
                        self.files.show(
                            ui, sessions, &field, "this hand-over",
                            "The bot’s new chat keeps a copy of each file. The bot can open it with its own tools.",
                        );
                    });
                    let message = message(&self.path, &self.name, &self.goal, agents);
                    if let Ok(message) = &message {
                        ui.collapsing("What the bot is told", |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("hand-to-bot-message")
                                .max_height((ctx.screen_rect().height() - 410.).clamp(60., 130.))
                                .show(ui, |ui| ui.weak(message));
                        });
                    }
                    message
                });
                if let Some(error) = &self.error {
                    controls::dialog_error(ui, error);
                }
                ui.add_space(7.);
                ui.horizontal(|ui| {
                    let bot = bots.iter().find(|row| Some(row.bot.id) == self.picked);
                    let label = if busy { "Handing over…" } else { "Hand over" };
                    if controls::primary_button(ui, !busy && bot.is_some() && self.files.ready(), label).clicked() {
                        asked = bot.map(|row| Asked::Send(Box::new(row.bot.clone()), message));
                    }
                    if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if !busy && modal.should_close() {
            return Some(Asked::Close);
        }
        asked
    }
}

impl Desktop {
    pub(crate) fn open_hand_over(&mut self, path: PathBuf, name: String) {
        #[cfg(not(test))]
        let send: Send =
            Arc::new(|chats, chat, text| chats.send(chat, text, &ruca_workspace::program::path()?));
        #[cfg(test)]
        let send: Send = Arc::new(|_, _, _| Err(io::Error::other("a test sends nothing")));
        self.bot_list.hand_over = Some(HandOver::new(path, name, send));
    }

    /// Opens the New bot dialog over a hand-over, which waits for it unseen.
    fn new_bot_for(&mut self, path: PathBuf, name: &str, agents: &[(&'static str, &'static str)]) {
        let providers = self.bot_providers();
        let agent = agents
            .iter()
            .filter_map(|(agent, _)| crate::chat::provider_of(agent))
            .find(|provider| providers.contains(provider));
        self.create_bot(agent);
        let purpose = self.projects.iter().find_map(|project| {
            let (workspaces, metadata) = self.listed(project);
            let workspace = workspaces.iter().find(|w| w.path == path)?;
            let note = metadata.get(&path).map(|meta| meta.comment.as_str());
            Some(suggested_purpose(note, workspace.branch.as_deref()))
        });
        if let Some(draft) = &mut self.new_bot {
            draft.name = suggested_name(name);
            draft.purpose = purpose.unwrap_or_default();
            // An agent may be allowed to write only in its own folder.
            draft.folder = path;
        }
    }

    /// Picks the bot just made in the waiting hand-over, if there is one.
    pub(super) fn made_for_hand_over(&mut self, bot: Uuid) -> bool {
        let Some(dialog) = &mut self.bot_list.hand_over else {
            return false;
        };
        dialog.picked = Some(bot);
        // Its Home starts as if the bot had been opened after it was made.
        let home = self.sessions.chats().and_then(|chats| {
            let home = chats.open_bot_thread(bot, HOME)?;
            let permission = self.settings.bots.permission.mode();
            set_start_permission(&chats, &chats.bot(bot)?, home, permission)
        });
        if let Err(error) = home {
            self.error = Some(error.to_string());
        }
        true
    }

    pub(super) fn hand_over_dialog(&mut self, ctx: &egui::Context) {
        if self.new_bot.is_some() {
            return;
        }
        let Some(mut dialog) = self.bot_list.hand_over.take() else {
            return;
        };
        if let Some((bot, job)) = &dialog.job
            && let Some(result) = job.poll()
        {
            match result {
                Ok(chat) => {
                    let title = format!("{} Chat", bot.role.name);
                    let visit = Visit::recorded(bot.id, bot.cwd.clone(), chat, title);
                    self.bot_list.invalidate();
                    self.request_bot(visit);
                    return;
                }
                Err(error) => {
                    dialog.error = Some(error.to_string());
                    dialog.job = None;
                }
            }
        }
        self.bot_list.refresh(ctx, &self.sessions);
        let bots: Vec<_> = self.bot_list.visible(&self.settings).collect();
        let picked = bots.iter().find(|row| Some(row.bot.id) == dialog.picked);
        let agents: Vec<_> = self
            .open_agents(&dialog.path)
            // The bot's own chats are not other agents to it.
            .filter(|(key, ..)| {
                !picked.is_some_and(|row| {
                    let mut own = row.entries.iter();
                    own.any(|entry| *key == ThreadKey::Chat(entry.session_id))
                })
            })
            .map(|(_, agent, status)| (agent, status))
            .collect();
        match dialog.show(ctx, &bots, &self.sessions, &agents) {
            None => {}
            Some(Asked::Close) => return,
            Some(Asked::NewBot) => self.new_bot_for(dialog.path.clone(), &dialog.name, &agents),
            Some(Asked::Send(bot, message)) => {
                dialog.error = None;
                // Its chat opens afterwards, so its folder has to be one Ruca can show.
                match self.bot_place(&bot.cwd).and_then(|at| Ok((at, message?))) {
                    Ok((place, message)) => {
                        let request = *dialog.requests.entry(bot.id).or_insert_with(Uuid::new_v4);
                        let (sessions, send) = (self.sessions.clone(), dialog.send.clone());
                        let files = dialog.files.selected();
                        let permission = self.settings.bots.permission.mode();
                        let (to, workspace) = (bot.clone(), dialog.path.clone());
                        let store = self.store.clone();
                        let job = Job::start(ctx, move || {
                            place.owner(&store)?;
                            let chats = sessions.chats()?.attended();
                            let files = files?;
                            let send: Send = Arc::new(move |chats, chat, text| {
                                files
                                    .with_message(chats, chat, text, |sent| send(chats, chat, sent))
                            });
                            deliver(
                                &chats, &to, &workspace, request, &message, permission, &send,
                            )
                        });
                        dialog.job = Some((*bot, job));
                    }
                    Err(error) => dialog.error = Some(error.to_string()),
                }
            }
        }
        self.bot_list.hand_over = Some(dialog);
    }
}

#[cfg(test)]
mod tests;
