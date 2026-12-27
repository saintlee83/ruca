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
        creation::{Target as Creating, Waiting},
        sidebar::Prompt,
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
            Self::drawn(false)
        }

        /// The window, with the cards of the sidebar or without.
        fn drawn(cards: bool) -> io::Result<Self> {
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
                move |ctx, app: &mut Desktop| {
                    if cards {
                        crate::sidebar::drop_tests::cards(ctx, app);
                        app.finish_saves(ctx);
                    }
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
        for (branch, launched) in [
            ("workspace-1", "Fix the login page"),
            ("workspace-2", "/plan the login page"),
            ("workspace-3", "/init"),
        ] {
            let at = f.workspace(branch)?;
            let app = f.h.state_mut();
            // The failed launch supplies an inert record. Never run a real command.
            assert!(app.sessions.start(&at.path, &[], &at.path).is_err());
            let sessions = app.sessions.list()?;
            let inert = sessions.iter().find(|s| s.cwd == at.path).unwrap().id;
            let mut pane = Terminal::attach(app.sessions.open(inert)?)?;
            pane.started_with(&["claude", "--", launched].map(OsString::from));
            let tabs = app.benches.entry(at.path.clone()).or_default();
            tabs.open_terminal_in_group(pane, false);
            if branch == "workspace-1" {
                f.send(&at, "Fix the login page", true)?;
            }
            f.h.run_steps(1);
            f.settled();
            names.push(f.shown(&at).0);
        }
        let name = |name: &str| Some(name.to_owned());
        assert_eq!(names, [name("Fix it"), name("Fix it 2"), None]);
        assert_eq!(f.runs(), 2);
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
    fn a_name_waits_while_a_deletion_shows_the_branch() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write("answer", "fix-it");
        f.write("go", "");
        let at = f.workspace("workspace-1")?;
        let app = f.h.state_mut();
        let project = app.project.clone().unwrap();
        let shown = app.store.preview_removal(&project, &at.path)?;
        app.prompt = Some(Prompt::Delete(shown, None, Box::default()));
        f.send(&at, "Fix the login page", true)?;
        f.until(|f| f.runs() == 1);
        let until = Instant::now() + Duration::from_secs(2);
        f.until(|_| Instant::now() > until);
        let app = f.h.state_mut();
        let now = app.store.preview_removal(&project, &at.path)?;
        assert_eq!(now.workspace.branch.as_deref(), Some("workspace-1"));
        app.prompt = None;
        f.settled();
        assert_eq!(f.shown(&at), (Some("Fix it".into()), "fix-it".into()));
        Ok(())
    }

    #[test]
    fn a_failure_for_a_workspace_that_is_gone_is_not_told() -> io::Result<()> {
        let mut f = Fixture::new()?;
        let at = f.workspace("workspace-1")?;
        f.send(&at, "Fix the login page", true)?;
        f.until(|f| f.runs() == 1);
        let app = f.h.state_mut();
        let project = app.project.clone().unwrap();
        let head = at.head.clone().unwrap();
        app.store
            .remove_linked_worktree(&project, &at.path, &head, 0)?;
        f.write("go", "");
        f.settled();
        f.h.run_steps(2);
        assert!(f.h.query_by_label_contains("Couldn’t name").is_none());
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

    const MARK: &str = "Couldn’t name this workspace";

    /// A workspace whose first prompt got no name, with the mark on its card.
    fn failed(cards: bool) -> io::Result<(Fixture, Workspace)> {
        let mut f = Fixture::drawn(cards)?;
        f.write("go", "");
        let at = f.workspace("workspace-1")?;
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        if cards {
            f.until(|f| f.h.query_by_label(MARK).is_some());
        }
        f.write("answer", "fix-it");
        Ok((f, at))
    }

    fn again(f: &mut Fixture, at: &Workspace) {
        let ctx = f.h.ctx.clone();
        f.h.state_mut().name_again(&ctx, at.path.clone());
        f.settled();
        f.h.run_steps(2);
    }

    fn choose(f: &mut Fixture, item: &str) {
        f.h.get_by_label(MARK).click();
        f.h.run_steps(3);
        f.h.get_by_label(item).click();
        f.h.run_steps(2);
    }

    #[test]
    fn a_card_says_why_it_has_no_name_and_try_again_gives_it_one() -> io::Result<()> {
        use egui_kittest::kittest::NodeT;
        let (mut f, at) = failed(true)?;
        let mark = f.h.get_by_label(MARK);
        let why = mark
            .accesskit_node()
            .data()
            .description()
            .map(str::to_owned);
        let limit = "claude could not write a name: usage limit reached";
        assert_eq!(why.as_deref(), Some(limit));
        // The click is for the mark, not for the card under it.
        mark.click();
        f.h.run_steps(3);
        assert!(f.h.state().next.is_none());
        f.h.get_by_label(limit);
        f.h.get_by_label("Try again").click();
        f.h.run_steps(2);
        f.settled();
        assert_eq!(f.shown(&at), (Some("Fix it".into()), "fix-it".into()));
        f.h.run_steps(2);
        assert!(f.h.query_by_label(MARK).is_none());
        let asked = fs::read_to_string(f.root.path().join("prompt"))?;
        assert!(asked.contains("User request:\nFix the login page\n"));
        Ok(())
    }

    #[test]
    fn dismiss_ends_it_for_good() -> io::Result<()> {
        let (mut f, at) = failed(true)?;
        choose(&mut f, "Dismiss");
        assert!(f.h.query_by_label(MARK).is_none());
        let ctx = f.h.ctx.clone();
        f.until(|f| Target::made_up(&f.h.state().store, &at.path).is_none());
        f.h.state_mut().listings_stale = true;
        f.until(|f| !f.h.state().listings_stale && f.h.state().listings_job.is_none());
        f.h.run_steps(2);
        assert!(f.h.query_by_label(MARK).is_none());
        f.h.state_mut().name_again(&ctx, at.path.clone());
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        assert_eq!((f.runs(), f.shown(&at)), (1, (None, "workspace-1".into())));
        Ok(())
    }

    #[test]
    fn the_mark_shows_only_while_names_are_given_and_none_was_chosen() -> io::Result<()> {
        let (mut f, at) = failed(true)?;
        f.h.state_mut().settings.workspace_auto_name = false;
        f.h.run_steps(2);
        assert!(f.h.query_by_label(MARK).is_none());
        f.h.state_mut().settings.workspace_auto_name = true;
        f.h.run_steps(2);
        f.h.get_by_label(MARK);
        // While it is being named again there is nothing to choose.
        let busy = f.h.state().workspace_naming.busy.clone();
        locked(&busy).insert(at.path.clone());
        f.h.run_steps(2);
        assert!(f.h.query_by_label(MARK).is_none());
        f.h.get_by_label("Naming this workspace…");
        locked(&busy).clear();
        let row = f.h.state_mut().metadata.entry(at.path.clone());
        row.or_default().name = Some("Mine".into());
        f.h.run_steps(2);
        assert!(f.h.query_by_label(MARK).is_none());
        Ok(())
    }

    #[test]
    fn try_again_never_touches_a_name_or_a_branch_of_the_user() -> io::Result<()> {
        let (mut f, at) = failed(false)?;
        let app = f.h.state();
        let project = app.project.clone().unwrap();
        let name = |name: &str| Patch {
            name: Some(name.into()),
            ..Default::default()
        };
        // The window has not read any of it yet.
        app.store.workspace_metadata(&project, &at, name("Mine"))?;
        let kept = "This workspace has a name or a branch of its own now, so it stays as it is.";
        again(&mut f, &at);
        f.h.get_by_label(kept);
        let app = f.h.state();
        assert_eq!(
            app.store.project_metadata(&project)?[&at.path]
                .name
                .as_deref(),
            Some("Mine")
        );
        app.store.workspace_metadata(&project, &at, name(""))?;
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            assert!(
                git.current_dir(&at.path)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["switch", "-qc", "my-own"]);
        again(&mut f, &at);
        let rows = f.h.state().store.workspaces(&project, false)?;
        let row = rows.iter().find(|w| w.path == at.path).unwrap();
        assert_eq!((f.runs(), row.branch.as_deref()), (1, Some("my-own")));
        // Back on its first branch it is one that nobody named.
        git(&["switch", "-q", "workspace-1"]);
        again(&mut f, &at);
        assert_eq!((f.runs(), f.shown(&at).0), (2, Some("Fix it".into())));
        Ok(())
    }

    #[test]
    fn try_again_asks_the_project_s_own_agent() -> io::Result<()> {
        let (mut f, at) = failed(false)?;
        let script = f.root.path().join("bin/claude");
        let app = f.h.state_mut();
        // The general one is not there any more.
        app.agents.clear();
        let own = serde_json::json!({
            "agent": review::custom_command::CHOICE,
            "command": format!("'{}'", script.display()),
        });
        let project = app.project.clone().unwrap().path;
        let project = project.to_string_lossy().into_owned();
        let rules = &mut app.settings.project_rules;
        rules.insert(project, serde_json::from_value(own)?);
        again(&mut f, &at);
        assert_eq!((f.runs(), f.shown(&at).0), (2, Some("Fix it".into())));
        Ok(())
    }

    #[test]
    fn a_secret_that_the_agent_printed_is_neither_told_nor_kept() -> io::Result<()> {
        let mut f = Fixture::new()?;
        f.write(
            "bin/claude",
            "#!/bin/sh\ncat >/dev/null\n\
             echo 'refused by https://me:hunter2@example.test/' >&2\nexit 1\n",
        );
        let at = f.workspace("workspace-1")?;
        f.send(&at, "Fix the login page", true)?;
        f.settled();
        f.h.run_steps(2);
        let refused = "claude could not write a name: refused by";
        f.h.get_by_label_contains(&format!("Couldn’t name workspace-1: {refused}"));
        assert!(f.h.query_by_label_contains("hunter2").is_none());
        let app = f.h.state();
        let project = app.project.clone().unwrap();
        let rows = app.store.workspaces(&project, false)?;
        let mut details = app.store.workspace_details(&project, &rows)?;
        let kept = details.remove(&at.path).unwrap().unnamed.unwrap();
        assert!(kept.starts_with(refused) && !kept.contains("hunter2"));
        Ok(())
    }

    #[test]
    fn after_a_restart_the_first_message_of_its_chats_is_used() -> io::Result<()> {
        let (mut f, at) = failed(false)?;
        // A second chat, which has not said what it is about.
        f.send(&at, "hi", true)?;
        f.settled();
        locked(&f.h.state().workspace_naming.told).clear();
        again(&mut f, &at);
        assert_eq!((f.runs(), f.shown(&at).0), (2, Some("Fix it".into())));
        let asked = fs::read_to_string(f.root.path().join("prompt"))?;
        assert!(asked.contains("User request:\nFix the login page\n"));

        // One that worked in a terminal only has nothing to go by.
        let other = f.workspace("workspace-2")?;
        again(&mut f, &other);
        f.h.get_by_label_contains("Couldn’t name workspace-2: Ruca does not have its first prompt");
        assert_eq!((f.runs(), f.shown(&other).0), (2, None));
        Ok(())
    }

    #[test]
    fn a_workspace_that_waits_for_its_setup_is_not_renamed_on_try_again_either() -> io::Result<()> {
        let (mut f, at) = failed(false)?;
        let app = f.h.state_mut();
        let target = Creating {
            store: app.store.clone(),
            project: app.project.clone().unwrap(),
            workspace: at.clone(),
            checkout: None,
        };
        app.waiting_setups.push(Waiting::never_ready(target));
        again(&mut f, &at);
        f.h.get_by_label("This workspace is still being set up. Try again then.");
        assert_eq!((f.runs(), f.shown(&at).0), (1, None));
        Ok(())
    }
}
