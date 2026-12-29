//! No agent runs: the terminals are records of sessions, and what an agent says stands in their
//! output as Codex prints it.
use super::*;
use crate::{job::calm::settle, tabs::Tab, terminal_owners::tests::Running};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use rusqlite::{Connection, params};
use std::{fs, io};

type Window = Harness<'static, Desktop>;

/// A window over the folders `alpha`, which is open, `beta` and `gamma`, before its first frame.
fn app(root: &Path) -> io::Result<(Desktop, [PathBuf; 3])> {
    let root = ruca_workspace::canonical_path(root)?;
    let store = ruca_workspace::Store::new(root.join("state"));
    let folders = ["alpha", "beta", "gamma"].map(|name| root.join(name));
    for folder in &folders {
        fs::create_dir_all(folder)?;
        store.add(folder)?;
    }
    crate::tests::save_tool_tabs(&store)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = true;
    assert_eq!(app.workspace.as_ref(), Some(&folders[0]));
    Ok((app, folders))
}

fn draw(app: Desktop, focused: bool) -> Window {
    crate::notify::SENT.take();
    let mut h = Harness::builder()
        .with_size(crate::egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    // The first frames are drawn before this can be said.
    h.input_mut().focused = focused;
    h.state_mut().unopened.on = true;
    look(&mut h);
    h
}

/// The worker's next look, without the wait before it.
fn look(h: &mut Window) {
    h.run_steps(1);
    settle(h);
    h.state_mut().unopened.began = None;
    h.run_steps(1);
    settle(h);
}

fn sent() -> Vec<String> {
    crate::notify::SENT.take()
}

fn codex(app: &Desktop, folder: &Path, says: &str) -> io::Result<Running> {
    let running = Running::start(app, folder)?;
    let title = "UPDATE session SET title='codex'";
    running.db.execute(title, []).unwrap();
    print(&running, &format!("\x1b]0;Fix the build\x07{}", said(says)));
    Ok(running)
}

fn said(state: &str) -> String {
    format!("\x1b]7501;state={state}:app=codex\x07")
}

/// As the session's worker publishes it.
fn print(running: &Running, text: &str) {
    let add = "INSERT INTO output SELECT coalesce(max(end),0)+?1,?2 FROM output";
    let row = params![text.len(), text.as_bytes()];
    running.db.execute(add, row).unwrap();
    let publish = "UPDATE session SET revision=revision+1,position=(SELECT max(end) FROM output)";
    running.db.execute(publish, []).unwrap();
}

fn chats_db(app: &Desktop) -> Connection {
    Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap()
}

/// A chat with a turn that runs. Sent in an hour, its missing worker may still come.
fn busy(app: &Desktop, folder: &Path, prompt: &str) -> io::Result<Uuid> {
    let id = app.sessions.chats()?.create(folder, Provider::Claude)?;
    let turn = "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running',?,?)";
    let sent = crate::sidebar::now_ms() + 3_600_000;
    let session = Uuid::new_v4().to_string();
    chats_db(app)
        .execute(turn, params![id.to_string(), session, prompt, sent])
        .unwrap();
    Ok(id)
}

fn ask(app: &Desktop, chat: Uuid, at: u64) {
    chats_db(app)
        .execute(
            "INSERT INTO chat_asks(item,chat,session,created,label,state)
             SELECT ?1,chat,session,?2,'Run it?','pending' FROM turns WHERE chat=?3",
            params![Uuid::new_v4().to_string(), at, chat.to_string()],
        )
        .unwrap();
}

fn now() -> u64 {
    crate::sidebar::now_ms()
}

/// What Activity lists: the workspace's name, the title and the state of each, by title.
fn listed(app: &Desktop) -> Vec<(String, String, &'static str)> {
    let mut rows: Vec<_> = (app.threads().into_iter())
        .map(|row| {
            let place = row.workspace.file_name().unwrap().to_str().unwrap();
            (place.to_owned(), row.title, row.status)
        })
        .collect();
    rows.sort_by(|a, b| a.1.cmp(&b.1));
    rows
}

fn row(place: &str, title: &str, status: &'static str) -> (String, String, &'static str) {
    (place.into(), title.into(), status)
}

fn title(app: &Desktop) -> Option<String> {
    let ctx = Context::default();
    let out = ctx.run(Default::default(), |ctx| app.sync_window_title(ctx));
    let sent = &out.viewport_output[&crate::egui::ViewportId::ROOT].commands;
    sent.iter().find_map(|command| match command {
        crate::egui::ViewportCommand::Title(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn a_start_shows_who_works_and_who_waits_where_no_tab_is_open() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (app, [alpha, beta, gamma]) = app(temp.path())?;
    let waits = codex(&app, &beta, "blocked")?;
    let asks = busy(&app, &alpha, "Tidy the notes")?;
    ask(&app, asks, now());
    let works = busy(&app, &gamma, "Write the tests")?;
    let mut h = draw(app, false);
    let all = [
        row("beta", "Fix the build", ASKS),
        row("alpha", "Tidy the notes", ASKS),
        row("gamma", "Write the tests", "Working"),
    ];
    assert_eq!(listed(h.state()), all);
    assert_eq!(h.state().unread_threads(), 2);
    assert_eq!(title(h.state()).as_deref(), Some("● Ruca"));
    let marks = |h: &Window, path: &Path| h.state().session_marks(path);
    assert_eq!(marks(&h, &beta), (false, true));
    assert_eq!(marks(&h, &alpha), (true, true));
    assert_eq!(marks(&h, &gamma), (true, false));
    assert!(h.state().has_sessions(&beta) && !h.state().has_sessions(&gamma));
    // Read, not built.
    let app = h.state();
    assert_eq!(app.benches.keys().collect::<Vec<_>>(), [&alpha]);
    assert_eq!(sent(), ["2 agents wait for you."]);
    look(&mut h);
    assert!(sent().is_empty(), "it is told once");

    // The card has the row, and a click opens the terminal behind it.
    h.get_by_label("Fix the build").click();
    settle(&mut h);
    h.state_mut().fill_all_now();
    look(&mut h);
    let app = h.state();
    assert_eq!(app.workspace.as_ref(), Some(&beta));
    assert!(app.shows_terminal(&beta, waits.id));
    assert_eq!(listed(app), all);
    let agents = |app: &Desktop, path: &Path| app.open_agents(path).count();
    assert_eq!(agents(app, &beta), 1);
    let one =
        matches!(app.front_tab(), Some(Tab::Terminal(split)) if split.focused().id() == waits.id);
    assert!(one);

    // And the row of a chat gives it its tab again.
    let app = h.state_mut();
    app.open_thread(gamma.clone(), ThreadKey::Chat(works));
    settle(&mut h);
    look(&mut h);
    let app = h.state();
    assert_eq!(app.workspace.as_ref(), Some(&gamma));
    assert!(matches!(app.front_tab(), Some(Tab::Conversation(id, _)) if *id == works));
    assert_eq!(agents(app, &gamma), 1);
    let rows = listed(app).into_iter().filter(|row| row.0 == "gamma");
    assert_eq!(rows.count(), 1);
    assert!(sent().is_empty(), "nor when its workspace opens");
    Ok(())
}

#[test]
fn what_ended_sleeps_or_is_not_listed_is_not_marked() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, [_, beta, gamma]) = app(temp.path())?;
    let terminal = codex(&app, &beta, "working")?;
    let chat = busy(&app, &beta, "Write the tests")?;
    // Its worker is long gone.
    let lost = busy(&app, &gamma, "Lost")?;
    let old = "UPDATE turns SET created=1 WHERE chat=?";
    chats_db(&app).execute(old, [lost.to_string()]).unwrap();
    // A shell is no agent, but it keeps the workspace live.
    let shell = Running::start(&app, &gamma)?;
    let elsewhere = temp.path().canonicalize()?.join("elsewhere");
    fs::create_dir(&elsewhere)?;
    let unlisted = busy(&app, &elsewhere, "Elsewhere")?;
    ask(&app, unlisted, now());
    let asleep = |app: &mut Desktop, asleep| {
        let key = beta.to_str().unwrap().to_owned();
        let tabs = app.saved.workspaces.entry(key);
        tabs.or_default().asleep = asleep;
    };
    asleep(&mut app, true);
    let mut h = draw(app, false);
    assert!(listed(h.state()).is_empty());
    assert_eq!(h.state().session_marks(&beta), (false, false));
    assert!(h.state().has_sessions(&gamma));
    assert_eq!(title(h.state()).as_deref(), Some("Ruca"));
    asleep(h.state_mut(), false);
    let both = [
        row("beta", "Fix the build", "Working"),
        row("beta", "Write the tests", "Working"),
    ];
    assert_eq!(listed(h.state()), both);
    assert_eq!(title(h.state()).as_deref(), Some("◌ Ruca"));
    // Archived, it is in no list.
    let workspaces = &mut h.state_mut().listings.get_mut(&beta).unwrap().workspaces;
    let kept = std::mem::take(workspaces);
    assert!(listed(h.state()).is_empty());
    h.state_mut().listings.get_mut(&beta).unwrap().workspaces = kept;
    // Both end.
    let end = "UPDATE turns SET state='completed',finished=2 WHERE chat=?";
    chats_db(h.state())
        .execute(end, [chat.to_string()])
        .unwrap();
    let exit = "UPDATE session SET state='exited',code=0";
    terminal.db.execute(exit, []).unwrap();
    shell.db.execute(exit, []).unwrap();
    look(&mut h);
    assert!(listed(h.state()).is_empty());
    assert!(!h.state().has_sessions(&beta) && !h.state().has_sessions(&gamma));
    assert!(sent().is_empty());
    Ok(())
}

#[test]
fn what_waited_at_the_start_is_told_once_and_as_the_settings_say() -> io::Result<()> {
    let start = |asked: u64, focused: bool, set: &dyn Fn(&mut Desktop, &Path)| {
        let temp = tempfile::tempdir()?;
        let (mut app, [_, beta, _]) = app(temp.path())?;
        let chat = busy(&app, &beta, "Write the tests")?;
        ask(&app, chat, asked);
        set(&mut app, &beta);
        let h = draw(app, focused);
        assert_eq!(h.state().unread_threads(), 1);
        io::Result::Ok(sent())
    };
    let key = |path: &Path| path.to_str().unwrap().to_owned();
    let one = ["Write the tests is waiting for you."];
    assert_eq!(start(now(), false, &|_, _| {})?, one);
    let quiet = |set: &dyn Fn(&mut Desktop, &Path)| start(now(), false, set);
    assert!(quiet(&|app, _| app.settings.notifications = false)?.is_empty());
    assert!(quiet(&|app, _| app.settings.notify_needs_input = false)?.is_empty());
    assert!(quiet(&|app, path| app.settings.muted_workspaces.push(key(path)))?.is_empty());
    assert!(quiet(&|app, path| app.settings.hidden_projects.push(key(path)))?.is_empty());
    // In front the window shows it, unless its list is hidden.
    assert!(start(now(), true, &|_, _| {})?.is_empty());
    assert_eq!(start(now(), true, &|app, _| app.sidebar_open = false)?, one);
    // Asked before the state was saved last: that run told of it.
    assert!(start(now() - 60_000, false, &|_, _| {})?.is_empty());
    let new = |app: &mut Desktop, _: &Path| {
        app.unopened.before = None;
    };
    assert_eq!(start(now() - 60_000, false, &new)?, one);
    Ok(())
}

#[test]
fn news_of_a_terminal_without_a_tab_is_told_and_goes_to_its_tab() -> io::Result<()> {
    // Started elsewhere, or in the strip the workspace was left with.
    news_goes_to_its_tab(false)?;
    news_goes_to_its_tab(true)
}

fn news_goes_to_its_tab(placed: bool) -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, [_, beta, _]) = app(temp.path())?;
    let running = codex(&app, &beta, "working")?;
    if placed {
        let strip = app.saved.workspaces.get_mut(beta.to_str().unwrap());
        let pane = crate::split::Split::Leaf(running.id);
        let tabs = &mut strip.unwrap().tabs;
        tabs.push(crate::state::SavedTab::Terminal(pane));
    }
    let mut h = draw(app, false);
    let key = ThreadKey::Terminal(running.id);
    h.state_mut()
        .saved
        .pane_names
        .insert(running.id, "Builder".into());
    print(&running, &said("done"));
    look(&mut h);
    assert_eq!(sent(), ["Builder is waiting for you."]);
    assert_eq!(listed(h.state()), [row("beta", "Builder", "Done")]);
    look(&mut h);
    assert!(sent().is_empty());
    h.state_mut().mark_items(&[key], true);
    assert_eq!(listed(h.state()), [row("beta", "Builder", "Idle")]);
    print(&running, &format!("{}{}", said("working"), said("blocked")));
    look(&mut h);
    assert_eq!(sent(), ["Builder needs your input."]);
    assert_eq!(listed(h.state()), [row("beta", "Builder", ASKS)]);
    let state = h.state_mut();
    // Its tab knows of it from then on.
    state.visit_activity(beta.clone(), None);
    state.fill_all_now();
    let unseen = |app: &Desktop| {
        let mut panes = app.benches[&beta].terminals().flat_map(|s| s.leaves());
        panes.any(|pane| pane.id() == running.id && pane.unseen)
    };
    assert!(unseen(state));
    assert!(state.unopened.unseen.is_empty());
    look(&mut h);
    assert!(sent().is_empty());
    Ok(())
}
