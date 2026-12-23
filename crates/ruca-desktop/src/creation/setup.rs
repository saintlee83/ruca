//! Parallel setup uses a separate terminal. A chat that waits for setup
//! stays in memory until that exact terminal exits successfully.
use super::{Composer, Desktop, Target, egui, job::Job, toast};
use crate::{SetupChoice, chat, state::Settings};
use ruca_sessions::{State, Uuid};
use std::{
    ffi::OsString,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Opening {
    pub chat: Option<Composer>,
    setup: Option<(String, bool)>,
}

impl Opening {
    pub(crate) fn prepare(
        chat: Option<Composer>,
        setup: Option<&SetupChoice>,
        agent: Option<&str>,
        mut argv: Vec<OsString>,
    ) -> (Self, Vec<OsString>, Option<String>) {
        let mut opening = Self { chat, setup: None };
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
        self,
        app: &mut Desktop,
        ctx: &egui::Context,
        target: Target,
        argv: Vec<OsString>,
        title: Option<String>,
    ) {
        if let Some((script, wait)) = self.setup {
            let ready = app.start_setup_terminal(ctx, target.workspace.path.clone(), script);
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
            app.start_terminal(ctx, target.workspace.path, argv, None);
            if let Some(launch) = app.session_starts.get_mut(before) {
                launch.title = title;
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
                ui.spinner();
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

    #[test]
    fn a_parallel_terminal_and_a_waiting_chat_each_get_a_separate_setup_terminal() {
        let mut choice = SetupChoice {
            script: "echo ready".into(),
            source: "local settings",
            run: true,
            trust: false,
            wait: false,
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
