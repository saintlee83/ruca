//! The commands of the `/` picker. Those Ruca answers itself never reach the agent, whose
//! one-shot run would read most of them as text; the rest are the ones Claude's run carries out.
use super::{Chat, Job, Provider, Store, Uuid, egui, io, mcp_tray, tabs};
use ruca_sessions::chat::{CLAUDE_COMMANDS, options::takes_model};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Action {
    New,
    Model,
    Effort,
    Permissions,
    Clear,
    Goal,
    Plan,
    Mcp,
    Resume,
    Fork,
    RewindFiles,
}

/// What Ruca answers itself, by name.
const OWN: [(&str, Action); 11] = [
    ("new", Action::New),
    ("model", Action::Model),
    ("effort", Action::Effort),
    ("permissions", Action::Permissions),
    ("clear", Action::Clear),
    ("goal", Action::Goal),
    ("plan", Action::Plan),
    ("mcp", Action::Mcp),
    ("resume", Action::Resume),
    ("fork", Action::Fork),
    ("rewind-files", Action::RewindFiles),
];

pub(super) struct Row {
    pub name: &'static str,
    pub about: String,
}

#[derive(Default)]
pub(super) struct State {
    clearing: Option<(Uuid, Job<()>)>,
    /// The picker to open once its button is drawn.
    open: Option<Action>,
    /// The model search takes the keyboard when a command opened it.
    pub focus_search: bool,
    /// A skill picked by name goes to the agent, even one named like a command.
    pub skill: Option<String>,
}

impl State {
    pub fn clearing(&self) -> bool {
        self.clearing.is_some()
    }

    /// Opens `action`'s menu, whose popup is `popup`, if a command asked for it.
    pub fn open(&mut self, ctx: &egui::Context, action: Action, popup: egui::Id) {
        if self.open == Some(action) {
            self.open = None;
            egui::Popup::open_id(ctx, popup);
        }
    }
}

impl Chat {
    /// The commands this chat can run now, in Orca's order.
    pub(super) fn commands(&self, agent: Provider, busy: bool, replyable: bool) -> Vec<Row> {
        let open = self.current.is_some();
        // A bot's chat keeps the bot's own options.
        let own = self.bot.is_none() && (!open || replyable);
        let idle = own && !busy;
        let forks = open && self.rewind.offered && agent.forks();
        let mut rows: Vec<_> = forks
            .then(|| self.side_rows())
            .into_iter()
            .flatten()
            .collect();
        let mut add = |offered: bool, name, about: &str| {
            if offered {
                let about = about.to_owned();
                rows.push(Row { name, about });
            }
        };
        let model = self.model.as_deref();
        let efforts = match agent {
            Provider::Codex => !ruca_sessions::chat::codex::efforts(model).is_empty(),
            Provider::Claude => true,
            Provider::Copilot => model.is_some(),
            _ => false,
        };
        add(
            open && !self.pinned && !self.submitting(),
            "new",
            "Start a new chat",
        );
        let about = if efforts {
            "Choose the model and reasoning effort"
        } else {
            "Choose the model"
        };
        add(idle && takes_model(agent), "model", about);
        add(idle && efforts, "effort", "Choose reasoning effort");
        add(
            idle && agent != Provider::OpenCode,
            "permissions",
            &format!("Choose what {agent:?} is allowed to do"),
        );
        let context = open && self.thread.is_some();
        add(
            idle && (context || open && self.rewind.fork) && self.queued.is_empty(),
            "clear",
            "Clear conversation context",
        );
        // With the Goal chip on, the message would become the goal instead.
        let claude = own && agent == Provider::Claude && !self.goal_mode;
        for (name, about) in CLAUDE_COMMANDS {
            let needs_context = matches!(*name, "compact" | "context");
            add(claude && (context || !needs_context), name, about);
        }
        add(idle, "goal", "Set or view the goal");
        let plan = own && self.plan_mode(agent).is_some();
        add(plan, "plan", "Switch to Plan mode");
        let mcp = open && mcp_tray::told_by(agent);
        add(mcp, "mcp", "Show MCP servers");
        add(true, "resume", "Open Agent Session History");
        add(forks, "fork", "Fork this chat from its latest response");
        add(
            open && idle && self.rewind.offered,
            "rewind-files",
            "Choose additional files for future snapshots",
        );
        rows
    }

    /// The command of Ruca's own the composer holds, and what follows it. None goes to the agent.
    fn own_command(&self, agent: Provider) -> Option<(&'static str, Action, String)> {
        let prompt = self.prompt.trim_start();
        let (name, rest) = prompt
            .split_once(char::is_whitespace)
            .unwrap_or((prompt, ""));
        let name = name.strip_prefix('/')?.to_lowercase();
        if self.commands.skill.as_ref() == Some(&name) {
            return None;
        }
        let (name, action) = OWN.into_iter().find(|(own, _)| *own == name)?;
        // An option Ruca does not have for this agent may still be one of the agent's.
        let known = match action {
            Action::Effort => matches!(
                agent,
                Provider::Codex | Provider::Claude | Provider::Copilot
            ),
            Action::Permissions => agent != Provider::OpenCode,
            Action::Model => takes_model(agent),
            Action::Plan => agent == Provider::Claude,
            Action::Mcp => mcp_tray::told_by(agent),
            Action::Fork => agent.forks(),
            _ => true,
        };
        known.then(|| (name, action, rest.trim().to_owned()))
    }

    /// Runs the command the composer holds. True when nothing is left to send; `/goal` with
    /// words leaves them as the message to send.
    pub(super) fn run_command(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        agent: Provider,
        busy: bool,
        replyable: bool,
    ) -> bool {
        let Some((name, action, rest)) = self.own_command(agent) else {
            return false;
        };
        ctx.request_repaint();
        self.error = None;
        let offered = self.commands(agent, busy, replyable);
        if !offered.iter().any(|row| row.name == name) {
            self.error = Some(if action == Action::Clear && !self.queued.is_empty() {
                "Send or delete the queued messages, then send /clear again.".to_owned()
            } else if busy {
                format!("Wait for the agent to finish or stop it, then send /{name} again.")
            } else if action == Action::Clear && self.thread.is_none() && !self.rewind.fork {
                "This chat has no context to clear.".to_owned()
            } else {
                format!("/{name} isn't available in this chat.")
            });
            return true;
        }
        if !rest.is_empty() && !matches!(action, Action::Goal | Action::Plan | Action::Resume) {
            self.error = Some(format!(
                "Send /{name} on its own, then write your message. Your text is still here."
            ));
            return true;
        }
        let seen = self.latest_shown();
        if action == Action::Clear && seen.is_none() {
            self.error = Some("Go to the latest message, then send /clear again.".to_owned());
            return true;
        }
        let reply = seen.and(self.latest_reply());
        if action == Action::Fork && reply.is_none() {
            self.error = Some(if seen.is_none() && !self.turns.is_empty() {
                "Go to the latest message, then send /fork again.".to_owned()
            } else {
                "There's no response to fork yet.".to_owned()
            });
            return true;
        }
        self.recovery.clear();
        self.prompt.clear();
        match action {
            Action::Fork => {
                if let Some(turn) = reply {
                    self.fork_from(ctx, sessions, turn);
                }
            }
            Action::New => self.open_tab = Some(tabs::Open::New),
            Action::Resume => self.history = Some(rest),
            Action::Clear => self.clear_context(ctx, sessions, seen),
            Action::Mcp => {
                self.mcp.open = true;
                self.updated = None;
            }
            Action::Goal if rest.eq_ignore_ascii_case("clear") => {
                self.goal_mode = false;
                self.picks();
                self.exit_goal(sessions);
            }
            Action::Goal => {
                self.goal_mode = true;
                self.picks();
                let ends = rest.is_empty();
                self.prompt = rest;
                self.return_pasted();
                return ends;
            }
            Action::Plan => {
                self.prompt = rest;
                self.return_pasted();
                // Without Plan mode the message is not sent.
                return !self.set_plan_mode(sessions, true) || self.prompt.is_empty();
            }
            Action::RewindFiles => self.manage_extra_files(ctx, sessions),
            Action::Model | Action::Effort | Action::Permissions => {
                self.commands.open = Some(action);
                self.commands.focus_search = action == Action::Model;
            }
        }
        true
    }

    pub(super) fn exit_goal(&mut self, sessions: &Store) {
        let Some(id) = self.current else { return };
        match sessions
            .chats()
            .and_then(|c| c.options(id, None, Some(None)))
        {
            Ok(_) => self.goal = None,
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// The chat's last turn as this window read it, unless it shows earlier ones only.
    fn latest_shown(&self) -> Option<u64> {
        let latest = self.before.is_none() && !self.transcript.off_tail();
        self.turns.last().filter(|_| latest).map(|turn| turn.number)
    }

    /// Clears the context the owner has `seen` up to that turn.
    fn clear_context(&mut self, ctx: &egui::Context, sessions: &Store, seen: Option<u64>) {
        let Some(id) = self.current else { return };
        let sessions = sessions.clone();
        let work = move || {
            let chats = sessions.chats()?;
            let context = chats.chat_context(id)?;
            if context.last_turn != seen {
                return Err(io::Error::other(
                    "This chat went on in another window. Check it, then send /clear again.",
                ));
            }
            let version = context.version.ok_or_else(|| {
                io::Error::other(
                    "Couldn't clear this chat. Close its CLI if one is open. A bot's chat is cleared by starting a new one.",
                )
            })?;
            chats.clear_chat_context(id, &version, Uuid::new_v4())?;
            Ok(())
        };
        self.commands.clearing = Some((id, Job::start(ctx, work)));
    }

    /// Takes in a clear that ended. One that failed for a chat left since is still told.
    pub(super) fn poll_clear(&mut self, ctx: &egui::Context) {
        let Some(result) = self.commands.clearing.as_ref().and_then(|(_, j)| j.poll()) else {
            return;
        };
        let cleared = self.commands.clearing.take().map(|(id, _)| id);
        self.updated = None;
        match result {
            Err(e) if cleared == self.current => self.error = Some(e.to_string()),
            Err(e) => crate::toast::info(ctx, e.to_string()),
            Ok(()) => {}
        }
    }

    /// Orca's row: the command, then what it does.
    pub(super) fn command_label(ui: &egui::Ui, name: &str, about: &str) -> egui::text::LayoutJob {
        let mut job = egui::text::LayoutJob::default();
        let font = egui::FontId::proportional(13.0);
        let plain = |color| egui::TextFormat::simple(font.clone(), color);
        job.append(name, 0.0, plain(ui.visuals().text_color()));
        job.append(
            &format!(" {about}"),
            5.0,
            plain(ui.visuals().weak_text_color()),
        );
        job
    }
}

#[cfg(test)]
mod tests;
