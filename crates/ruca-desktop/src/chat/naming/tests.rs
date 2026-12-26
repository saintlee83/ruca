use super::*;

#[test]
fn an_answer_becomes_one_short_visible_line() {
    let name = |answer: &str| name_in(answer);
    for (answer, kept) in [
        ("Fix the login redirect\n", "Fix the login redirect"),
        ("\n# **\"Fix login\"**\nBecause it broke.", "Fix login"),
        ("```\nTitle: `Fix login`\n```", "Fix login"),
        (
            "Fix\u{202E} lo\u{200B}gin\u{7}\tnow\u{2028}next",
            "Fix login now",
        ),
        ("팀 점검", "팀 점검"),
        (
            "Investigate the flaky payment webhook retries in production",
            "Investigate the flaky payment webhook retries",
        ),
    ] {
        assert_eq!(name(answer).as_deref(), Some(kept), "{answer:?}");
    }
    assert_eq!(name(&"가".repeat(60)), Some("가".repeat(48)));
    for empty in ["", " \n ", "\u{200B}\u{202E}", "\"\"", "<think>\nHm"] {
        assert_eq!(name(empty), None, "{empty:?}");
    }
}

#[cfg(unix)]
mod window {
    use super::*;
    use crate::{chat::Pending, tests::window};
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_sessions::chat::Provider;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::Path,
        time::{Duration, Instant},
    };

    type App = Harness<'static, Desktop>;

    /// A window whose only agent is a script. It keeps its arguments and prompt, waits for
    /// `go`, then answers with `answer`, or fails when there is none.
    fn setup(root: &Path) -> io::Result<App> {
        let bin = root.join("bin");
        fs::create_dir(&bin)?;
        let script = bin.join("claude");
        let dir = root.display();
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{dir}/args'\ncat >'{dir}/prompt'\necho run >>'{dir}/runs'\n\
                 while [ ! -e '{dir}/go' ]; do sleep 0.05; done\n\
                 cat '{dir}/answer' || {{ echo 'usage limit reached' >&2; exit 1; }}\n"
            ),
        )?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
        let mut h = window(root)?;
        let app = h.state_mut();
        // A narrow strip would scroll the tab out of a click's reach.
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        app.agents = crate::offered(&app.installed_agents, &app.agent_preferences);
        let agent = app.commit_agent().expect("the script");
        assert_eq!(agent.program, script);
        Ok(h)
    }

    fn turn(h: &App, id: Uuid, prompt: &str) {
        let db = h.state().store.profile_dir().join("sessions/chats.sqlite3");
        rusqlite::Connection::open(db)
            .unwrap()
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created,finished) VALUES(?,?,?,'completed',1,2)",
                rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), prompt],
            )
            .unwrap();
    }

    fn chat(h: &App, prompt: &str) -> io::Result<Uuid> {
        let cwd = h.state().workspace.clone().unwrap();
        let id = h.state().sessions.chats()?.create(&cwd, Provider::Claude)?;
        turn(h, id, prompt);
        Ok(id)
    }

    /// The first message of a new chat tab reaching `id`, typed or from the queue.
    fn send(h: &mut App, id: Uuid, typed: bool) {
        let ctx = h.ctx.clone();
        let cwd = h.state().workspace.clone().unwrap();
        h.state_mut().open_chat_draft(cwd).pending = Some(Pending {
            conversation: None,
            typed: typed.then(String::new),
            reply: None,
            request: Job::start(&ctx, move || Ok(id)),
        });
        until(
            h,
            |app| matches!(app.front_tab(), Some(Tab::Conversation(shown, _)) if *shown == id),
        );
        h.run_steps(3);
    }

    #[track_caller]
    fn until(h: &mut App, done: impl Fn(&Desktop) -> bool) {
        // macOS can take over 20 seconds to check a new script before its first run.
        let deadline = Instant::now() + Duration::from_secs(90);
        while !done(h.state()) {
            assert!(Instant::now() < deadline, "the window never got there");
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn named(h: &App, id: Uuid) -> Option<String> {
        h.state().sessions.chats().unwrap().info(id).unwrap().title
    }

    fn regenerate(h: &mut App) {
        let bench = &h.state().benches[h.state().workspace.as_ref().unwrap()];
        let title = bench.title(bench.front);
        h.get_all_by_label(&title).next().unwrap().click_secondary();
        h.run_steps(3);
        h.get_by_label(REGENERATE).click();
        h.run_steps(2);
    }

    #[test]
    fn a_first_message_is_named_by_an_agent_only_when_asked_for() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = setup(root.path())?;
        fs::write(root.path().join("answer"), "\"Repair the login\"\n")?;
        fs::write(root.path().join("go"), "")?;
        let plain = chat(&h, "please fix the login page")?;
        send(&mut h, plain, true);
        assert!(h.state().chat_naming.0.is_empty());
        assert!(!root.path().join("runs").exists());

        h.state_mut().settings.chat_auto_name = true;
        let id = chat(&h, "please fix the login page")?;
        send(&mut h, id, false);
        until(
            &mut h,
            |app| matches!(app.front_tab(), Some(Tab::Conversation(_, title)) if title == "Repair the login"),
        );
        h.run_steps(3);
        assert!(h.get_all_by_label("Repair the login").count() > 0);
        assert_eq!(named(&h, id).as_deref(), Some("Repair the login"));
        assert_eq!(named(&h, plain), None);
        // The chat itself has no more turns, and the run was given no tools.
        assert_eq!(h.state().sessions.chats()?.history(id, None, 9)?.len(), 1);
        let args = fs::read_to_string(root.path().join("args"))?;
        assert!(args.contains("--no-session-persistence\n--tools\n\n--permission-mode\ndontAsk"));
        assert!(!args.contains("resume"));
        let prompt = fs::read_to_string(root.path().join("prompt"))?;
        assert!(prompt.contains("First request:\nplease fix the login page\n"));

        // Later messages, and older chats, are left alone.
        turn(&h, plain, "and the other page");
        for id in [id, plain] {
            let sessions = h.state().sessions.clone();
            let agent = h.state().commit_agent().unwrap();
            assert_eq!(generate(&sessions, id, true, &agent)?, None);
        }
        assert_eq!(fs::read_to_string(root.path().join("runs"))?, "run\n");
        Ok(())
    }

    #[test]
    fn a_custom_command_names_only_after_a_message_the_user_sends() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = setup(root.path())?;
        fs::write(root.path().join("answer"), "Repair the login")?;
        fs::write(root.path().join("go"), "")?;
        let script = root.path().join("bin/claude");
        let settings = &mut h.state_mut().settings;
        settings.chat_auto_name = true;
        settings.source_control_agent = review::custom_command::CHOICE.into();
        settings.source_control_command = format!("'{}'", script.display());
        // Another program can put a message into the queue, and it goes out by itself.
        let queued = chat(&h, "please fix the login page")?;
        send(&mut h, queued, false);
        assert!(h.state().chat_naming.0.is_empty());
        let id = chat(&h, "please fix the login page")?;
        send(&mut h, id, true);
        until(&mut h, |app| app.chat_naming.0.is_empty());
        assert_eq!(named(&h, id).as_deref(), Some("Repair the login"));
        assert_eq!(named(&h, queued), None);
        assert_eq!(fs::read_to_string(root.path().join("runs"))?, "run\n");
        Ok(())
    }

    #[test]
    fn regenerating_says_why_it_failed_and_keeps_typed_names() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = setup(root.path())?;
        let id = chat(&h, "please fix the login page")?;
        send(&mut h, id, true);
        fs::write(root.path().join("go"), "")?;
        regenerate(&mut h);
        until(&mut h, |app| app.error.is_some());
        let error = h.state_mut().error.take().unwrap();
        assert_eq!(
            error,
            "Couldn't name this chat: claude could not write a name: usage limit reached"
        );
        assert_eq!(named(&h, id), None);

        // A name typed while the agent runs wins over the answer.
        fs::remove_file(root.path().join("go"))?;
        fs::write(root.path().join("answer"), "Repair the login")?;
        regenerate(&mut h);
        until(&mut h, |_| {
            fs::read_to_string(root.path().join("runs")).is_ok_and(|runs| runs.lines().count() == 2)
        });
        let chats = h.state().sessions.chats()?;
        chats.change_title(id, 0, Change::Rename("Mine".into()))?;
        fs::write(root.path().join("go"), "")?;
        until(&mut h, |app| app.error.is_some());
        let error = h.state_mut().error.take().unwrap();
        assert!(error.contains("renamed meanwhile"), "{error}");
        assert_eq!(named(&h, id).as_deref(), Some("Mine"));

        // A typed name is refused before an agent runs, whether it is the chat's or the tab's.
        let ctx = h.ctx.clone();
        h.state_mut().regenerate_chat_name(&ctx, Some(id));
        until(&mut h, |app| app.error.is_some());
        let error = h.state_mut().error.take().unwrap();
        assert!(error.contains("You named this chat"), "{error}");
        chats.change_title(id, 1, Change::Clear)?;
        let cwd = h.state().workspace.clone().unwrap();
        let key = format!("chat:{id}");
        let bench = h.state_mut().benches.get_mut(&cwd).unwrap();
        bench.titles.insert(key, "Tab name".into());
        h.state_mut().regenerate_chat_name(&ctx, Some(id));
        assert!(h.state().chat_naming.0.is_empty());
        assert!(h.state().error.as_ref().unwrap().contains("Change Title"));
        assert_eq!(fs::read_to_string(root.path().join("runs"))?, "run\nrun\n");
        Ok(())
    }

    /// Its text comes from the chat's queue or its first turn, whichever there is.
    #[test]
    fn a_first_message_names_a_workspace_that_got_no_name() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = setup(root.path())?;
        fs::write(root.path().join("answer"), "fix-login")?;
        fs::write(root.path().join("go"), "")?;
        let repo = root.path().join("repo");
        fs::create_dir(&repo)?;
        let own = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-qm", "Initial", "--allow-empty"],
        ] {
            let mut git = std::process::Command::new("git");
            let git = git.current_dir(&repo).args(own).args(args);
            assert!(git.status()?.success());
        }
        let app = h.state_mut();
        let project = app.store.add(&repo)?;
        let tree = app
            .store
            .create_worktree(&project, "workspace-1f3c", None)?;
        let pin = ruca_workspace::lineage::Checkout::read(&project.path, &tree.path)?;
        app.store.remember_made_up_name(&project, &tree, &pin)?;
        app.projects = app.store.list()?;
        app.select_project(Some(project.clone()), Some(tree.path.clone()));
        // Without a limit on what it does, only a message of the user's own runs it.
        let settings = &mut app.settings;
        settings.workspace_auto_name = true;
        settings.source_control_agent = review::custom_command::CHOICE.into();
        settings.source_control_command = format!("'{}'", root.path().join("bin/claude").display());
        let queued = chat(&h, "please fix the login page")?;
        send(&mut h, queued, false);
        let id = h
            .state()
            .sessions
            .chats()?
            .create(&tree.path, Provider::Claude)?;
        h.state()
            .sessions
            .chats()?
            .queue_add(id, "please fix the login page".into())?;
        let ctx = h.ctx.clone();
        let draft = h.state_mut().open_chat_draft(tree.path.clone());
        draft.creation_queue = vec!["please fix the login page".into()];
        draft.pending = Some(Pending {
            conversation: None,
            typed: None,
            reply: None,
            request: Job::start(&ctx, move || Ok(id)),
        });
        until(&mut h, |app| {
            app.metadata
                .get(&tree.path)
                .is_some_and(|m| m.name.as_deref() == Some("Fix login"))
        });
        let row = h.state().workspaces.iter().find(|w| w.path == tree.path);
        assert_eq!(row.unwrap().branch.as_deref(), Some("fix-login"));
        assert_eq!(fs::read_to_string(root.path().join("runs"))?, "run\n");
        Ok(())
    }
}
