use super::*;
use crate::{
    Form,
    creation::tests::{fixture, preview},
};
use egui_kittest::kittest::Queryable;

#[test]
fn only_a_dialog_that_names_nothing_makes_a_name_up_and_only_while_it_is_on() -> io::Result<()> {
    for (name, branch, prefix, made_up) in [
        ("", "", "", true),
        (" ", "me/", "me/", true),
        ("", " me/ ", "me/", true),
        ("Fix login", "me/", "me/", false),
        ("...", "", "", false),
        ("", "me/fix", "me/", false),
        ("", "workspace-1f3c", "", false),
    ] {
        assert_eq!(unnamed(name, branch, prefix), made_up, "{name:?} {branch}");
    }
    let temp = tempfile::tempdir()?;
    let mut h = preview(fixture(temp.path())?);
    let mut create = |on: bool, typed: &str| {
        let app = h.state_mut();
        app.settings.workspace_auto_name = on;
        let before: HashSet<_> = app.workspaces.iter().map(|w| w.path.clone()).collect();
        app.open_worktree_form();
        let Some(Form::Worktree { branch, path, .. }) = &mut app.form else {
            panic!("missing form")
        };
        *branch = typed.into();
        // Two made in one second would have one name.
        *path = temp
            .path()
            .join(format!("at-{}", before.len()))
            .display()
            .to_string();
        if !on {
            std::thread::sleep(Duration::from_millis(1100));
        }
        h.run_steps(3);
        h.get_by_label("Create").click();
        h.run_steps(3);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let until = Instant::now() + Duration::from_secs(60);
        while app.creation.is_some() {
            app.finish_creation(&ctx);
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.creation_error, None);
        app.next = None;
        let made = app.workspaces.iter().find(|w| !before.contains(&w.path));
        Target::made_up(&app.store, &made.unwrap().path).is_some()
    };
    assert!(create(true, ""));
    assert!(!create(true, "workspace-0"));
    assert!(!create(false, ""));
    Ok(())
}

#[cfg(unix)]
mod window {
    use super::*;
    use crate::{
        SetupChoice,
        creation::{Opening, Target as Creating, Waiting},
        terminal::Terminal,
    };
    use egui_kittest::Harness;
    use ruca_sessions::chat::Provider;
    use ruca_workspace::{
        Workspace,
        lineage::{Checkout, CreationSource},
        workspace_meta::Patch,
    };
    use std::{ffi::OsString, fs, os::unix::fs::PermissionsExt};

    /// A window on a repository. Its only agent is a script, which keeps its prompt, waits for
    /// `go` and then answers with `answer`, or fails when there is none.
    struct Fixture {
        root: tempfile::TempDir,
        h: Harness<'static, Desktop>,
    }

    impl Fixture {
        fn new() -> io::Result<Self> {
            let root = tempfile::tempdir()?;
            let bin = root.path().join("bin");
            fs::create_dir(&bin)?;
            let script = bin.join("claude");
            let dir = root.path().display();
            fs::write(
                &script,
                format!(
                    "#!/bin/sh\ncat >'{dir}/prompt'\necho run >>'{dir}/runs'\n\
                     while [ ! -e '{dir}/go' ]; do sleep 0.05; done\n\
                     cat '{dir}/answer' || {{ echo 'usage limit reached' >&2; exit 1; }}\n"
                ),
            )?;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
            let mut app = fixture(root.path())?;
            app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
            app.agents = crate::offered(&app.installed_agents, &app.agent_preferences);
            app.settings.workspace_auto_name = true;
            let h = Harness::builder().build_state(
                |ctx, app: &mut Desktop| {
                    app.name_workspaces(ctx, &[]);
                    app.load_listings(ctx);
                    toast::show(ctx, &mut None, false);
                },
                app,
            );
            crate::configure_style(&h.ctx);
            Ok(Self { root, h })
        }

        /// A workspace the dialog made up a name for.
        fn workspace(&mut self, branch: &str) -> io::Result<Workspace> {
            let app = self.h.state_mut();
            let project = app.project.clone().unwrap();
            let tree = app.store.create_worktree(&project, branch, None)?;
            let pin = Checkout::read(&project.path, &tree.path)?;
            app.store.remember_made_up_name(&project, &tree, &pin)?;
            let from = CreationSource::Desktop;
            app.store
                .record_workspace_creation(&project, &tree, &pin, from)?;
            app.workspaces.push(tree.clone());
            Ok(tree)
        }

        /// A chat in the workspace whose last message, sent by the user or not, is `prompt`.
        fn send(&mut self, at: &Workspace, prompt: &str, own: bool) -> io::Result<Uuid> {
            let app = self.h.state();
            let id = app.sessions.chats()?.create(&at.path, Provider::Claude)?;
            self.send_in(id, prompt, own);
            Ok(id)
        }

        fn send_in(&mut self, id: Uuid, prompt: &str, own: bool) {
            let app = self.h.state();
            let db = app.store.profile_dir().join("sessions/chats.sqlite3");
            rusqlite::Connection::open(db)
                .unwrap()
                .execute(
                    "INSERT INTO turns(chat,session,prompt,state,created,finished) VALUES(?,?,?,'completed',1,2)",
                    rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), prompt],
                )
                .unwrap();
            let ctx = self.h.ctx.clone();
            self.h.state_mut().name_workspaces(&ctx, &[(id, own)]);
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.root.path().join(name), text).unwrap();
        }

        fn runs(&self) -> usize {
            let runs = fs::read_to_string(self.root.path().join("runs"));
            runs.map_or(0, |runs| runs.lines().count())
        }

        #[track_caller]
        fn until(&mut self, done: impl Fn(&Self) -> bool) {
            // macOS can take over 20 seconds to check a new script before its first run.
            let until = Instant::now() + Duration::from_secs(90);
            while !done(self) {
                assert!(Instant::now() < until, "the window never got there");
                self.h.run_steps(1);
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn settled(&mut self) {
            self.until(|f| f.h.state().workspace_naming.jobs.is_empty());
        }

        /// The name shown for the workspace and its branch, as the sidebar has them.
        fn shown(&self, at: &Workspace) -> (Option<String>, String) {
            let app = self.h.state();
            let name = app.metadata.get(&at.path).and_then(|m| m.name.clone());
            let row = app.workspaces.iter().find(|w| w.path == at.path).unwrap();
            (name, row.branch.clone().unwrap())
        }
    }

    #[test]
    fn the_first_message_that_tells_the_work_names_the_workspace_once() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("answer", "`fix-login-redirect`\n");
        f.write("go", "");
        let at = f.workspace("workspace-1f3c")?;
        let id = f.send(&at, "hi", true)?;
        f.settled();
        assert_eq!(f.runs(), 0);
        f.send_in(id, "로그인 페이지를 고쳐줘\nplease", true);
        f.settled();
        let name = Some("Fix login redirect".to_owned());
        assert_eq!(f.shown(&at), (name.clone(), "fix-login-redirect".into()));
        assert!(at.path.ends_with("workspace-1f3c") && at.path.exists());
        let asked = fs::read_to_string(f.root.path().join("prompt"))?;
        assert!(asked.contains("User request:\n로그인 페이지를 고쳐줘 please\n"));
        // The list is read again, and says the same.
        f.until(|f| {
            let app = f.h.state();
            !app.listings_stale && app.listings_job.is_none() && !app.listings.is_empty()
        });
        let rows = f.h.state().listings.values().flat_map(|l| &l.workspaces);
        assert_eq!(
            rows.filter(|w| w.branch.as_deref() == Some("fix-login-redirect"))
                .count(),
            1
        );
        // Nothing is asked for it any more, nor for the repository's own checkout.
        f.send(&at, "Now write the docs", true)?;
        let main = f.h.state().workspaces.iter().find(|w| w.is_main).cloned();
        f.send(&main.unwrap(), "Fix the login page", true)?;
        f.settled();
        assert_eq!((f.runs(), f.shown(&at).0), (1, name));
        Ok(())
    }

    #[test]
    fn prompts_in_terminals_name_too_and_two_at_once_cost_one_request() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("answer", "fix-it");
        f.write("go", "");
        let mut names = Vec::new();
        for (branch, launched, typed) in [
            ("workspace-1", "Fix the login page", ""),
            ("workspace-2", "", "Fix the login page\r"),
            ("workspace-3", "", "/init\r"),
            // Its setup script runs before the agent.
            ("workspace-4", "Behind a setup", ""),
            ("workspace-5", "Fix the login page", ""),
        ] {
            let at = f.workspace(branch)?;
            let ctx = f.h.ctx.clone();
            let app = f.h.state_mut();
            // The failed launch supplies an inert record. Never run a real command.
            assert!(app.sessions.start(&at.path, &[], &at.path).is_err());
            let sessions = app.sessions.list()?;
            let inert = sessions.iter().find(|s| s.cwd == at.path).unwrap().id;
            let words = if launched.is_empty() { 1 } else { 3 };
            let argv = &["claude", "--", launched].map(OsString::from)[..words];
            if branch == "workspace-4" {
                let setup = SetupChoice {
                    script: "./setup".into(),
                    source: "local settings",
                    run: true,
                    trust: false,
                    wait: true,
                    seen: false,
                };
                let (opening, argv, title) =
                    Opening::prepare(None, Some(&setup), Some("claude"), argv.to_vec());
                let target = Creating {
                    store: app.store.clone(),
                    project: app.project.clone().unwrap(),
                    workspace: at.clone(),
                    checkout: None,
                };
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), inert));
                opening.launch(app, &ctx, target, argv, title);
            } else {
                let mut pane = Terminal::attach(app.sessions.open(inert)?)?;
                pane.started_with(argv);
                pane.note_input(typed.as_bytes());
                let tabs = app.benches.entry(at.path.clone()).or_default();
                tabs.open_terminal_in_group(pane, false);
            }
            if branch == "workspace-1" {
                f.send(&at, "Fix the login page", true)?;
            }
            f.h.run_steps(1);
            f.settled();
            names.push(f.shown(&at).0);
        }
        let name = |name: &str| Some(name.to_owned());
        assert_eq!(
            names,
            [
                name("Fix it"),
                name("Fix it 2"),
                None,
                name("Fix it 3"),
                name("Fix it 4"),
            ]
        );
        assert_eq!(f.runs(), 4);
        Ok(())
    }

    #[test]
    fn a_custom_command_runs_only_for_a_prompt_of_the_user_s_own() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("answer", "fix-it");
        f.write("go", "");
        let script = f.root.path().join("bin/claude");
        let settings = &mut f.h.state_mut().settings;
        settings.source_control_agent = review::custom_command::CHOICE.into();
        settings.source_control_command = format!("'{}'", script.display());
        let at = f.workspace("workspace-1")?;
        // From the queue, where a paired device can put it too.
        f.send(&at, "Fix the login page", false)?;
        // From `ruca terminal send`.
        let app = f.h.state_mut();
        assert!(app.sessions.start(&at.path, &[], &at.path).is_err());
        let inert = app.sessions.list()?.remove(0).id;
        let mut pane = Terminal::attach(app.sessions.open(inert)?)?;
        pane.started_with(&["claude".into()]);
        let _ = pane.type_from_cli("Fix the login page", true, false);
        let tabs = app.benches.entry(at.path.clone()).or_default();
        tabs.open_terminal_in_group(pane, false);
        f.h.run_steps(2);
        f.settled();
        assert_eq!((f.runs(), f.shown(&at).0), (0, None));
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        assert_eq!((f.runs(), f.shown(&at).1), (1, "fix-it".into()));
        Ok(())
    }

    #[test]
    fn a_failure_is_told_and_the_next_first_prompt_tries_again() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("go", "");
        let at = f.workspace("workspace-1")?;
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        f.h.run_steps(2);
        f.h.get_by_label(
            "Couldn’t name workspace-1: claude could not write a name: usage limit reached",
        );
        f.write("answer", "I am sorry, I cannot help with that.");
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        f.h.run_steps(2);
        f.h.get_by_label("Couldn’t name workspace-1: The agent’s answer has no name in it");
        assert_eq!(f.shown(&at), (None, "workspace-1".into()));
        let agents = std::mem::take(&mut f.h.state_mut().agents);
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        f.h.run_steps(2);
        f.h.get_by_label("Couldn’t name workspace-1: Install Claude or Codex, or choose the Source Control agent in Settings.");
        assert_eq!(f.runs(), 2);
        f.h.state_mut().agents = agents;
        f.write("answer", "fix-it");
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        assert_eq!(f.shown(&at), (Some("Fix it".into()), "fix-it".into()));
        Ok(())
    }

    #[test]
    fn a_name_typed_while_the_agent_wrote_stays() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("answer", "fix-it");
        let at = f.workspace("workspace-1")?;
        f.send(&at, "Fix the login page", true)?;
        f.until(|f| f.runs() == 1);
        let app = f.h.state_mut();
        let project = app.project.clone().unwrap();
        let mine = Patch {
            name: Some("Mine".into()),
            ..Default::default()
        };
        app.store.workspace_metadata(&project, &at, mine)?;
        app.reload_metadata(&project);
        f.write("go", "");
        f.settled();
        assert_eq!(f.shown(&at), (Some("Mine".into()), "workspace-1".into()));
        Ok(())
    }

    #[test]
    fn turning_it_off_ends_the_agent_and_asks_none_again() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("answer", "fix-it");
        let at = f.workspace("workspace-1")?;
        f.send(&at, "Fix the login page", true)?;
        f.until(|f| f.runs() == 1);
        f.h.state_mut().settings.workspace_auto_name = false;
        // It still waits for `go`.
        f.settled();
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        assert_eq!((f.runs(), f.shown(&at).0), (1, None));
        Ok(())
    }

    /// They are not sent once the checkout is another than the one that was made.
    #[test]
    fn no_other_prompt_renames_a_workspace_whose_messages_wait_for_its_setup() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("answer", "fix-it");
        f.write("go", "");
        let at = f.workspace("workspace-1")?;
        let app = f.h.state_mut();
        let target = Creating {
            store: app.store.clone(),
            project: app.project.clone().unwrap(),
            workspace: at.clone(),
            checkout: None,
        };
        app.waiting_setups.push(Waiting::never_ready(target));
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        assert_eq!((f.runs(), f.shown(&at).0), (0, None));
        Ok(())
    }

    #[test]
    fn a_closing_window_ends_the_agent_and_leaves_the_workspace_for_another_time() -> io::Result<()>
    {
        let mut f = Fixture::new()?;
        let at = f.workspace("workspace-1")?;
        f.send(&at, "Fix the login page", true)?;
        f.until(|f| f.runs() == 1);
        let app = f.h.state_mut();
        app.agent_runs.finish();
        app.workspace_naming.finish();
        assert!(Target::made_up(&app.store, &at.path).is_some());
        f.settled();
        Ok(())
    }
}
