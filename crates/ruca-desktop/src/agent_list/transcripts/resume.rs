//! Resume a conversation from an agent's own files in a terminal of its folder, or as a chat.
use super::{Row, log};
use crate::{
    Desktop, Navigation, Page, job::Job, sidebar, terminal::shell_word, toast,
    workbench::agent_drop::SessionTarget,
};
use eframe::egui::{Button, Context, Ui};
use ruca_sessions::{
    Uuid,
    chat::{Provider, rewind::CliSession},
};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

/// What the menu of a conversation asks for.
#[derive(Clone, Copy)]
pub(crate) enum Way {
    /// To the terminal that has it open, or else to one where it goes on.
    Terminal,
    Chat,
    Log,
    RemoveLog,
}

/// What to do in the workspace a session of the list belongs to, once that is open.
pub(crate) enum Visit {
    /// Show the terminal that has it.
    Terminal(Uuid),
    /// Go on with it by this command.
    Resume(Box<Row>, Vec<OsString>),
}

/// The chat on its way that goes on with a conversation, with its name, and the workspace that
/// was open when the user asked for it.
pub(in crate::agent_list) struct Making {
    workspace: PathBuf,
    job: Job<(Uuid, String)>,
}

/// The agents whose conversation a chat can go on with.
fn chats(agent: &str) -> Option<Provider> {
    match agent {
        "claude" => Some(Provider::Claude),
        "codex" => Some(Provider::Codex),
        _ => None,
    }
}

/// Orca's words for going to the terminal that has a session open.
pub(crate) const JUMP: &str = "Jump to Original Pane";

/// The arguments that make the agent continue a session.
fn arguments(agent: &str, session: &str) -> Vec<String> {
    match agent {
        "codex" => vec!["resume".into(), session.into()],
        "opencode" => vec!["--session".into(), session.into()],
        "copilot" => vec![format!("--resume={session}")],
        _ => vec!["--resume".into(), session.into()],
    }
}

fn words(row: &Row) -> impl Iterator<Item = OsString> {
    let words = arguments(&row.agent, &row.session);
    words.into_iter().map(OsString::from)
}

/// The session a command makes the agent go on with, when it names one by its ID. A name, a
/// number or `latest` can be any.
pub(crate) fn named(agent: &str, argv: &[OsString]) -> Option<String> {
    let words = || argv.iter().filter_map(|word| word.to_str());
    // A fork writes a new session, not the one it is made from.
    if words().any(|word| matches!(word, "--fork-session" | "--fork")) {
        return None;
    }
    let flag = match agent {
        "codex" => "resume",
        "opencode" => "--session",
        _ => "--resume",
    };
    let inline = || words().find_map(|word| word.strip_prefix(flag)?.strip_prefix('='));
    let id = words().skip_while(|word| *word != flag).nth(1);
    id.or_else(inline)
        .filter(|id| id.parse::<Uuid>().is_ok() || id.starts_with("ses_"))
        .map(str::to_owned)
}

/// Whether a command may take up a session from before.
pub(crate) fn takes_up(agent: &str, argv: &[OsString]) -> bool {
    argv.iter().any(|word| {
        let word = word.to_string_lossy();
        let word = word.split('=').next().unwrap_or_default();
        // `-c` sets an option of Codex.
        match agent {
            "codex" => matches!(word, "resume" | "fork"),
            _ => matches!(
                word,
                "--resume" | "-r" | "--continue" | "-c" | "--session" | "-s" | "--from-pr"
            ),
        }
    })
}

/// The line that resumes the conversation from any shell; none for a folder that no quoting
/// makes safe there.
pub(super) fn command(row: &Row) -> Option<String> {
    let resume = format!(
        "{} {}",
        row.agent,
        arguments(&row.agent, &row.session).join(" ")
    );
    if row.cwd.as_os_str().is_empty() {
        return Some(resume);
    }
    let cd = if cfg!(windows) { "cd /d" } else { "cd" };
    Some(format!("{cd} {} && {resume}", shell_word(&row.cwd)?))
}

/// Orca's session row menu for such a conversation; says what to do with it. One that is `open`
/// in a terminal is not resumed in another.
pub(crate) fn menu(ui: &mut Ui, row: &Row, open: bool) -> Option<Way> {
    const NO_FOLDER: &str = "Its history does not name a folder.";
    let named = !row.cwd.as_os_str().is_empty();
    let mut resume = None;
    let (enabled, label) = if open {
        (true, JUMP)
    } else {
        (named, "Resume in Terminal")
    };
    if ui
        .add_enabled(enabled, Button::new(label))
        .on_disabled_hover_text(NO_FOLDER)
        .clicked()
    {
        resume = Some(Way::Terminal);
    }
    let can_chat = chats(&row.agent).is_some();
    if ui
        .add_enabled(named && can_chat, Button::new("Resume in New Chat"))
        .on_hover_text("The chat goes on in a copy of the session, which itself stays as it is.")
        .on_disabled_hover_text(if can_chat {
            NO_FOLDER
        } else {
            "A chat can go on with sessions of Claude and Codex. Resume this one in a terminal."
        })
        .clicked()
    {
        resume = Some(Way::Chat);
    }
    let line = command(row);
    if ui
        .add_enabled(line.is_some(), Button::new("Copy Resume Command"))
        .clicked()
        && let Some(line) = line
    {
        toast::copy(ui.ctx(), line, "resume command");
        ui.close();
    }
    ui.separator();
    if row.log.as_deref().is_some_and(log::readable) && ui.button("Open Log").clicked() {
        resume = Some(Way::Log);
    }
    if let Some(log) = &row.log
        && ui.button("Reveal Log").clicked()
    {
        sidebar::reveal(ui.ctx(), log);
        ui.close();
    }
    if row.log.as_deref().is_some_and(log::readable)
        && ui
            .add_enabled(!open, Button::new("Move session log to trash…"))
            .on_disabled_hover_text("Close the session first.")
            .clicked()
    {
        resume = Some(Way::RemoveLog);
    }
    if ui.button("Copy Session ID").clicked() {
        toast::copy(ui.ctx(), row.session.clone(), "session ID");
        ui.close();
    }
    if resume.is_some() {
        ui.close();
    }
    resume
}

impl Desktop {
    /// The agent's command, or says why the session cannot go on.
    fn resumes(&mut self, row: &Row) -> Option<Vec<OsString>> {
        if row.cwd.as_os_str().is_empty() {
            self.error = Some(
                "This session’s history does not name its folder. Copy the resume command and run it in the folder the session was started in."
                    .into(),
            );
            return None;
        }
        if let Err(e) = ruca_workspace::reach::answers(&row.cwd) {
            self.error = Some(e.to_string());
            return None;
        }
        if !row.cwd.is_dir() {
            self.error = Some("The session’s original folder is unavailable.".into());
            return None;
        }
        let Some(agent) = self.installed_agents.iter().find(|a| a.id == row.agent) else {
            self.error = Some(format!(
                "{} was not found. Install it, then resume the session.",
                super::super::view::agent_name(&row.agent)
            ));
            return None;
        };
        Some(agent.command())
    }

    /// Whether a terminal starts right now to go on with it.
    pub(crate) fn is_resuming(&self, row: &Row) -> bool {
        let words: Vec<OsString> = words(row).collect();
        let mut starts = self
            .session_starts
            .iter()
            .filter_map(|s| s.resumes.as_ref());
        starts.any(|argv| argv.ends_with(&words))
    }

    /// Resumes a session that no terminal has open, as far as that is known.
    pub(crate) fn request_transcript(&mut self, ctx: &Context, workspace: &Path, row: &Row) {
        let Some(mut argv) = self.resumes(row) else {
            return;
        };
        argv.extend(words(row));
        let owner = self.workspace_holding(&row.place, workspace);
        self.request_visit(ctx, owner, Visit::Resume(Box::new(row.clone()), argv));
    }

    pub(crate) fn request_visit(&mut self, ctx: &Context, workspace: PathBuf, visit: Visit) {
        if self.workspace.as_ref() == Some(&workspace) {
            self.visit_session(ctx, workspace, visit);
        } else {
            // Ordinary navigation settles edits in the open workspace first.
            self.next = Some(Navigation::AgentSession(workspace, visit));
        }
    }

    /// Makes the chat, which starts no agent.
    pub(crate) fn request_transcript_chat(&mut self, ctx: &Context, workspace: &Path, row: &Row) {
        if self.resumes(row).is_none() {
            return;
        }
        if self.agent_list.making.is_some() {
            return toast::info(
                ctx,
                "Another chat is still being made. Wait for it, then try again.",
            );
        }
        let roots = &self.agent_list.scan.roots;
        let root = roots.iter().find(|(agent, _)| *agent == row.agent);
        let home = root.and_then(|(_, sessions)| sessions.parent());
        let (Some(agent), Some(home), Some(log)) = (chats(&row.agent), home, &row.log) else {
            return;
        };
        let (sessions, home, log) = (self.sessions.clone(), home.to_owned(), log.clone());
        let permission = self.settings.chat_behavior.permission.mode();
        let row = row.clone();
        let job = Job::start(ctx, move || {
            let chats = sessions.chats()?;
            let session = CliSession {
                agent,
                id: &row.session,
                home: &home,
                log: &log,
                cwd: &row.cwd,
                title: &row.title,
            };
            let chat = chats
                .continue_cli_session(&session, permission)
                .map_err(|e| {
                    io::Error::other(format!(
                        "{agent:?}'s session couldn't be resumed in a chat. It stays as it was. {e}"
                    ))
                })?;
            Ok((chat, chats.info(chat)?.title.unwrap_or_default()))
        });
        self.agent_list.making = Some(Making {
            workspace: workspace.to_owned(),
            job,
        });
    }

    /// Opens a chat that is made, unless the user went elsewhere meanwhile.
    pub(crate) fn poll_transcript_chat(&mut self, ctx: &Context) {
        let making = self.agent_list.making.as_ref();
        let Some(made) = making.and_then(|making| making.job.poll()) else {
            return;
        };
        let from = self.agent_list.making.take().map(|making| making.workspace);
        self.agent_list.read = None;
        match made {
            Ok((id, title))
                if self.workspace == from
                    && self.page == Page::Workbench
                    && self.next.is_none() =>
            {
                let from = from.unwrap_or_default();
                self.request_session(&from, id, SessionTarget::NewTab(title));
            }
            Ok((_, title)) => {
                toast::info(
                    ctx,
                    format!("The chat “{title}” is ready. Open it in Agents."),
                );
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// The deepest known workspace a folder is in, by its real path, or the folder itself.
    /// Workspaces are listed with their real paths: looking them up here could hang the window.
    pub(crate) fn workspace_holding(&self, folder: &Path, open: &Path) -> PathBuf {
        std::iter::once(open)
            .chain(
                self.listings
                    .values()
                    .flat_map(|list| list.workspaces.iter().map(|w| w.path.as_path())),
            )
            .filter(|root| folder.starts_with(root))
            .max_by_key(|root| root.components().count())
            .unwrap_or(folder)
            .to_owned()
    }

    pub(crate) fn visit_session(&mut self, ctx: &Context, workspace: PathBuf, visit: Visit) {
        if self.workspace.as_ref() == Some(&workspace) && self.explorer.is_some() {
            // Opening it again would drop the unsaved edits in its editor.
            self.page = crate::Page::Workbench;
        } else {
            self.visit_activity(workspace.clone(), None);
        }
        if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
            return;
        }
        let (row, argv) = match visit {
            Visit::Terminal(id) => {
                let second = self.active_group(&workspace);
                return self.attach_session(workspace, id, second);
            }
            Visit::Resume(row, argv) => (row, argv),
        };
        // It can have been opened since the click, while the user was asked about unsaved edits, or
        // be in the strip that was just opened.
        self.fill_all_now();
        if let Some((owner, id)) = self.terminal_with(&row) {
            return self.request_visit(ctx, owner, Visit::Terminal(id));
        }
        if let Some(tabs) = self.benches.get_mut(&workspace)
            && let Some(pending) = self.session_starts.iter().find_map(|launch| {
                (launch.workspace == workspace && launch.resumes.as_ref() == Some(&argv))
                    .then(|| launch.target.index(tabs))
                    .flatten()
            })
        {
            tabs.focus(pending);
            return;
        }
        let second = self.active_group(&workspace);
        self.start_terminal_in_folder(ctx, workspace, row.cwd, argv.clone(), second);
        if let Some(launch) = self.session_starts.last_mut() {
            launch.resumes = Some(argv);
        }
    }
}
