//! Resume a conversation from an agent's own files in a terminal of its folder.
use super::Row;
use crate::{Desktop, Navigation, sidebar, terminal::shell_word, toast};
use eframe::egui::{Button, Context, Ui};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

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

/// Orca's session row menu for such a conversation; says whether to resume it.
pub(crate) fn menu(ui: &mut Ui, row: &Row) -> bool {
    let named = !row.cwd.as_os_str().is_empty();
    let resume = ui
        .add_enabled(named, Button::new("Resume in Terminal"))
        .on_disabled_hover_text("Its history does not name a folder.")
        .clicked();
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
        sidebar::reveal(log);
        ui.close();
    }
    if ui.button("Copy Session ID").clicked() {
        toast::copy(ui.ctx(), row.session.clone(), "session ID");
        ui.close();
    }
    if resume {
        ui.close();
    }
    resume
}

impl Desktop {
    pub(crate) fn request_transcript(&mut self, ctx: &Context, workspace: &Path, row: &Row) {
        if row.cwd.as_os_str().is_empty() {
            self.error = Some(
                "This session’s history does not name its folder. Copy the resume command and run it in the folder the session was started in."
                    .into(),
            );
            return;
        }
        if !row.cwd.is_dir() {
            self.error = Some("The session’s original folder is unavailable.".into());
            return;
        }
        let Some(agent) = self.installed_agents.iter().find(|a| a.id == row.agent) else {
            self.error = Some(format!(
                "{} was not found. Install it, then resume the session.",
                super::super::view::agent_name(&row.agent)
            ));
            return;
        };
        let mut argv = agent.command();
        argv.extend(
            arguments(&row.agent, &row.session)
                .into_iter()
                .map(OsString::from),
        );
        let owner = self.workspace_holding(&row.cwd, workspace);
        if owner == workspace {
            self.resume_transcript(ctx, owner, row.cwd.clone(), argv);
        } else {
            // Ordinary navigation settles edits in the open workspace first.
            self.next = Some(Navigation::ResumeTranscript(owner, row.cwd.clone(), argv));
        }
    }

    /// The deepest known workspace a folder is in, or the folder itself.
    fn workspace_holding(&self, folder: &Path, open: &Path) -> PathBuf {
        let real = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
        std::iter::once(open)
            .chain(
                self.listings
                    .values()
                    .flat_map(|list| list.workspaces.iter().map(|w| w.path.as_path())),
            )
            .filter_map(|path| Some((path.canonicalize().ok()?, path)))
            .filter(|(root, _)| real.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .map_or_else(|| folder.to_owned(), |(_, path)| path.to_owned())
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
