//! Resume a conversation from an agent's own files in a terminal of its folder, or as a chat.
use super::Row;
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

/// Where a conversation goes on.
#[derive(Clone, Copy)]
pub(crate) enum Way {
    Terminal,
    Chat,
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

/// The arguments that make the agent continue a session.
fn arguments(agent: &str, session: &str) -> Vec<String> {
    match agent {
        "codex" => vec!["resume".into(), session.into()],
        "opencode" => vec!["--session".into(), session.into()],
        "copilot" => vec![format!("--resume={session}")],
        _ => vec!["--resume".into(), session.into()],
    }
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

/// Orca's session row menu for such a conversation; says whether to resume it, and where.
pub(crate) fn menu(ui: &mut Ui, row: &Row) -> Option<Way> {
    const NO_FOLDER: &str = "Its history does not name a folder.";
    let named = !row.cwd.as_os_str().is_empty();
    let mut resume = None;
    if ui
        .add_enabled(named, Button::new("Resume in Terminal"))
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
    if let Some(log) = &row.log
        && ui.button("Reveal Log").clicked()
    {
        sidebar::reveal(ui.ctx(), log);
        ui.close();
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

    pub(crate) fn request_transcript(&mut self, ctx: &Context, workspace: &Path, row: &Row) {
        let Some(mut argv) = self.resumes(row) else {
            return;
        };
        argv.extend(
            arguments(&row.agent, &row.session)
                .into_iter()
                .map(OsString::from),
        );
        let owner = self.workspace_holding(&row.place, workspace);
        if owner == workspace {
            self.resume_transcript(ctx, owner, row.cwd.clone(), argv);
        } else {
            // Ordinary navigation settles edits in the open workspace first.
            self.next = Some(Navigation::ResumeTranscript(owner, row.cwd.clone(), argv));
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
    fn workspace_holding(&self, folder: &Path, open: &Path) -> PathBuf {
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

    pub(crate) fn resume_transcript(
        &mut self,
        ctx: &Context,
        workspace: PathBuf,
        cwd: PathBuf,
        argv: Vec<OsString>,
    ) {
        if self.workspace.as_ref() == Some(&workspace) && self.explorer.is_some() {
            // Opening it again would drop the unsaved edits in its editor.
            self.page = crate::Page::Workbench;
        } else {
            self.visit_activity(workspace.clone(), None);
        }
        if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
            return;
        }
        // Two agents on one conversation would each write to its file.
        // shortcut: a terminal kept from an earlier run of Ruca is not recognized; compare
        // with the session's saved command once the store gives it.
        let running = self.benches.get(&workspace).and_then(|tabs| {
            tabs.terminals()
                .flat_map(|split| split.leaves())
                .find(|terminal| !terminal.ended && terminal.runs(&argv))
                .map(|terminal| terminal.id())
        });
        if let Some(pane) = running {
            self.focus_agent_pane(&workspace, pane);
            return;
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
        self.start_terminal_in_folder(ctx, workspace, cwd, argv.clone(), second);
        if let Some(launch) = self.session_starts.last_mut() {
            launch.resumes = Some(argv);
        }
    }
}
