//! Parallel setup uses a separate terminal. A chat that waits for setup
//! stays in memory until that exact terminal exits successfully.
use super::{Composer, Desktop, Target, controls, egui, job::Job, theme, toast};
use crate::{SetupChoice, chat, state::Settings};
use ruca_sessions::{State, Uuid};
use std::{
    ffi::OsString,
    sync::mpsc,
    time::{Duration, Instant},
};

/// Setup in the dialog's property list: Orca's Run setup, with where the script comes from,
/// the script itself, then the choices that only matter when it runs.
pub(crate) fn setup_rows(ui: &mut egui::Ui, choice: &mut SetupChoice, review: bool, agent: bool) {
    ask_row(ui, "Run setup", "setup-script", choice);
    if !choice.run {
        return;
    }
    if review {
        ui.weak("Only for this review");
    } else {
        switch(ui, "Always trust", "", &mut choice.trust)
            .on_hover_text("Trust this exact setup script for future workspaces.");
    }
    if agent {
        switch(ui, "Wait before agent", "", &mut choice.wait)
            .on_hover_text("When off, setup runs in its own terminal alongside the agent.");
    }
}

fn switch(ui: &mut egui::Ui, label: &str, note: &str, on: &mut bool) -> egui::Response {
    crate::property_row(ui, label, |ui, _| {
        ui.label(egui::RichText::new(note).size(11.0).weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            controls::switch(ui, on, label)
        })
        .inner
    })
}

/// Whether a script runs, and all of it: it runs with the user's rights.
pub(super) fn ask_row(ui: &mut egui::Ui, label: &str, id: &str, choice: &mut SetupChoice) {
    switch(ui, label, choice.source, &mut choice.run);
    ui.add_space(4.0);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(96.0)
        .show(ui, |ui| {
            let script = chat::hidden::reveal(&choice.script);
            let script = egui::RichText::new(script);
            ui.add(egui::Label::new(script.font(theme::mono(12.0)).weak()).wrap());
        });
    ui.add_space(4.0);
    let p = theme::palette(ui.ctx());
    let end = ui.cursor().top();
    ui.painter()
        .hline(ui.max_rect().x_range(), end, p.hairline());
}

#[derive(Default)]
pub(crate) struct Opening {
    pub chat: Option<Composer>,
    /// The issue command, which runs beside the setup and the agent.
    pub issue: Option<String>,
    /// The chosen comments of a pull request that the first prompt quotes.
    pub taken: Option<crate::pulls::Taken>,
    setup: Option<(String, bool)>,
}

impl Opening {
    pub(crate) fn prepare(
        chat: Option<Composer>,
        setup: Option<&SetupChoice>,
        agent: Option<&str>,
        mut argv: Vec<OsString>,
    ) -> (Self, Vec<OsString>, Option<String>) {
        let mut opening = Self {
            chat,
            ..Self::default()
        };
        let mut title = None;
        if let Some(choice) = setup.filter(|choice| choice.run) {
            if opening.chat.is_some() || (!choice.wait && agent.is_some()) {
                opening.setup = Some((choice.script.clone(), choice.wait));
            } else {
                argv = crate::after_setup(&choice.script, argv);
                title = Some(agent.unwrap_or("Shell").to_owned());
            }
        }
        (opening, argv, title)
    }

    pub(super) fn launch(
        mut self,
        app: &mut Desktop,
        ctx: &egui::Context,
        target: Target,
        argv: Vec<OsString>,
        title: Option<String>,
    ) {
        let variables = target.project.script_variables(&target.workspace.path);
        let variables = variables.map(|(name, value)| (name.into(), value)).to_vec();
        let path = &target.workspace.path;
        // From here on a chat has its messages, at least as a draft.
        if self.chat.is_some()
            && let Some(taken) = self.taken.take()
        {
            taken.done();
        }
        if let Some(command) = self.issue {
            app.start_script_terminal(ctx, path, path, "Issue command", command, variables.clone());
        }
        if let Some((script, wait)) = self.setup {
            let ready =
                app.start_script_terminal(ctx, path, path, "Setup", script, variables.clone());
            if wait && let Some(composer) = self.chat {
                app.waiting_setups.push(Waiting {
                    target,
                    composer,
                    ready,
                    session: None,
                    poll: None,
                    last: None,
                });
                return;
            }
        }
        if let Some(chat) = self.chat {
            chat.open(app, ctx, target);
        } else {
            let before = app.session_starts.len();
            // The dialog resolved the requested surface, including an
            // explicit terminal override of a chat-by-default agent.
            let path = target.workspace.path;
            if crate::without_setup(&argv) == argv {
                app.start_terminal(ctx, path, argv, None);
            } else {
                app.start_with_variables(ctx, path, argv, variables);
            }
            if let Some(launch) = app.session_starts.get_mut(before) {
                launch.title = title;
                launch.taken = self.taken;
            }
        }
    }
}

pub(crate) fn chat_by_default(settings: &Settings, id: &str) -> bool {
    chat::provider_of(id).is_some()
        && match settings.agents_open_as.as_str() {
            "chat" => true,
            "per-agent" => settings
                .agent_surfaces
                .get(id)
                .is_some_and(|surface| surface == "chat"),
            _ => false,
        }
}

pub(crate) struct Waiting {
    pub(super) target: Target,
    pub(super) composer: Composer,
    ready: mpsc::Receiver<Uuid>,
    session: Option<Uuid>,
    poll: Option<Job<ruca_sessions::Info>>,
    last: Option<Instant>,
}

impl Waiting {
    /// The message that waits, and the workspace it is for.
    pub(crate) fn message(&self) -> (&str, &Composer) {
        let name = self.target.workspace.path.file_name();
        let name = name.and_then(std::ffi::OsStr::to_str).unwrap_or_default();
        (name, &self.composer)
    }

    #[cfg(all(test, unix))]
    pub(super) fn never_ready(target: Target) -> Self {
        Self {
            target,
            composer: Composer::new(ruca_sessions::chat::Provider::Codex, false, String::new()),
            ready: mpsc::channel().1,
            session: None,
            poll: None,
            last: None,
        }
    }

    fn outcome(&mut self, ctx: &egui::Context, store: &ruca_sessions::Store) -> Option<bool> {
        if self.session.is_none() {
            self.session = Some(match self.ready.try_recv() {
                Ok(id) => id,
                Err(mpsc::TryRecvError::Disconnected) => return Some(false),
                Err(mpsc::TryRecvError::Empty) => return None,
            });
        }
        if let Some(reply) = self.poll.as_ref().and_then(Job::poll) {
            self.poll = None;
            match reply {
                Ok(info) if matches!(info.state, State::Starting | State::Running) => {}
                Ok(info) => return Some(info.state == State::Exited && info.exit_code == Some(0)),
                Err(_) => return Some(false),
            }
        }
        let delay = Duration::from_millis(600);
        if self.poll.is_none() {
            if let Some(last) = self.last
                && last.elapsed() < delay
            {
                ctx.request_repaint_after(delay.saturating_sub(last.elapsed()));
            } else {
                let store = store.clone();
                let id = self.session?;
                self.poll = Some(Job::start(ctx, move || store.open(id)?.info()));
                self.last = Some(Instant::now());
            }
        }
        None
    }

    fn complete(mut self, app: &mut Desktop, ctx: &egui::Context, success: bool) {
        if !success {
            self.composer.keep_draft();
            toast::info(
                ctx,
                "Setup did not finish successfully. Messages are in the chat draft.",
            );
        }
        self.composer.open(app, ctx, self.target);
    }
}

impl Desktop {
    pub(super) fn poll_setups(&mut self, ctx: &egui::Context) {
        for index in (0..self.waiting_setups.len()).rev() {
            if let Some(success) = self.waiting_setups[index].outcome(ctx, &self.sessions) {
                let pending = self.waiting_setups.remove(index);
                pending.complete(self, ctx, success);
            }
        }
    }

    pub(super) fn pending_setup_panel(&mut self, ctx: &egui::Context) {
        let Some(index) = self
            .waiting_setups
            .iter()
            .position(|s| self.workspace.as_ref() == Some(&s.target.workspace.path))
        else {
            return;
        };
        let mut stop = false;
        egui::TopBottomPanel::top("creation-setup").show(ctx, |ui| {
            ui.horizontal(|ui| {
                crate::motion::spinner(ui);
                ui.label("Waiting for setup");
                stop = ui
                    .button("Keep as draft")
                    .on_hover_text("Keep setup running without sending queued messages.")
                    .clicked();
            });
            let setup = &mut self.waiting_setups[index];
            let path = &setup.target.workspace.path;
            setup.composer.show(ui, path, Some(path), true);
        });
        if stop {
            let mut pending = self.waiting_setups.remove(index);
            pending.composer.keep_draft();
            pending.composer.open(self, ctx, pending.target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tab, creation::tests::fixture};
    use ruca_sessions::chat::Provider;
    use ruca_workspace::lineage::Checkout;
    use std::{fs, io};

    #[test]
    fn waiting_setup_keeps_queued_messages_in_order_or_recovers_the_whole_draft() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let mut app = fixture(temp.path())?;
        let project = app.project.clone().unwrap();
        let ctx = egui::Context::default();
        for case in ["failed", "replaced", "unchanged"] {
            let workspace = app.store.create_worktree(&project, case, None)?;
            let path = workspace.path.clone();
            let checkout = Checkout::read(&project.path, &path)?;
            let mut composer = Composer::new(Provider::Codex, false, "unsent".into());
            composer.queued = vec!["first".into(), "second".into()];
            let (sender, ready) = mpsc::channel();
            let mut pending = Waiting {
                target: Target {
                    project: project.clone(),
                    workspace: workspace.clone(),
                    checkout: Some(checkout),
                    store: app.store.clone(),
                },
                composer,
                ready,
                session: None,
                poll: None,
                last: None,
            };
            assert!(pending.outcome(&ctx, &app.sessions).is_none());
            if case == "replaced" {
                // The Git backpointer, branch, commit and canonical path
                // still agree. Only the physical directory has changed.
                let old = temp.path().join("previous");
                fs::rename(&path, &old)?;
                fs::create_dir(&path)?;
                fs::copy(old.join(".git"), path.join(".git"))?;
                assert!(app.store.workspaces(&project, false)?.contains(&workspace));
            }
            if case == "failed" {
                drop(sender);
                app.waiting_setups.push(pending);
                app.drop_on_new_workspace(&path, true, vec!["notes".into()])?;
                let text = &mut app.waiting_setups[0].composer.text;
                assert_eq!(text, "unsent @notes ");
                *text = "unsent".into();
                app.poll_setups(&ctx);
                assert!(app.waiting_setups.is_empty());
            } else {
                pending.complete(&mut app, &ctx, true);
            }
            let Some(&Tab::Draft(draft)) = app.benches[&path].front() else {
                panic!("missing draft")
            };
            let deadline = Instant::now() + Duration::from_secs(20);
            while app.benches[&path]
                .chat_drafts
                .get(&draft)
                .is_some_and(|c| c.submitting())
            {
                app.finish_chat_drafts(&ctx);
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            if case == "unchanged" {
                let Some(Tab::Conversation(id, _)) = app.benches[&path].front() else {
                    panic!("the queue was not accepted")
                };
                assert_eq!(app.conversations[id].composer(), "unsent");
                let items = app.sessions.chats()?.queue_list(*id)?;
                assert_eq!(
                    items.into_iter().map(|r| r.prompt).collect::<Vec<_>>(),
                    ["first", "second"]
                );
            } else {
                assert_eq!(
                    app.benches[&path].chat_drafts[&draft].composer(),
                    "first\n\nsecond\n\nunsent"
                );
                assert!(app.sessions.chats()?.list()?.is_empty());
            }
            assert!(app.sessions.list()?.is_empty());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_setup_script_gets_the_variables_that_name_its_workspace() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut app = fixture(temp.path())?;
        let project = app.project.clone().unwrap();
        let ctx = egui::Context::default();
        let script =
            r#"printf '<%s>' "$ORCA_ROOT_PATH" "$ORCA_WORKTREE_PATH" "$CONDUCTOR_WORKSPACE_NAME""#;
        // In the terminal of the agent, and in one beside it.
        for (wait, name, terminals) in [(true, "first", 1), (false, "beside", 2)] {
            let workspace = app.store.create_worktree(&project, name, None)?;
            let path = workspace.path.clone();
            let choice = SetupChoice {
                script: script.into(),
                source: "local settings",
                run: true,
                trust: false,
                wait,
                seen: true,
            };
            // This takes the place of the agent.
            let argv = vec!["true".into()];
            let (opening, argv, title) = Opening::prepare(None, Some(&choice), Some("codex"), argv);
            let target = Target {
                project: project.clone(),
                checkout: Some(Checkout::read(&project.path, &path)?),
                workspace,
                store: app.store.clone(),
            };
            opening.launch(&mut app, &ctx, target, argv, title);
            let deadline = Instant::now() + Duration::from_secs(90);
            let ended = loop {
                let mut rows = app.sessions.list()?;
                rows.retain(|row| row.cwd == path && row.state == State::Exited);
                if rows.len() == terminals {
                    break rows;
                }
                assert!(Instant::now() < deadline, "{:?}", app.sessions.list()?);
                std::thread::sleep(Duration::from_millis(20));
            };
            let printed = ended.iter().map(|row| {
                let transcript = app.sessions.open(row.id)?.transcript()?;
                Ok(ruca_sessions::plain_transcript(&transcript))
            });
            let folder = path.file_name().unwrap().to_string_lossy();
            assert_eq!(
                printed.collect::<io::Result<Vec<_>>>()?.concat(),
                format!("<{}><{}><{folder}>", project.path.display(), path.display())
            );
        }
        Ok(())
    }

    #[test]
    fn a_parallel_terminal_and_a_waiting_chat_each_get_a_separate_setup_terminal() {
        let mut choice = SetupChoice {
            script: "echo ready".into(),
            source: "local settings",
            run: true,
            trust: false,
            wait: false,
            seen: false,
        };
        let argv = vec![OsString::from("codex")];
        let (parallel, command, title) =
            Opening::prepare(None, Some(&choice), Some("codex"), argv.clone());
        assert_eq!(command, argv);
        assert!(title.is_none());
        assert_eq!(parallel.setup, Some((choice.script.clone(), false)));
        choice.wait = true;
        let (serial, command, title) =
            Opening::prepare(None, Some(&choice), Some("codex"), argv.clone());
        assert_eq!(command, crate::after_setup(&choice.script, argv));
        assert_eq!(title.as_deref(), Some("codex"));
        assert!(serial.setup.is_none());
        let chat = Composer::new(Provider::Codex, false, String::new());
        let (waiting, command, _) =
            Opening::prepare(Some(chat), Some(&choice), Some("codex"), vec![]);
        assert!(waiting.chat.is_some() && command.is_empty());
        assert_eq!(waiting.setup, Some((choice.script, true)));
    }
}
