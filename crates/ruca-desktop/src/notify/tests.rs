//! Use an isolated WAL and real notification polls. No providers are run.
use crate::{Desktop, Store, egui};
use ruca_sessions::{Uuid, chat::Provider};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    time::{Duration, Instant},
};

fn poll(app: &mut Desktop, ctx: &egui::Context) {
    let past = Instant::now() - Duration::from_secs(5);
    app.polled_at = past;
    app.chat_watch.0 = Some(past);
    app.poll_sessions(ctx);
}

#[test]
fn the_first_poll_includes_completions_during_window_setup() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let mut app = Desktop::new(Store::new(profile.clone()))?;
    app.settings.notifications = false;
    let chat = app
        .sessions
        .chats()?
        .create(temp.path(), Provider::Claude)?;
    let finished = app.chat_watch.1 + 1;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created,finished)
         VALUES(?,?,'completed','at startup',1,?)",
        rusqlite::params![chat.to_string(), Uuid::new_v4().to_string(), finished],
    )
    .unwrap();
    assert!(app.chat_watch.0.is_none());
    app.polled_at = Instant::now() - Duration::from_secs(5);
    app.poll_sessions(&egui::Context::default());
    assert_eq!(app.chat_watch.1, finished);
    Ok(())
}

#[test]
fn quiet_notification_checks_keep_one_wal_index_and_see_new_turns() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("profile");
    let mut app = Desktop::new(Store::new(profile.clone()))?;
    app.settings.notifications = false;
    let ctx = egui::Context::default();
    let opened = app.chat_watch.1;
    let dir = profile.join("sessions");
    let chat = app.sessions.chats()?.create(tmp.path(), Provider::Claude)?;
    poll(&mut app, &ctx);
    let index = dir.join("chats.sqlite3-shm");
    assert!(
        index.is_file(),
        "the last connection tore down the WAL index after a quiet check"
    );
    let initial = fs::metadata(&index)?;
    for _ in 0..12 {
        poll(&mut app, &ctx);
        assert_eq!(fs::metadata(&index)?.ino(), initial.ino());
    }
    assert_eq!(app.chat_watch.1, opened);
    {
        let writer = rusqlite::Connection::open(dir.join("chats.sqlite3")).unwrap();
        writer
            .execute(
                "INSERT INTO turns(chat,session,state,prompt,created,finished)
                 VALUES(?,?,'completed','local',5,?)",
                rusqlite::params![chat.to_string(), Uuid::new_v4().to_string(), opened + 1],
            )
            .unwrap();
        let busy: i64 = writer
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy, 0, "the idle observer must not pin a read transaction");
    }
    poll(&mut app, &ctx);
    assert_eq!(app.chat_watch.1, opened + 1);
    poll(&mut app, &ctx);
    assert_eq!(app.chat_watch.1, opened + 1);
    Ok(())
}

/// A stand-in for `notify-send` that notes its arguments, one call per line, then runs `then`.
fn tool(dir: &std::path::Path, then: &str) -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let tool = dir.join("notify-send");
    let calls = dir.join("calls");
    fs::write(
        &tool,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n{then}\n", calls.display()),
    )?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
    Ok(tool)
}

#[test]
fn only_a_click_is_followed_and_an_old_tool_still_shows_the_notification() -> io::Result<()> {
    let texts = ["--title".to_owned(), "body".to_owned()];
    let sent = |then: &str| -> io::Result<(bool, String)> {
        let dir = tempfile::tempdir()?;
        let clicked = super::notify_send(tool(dir.path(), then)?.as_os_str(), &texts, true);
        Ok((clicked, fs::read_to_string(dir.path().join("calls"))?))
    };
    let plain = "--app-name=Ruca --hint=boolean:suppress-sound:true -- --title body\n";
    let waiting = "--app-name=Ruca --action=default=Open --wait \
                   --hint=boolean:suppress-sound:true -- --title body\n";
    assert_eq!(sent("echo default")?, (true, waiting.to_owned()));
    assert_eq!(sent("")?, (false, waiting.to_owned()), "closed");
    let old = "case \"$*\" in *--action*) exit 1;; esac";
    assert_eq!(sent(old)?, (false, format!("{waiting}{plain}")));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn an_unbundled_run_leaves_the_notification_center_alone_and_unknown_clicks_have_no_target() {
    use super::mac;
    use crate::activity::ThreadKey;
    assert!(!mac::bundled());
    let ctx = egui::Context::default();
    assert!(!super::refused(&ctx));
    let mut settings = crate::state::Settings::default();
    super::introduce(&ctx, &mut settings);
    assert!(!settings.notify_introduced);

    let target = ("/work".into(), ThreadKey::Chat(Uuid::new_v4()));
    mac::remember("known", target.clone());
    assert_eq!(mac::target("/work"), None);
    assert_eq!(mac::target("known"), Some(target));
}

#[test]
fn a_click_opens_the_exact_chat_else_its_workspace_else_nothing() -> io::Result<()> {
    use crate::{Page, activity::ThreadKey, tabs::Tab};
    use egui_kittest::kittest::Queryable;
    let temp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(temp.path())?;
    let store = Store::new(root.join("state"));
    for name in ["alpha", "beta", "loose"] {
        fs::create_dir(root.join(name))?;
    }
    for name in ["alpha", "beta"] {
        store.add(&root.join(name))?;
    }
    let app = Desktop::new(store)?;
    let here = app.workspace.clone().unwrap();
    let there = root.join(if here.ends_with("alpha") {
        "beta"
    } else {
        "alpha"
    });
    let chats = app.sessions.chats()?;
    let chat = chats.create(&there, Provider::Claude)?;
    let other = chats.create(&there, Provider::Claude)?;
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    // The other project's list is read off the UI thread.
    let until = Instant::now() + Duration::from_secs(60);
    while h.state().listed_owner(&there).is_none() && Instant::now() < until {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }

    // Neither a workspace that is gone nor a folder that is no workspace is opened, and the
    // window the click brought forward is told so.
    for gone in ["deleted", "loose"] {
        let app = h.state_mut();
        app.page = Page::Settings;
        assert!(!app.open_notified((root.join(gone), ThreadKey::Chat(chat))));
        h.run_steps(2);
        assert_eq!(h.state().workspace.as_ref(), Some(&here), "{gone}");
        assert!(h.state().page == Page::Settings && h.state().error.is_none());
    }

    // The pane is gone: its workspace still comes to the front.
    h.state_mut()
        .open_notified((there.clone(), ThreadKey::Terminal(Uuid::new_v4())));
    h.run_steps(2);
    assert_eq!(h.state().workspace.as_ref(), Some(&there));
    assert_eq!(h.state().page, Page::Workbench);

    // The chat is behind another tab of a workspace that is not in front.
    let app = h.state_mut();
    let tabs = app.benches.get_mut(&there).unwrap();
    tabs.reveal(Tab::Conversation(chat, "Chat".into()));
    tabs.reveal(Tab::Conversation(other, "Other".into()));
    app.next = Some(crate::Navigation::Activity(here.clone(), None));
    h.run_steps(2);
    assert_eq!(h.state().workspace.as_ref(), Some(&here));
    let shown = |h: &egui_kittest::Harness<'_, Desktop>, chat| {
        let front = h.state().benches[&there].front();
        matches!(front, Some(Tab::Conversation(id, _)) if *id == chat)
    };
    assert!(shown(&h, other));
    h.state_mut()
        .open_notified((there.clone(), ThreadKey::Chat(chat)));
    h.run_steps(2);
    assert_eq!(h.state().workspace.as_ref(), Some(&there));
    assert!(shown(&h, chat));

    // The user reads back in it. New output leaves the place alone, a click goes to it.
    let db = root.join("state/sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(db).unwrap();
    let add = |number: u32| {
        let turn = rusqlite::params![
            chat.to_string(),
            Uuid::new_v4().to_string(),
            format!("question {number}"),
            format!("answer {number}"),
        ];
        db.execute("INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,?,'completed',1)", turn)
            .unwrap();
    };
    (1..=20).for_each(add);
    let wait = |h: &mut egui_kittest::Harness<'_, Desktop>, label: &str| {
        let until = Instant::now() + Duration::from_secs(60);
        while h.query_by_label(label).is_none() {
            assert!(Instant::now() < until, "{label} is not shown");
            h.run_steps(2);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&mut h, "answer 20");
    h.input_mut().events.extend([
        egui::Event::PointerMoved(egui::pos2(640., 300.)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 400.),
            modifiers: Default::default(),
        },
    ]);
    h.run_steps(20);
    h.get_by_label("Jump to latest");
    add(21);
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(50));
    }
    h.get_by_label("Jump to latest");
    h.state_mut()
        .open_notified((there.clone(), ThreadKey::Chat(chat)));
    h.run_steps(4);
    wait(&mut h, "answer 21");
    assert!(h.query_by_label("Jump to latest").is_none());
    Ok(())
}

#[test]
fn a_chat_that_asks_goes_by_agent_needs_input() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let mut app = Desktop::new(Store::new(profile.clone()))?;
    app.settings.notify_complete = false;
    let chat = app
        .sessions
        .chats()?
        .create(temp.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    let told = |app: &mut Desktop| {
        db.execute(
            "INSERT INTO chat_asks(item,chat,session,created,label,state)
             VALUES(?,?,'s',1,'Bash','pending')",
            [Uuid::new_v4().to_string(), chat.to_string()],
        )
        .unwrap();
        let input = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let out = egui::Context::default().run(input, |ctx| poll(app, ctx));
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::RequestUserAttention(_)))
    };
    assert!(!told(&mut app), "it waited before the window opened");
    assert!(told(&mut app));
    app.settings.notify_complete = true;
    app.settings.notify_needs_input = false;
    assert!(!told(&mut app));
    Ok(())
}
