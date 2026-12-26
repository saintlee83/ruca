use crate::{
    Desktop,
    chat::{
        Provider, Uuid,
        rewind::tests::{Fixture, Window, click, press, wait},
        tabs::Open,
    },
    tabs::Tab,
};
use eframe::egui::{Event, Key, PointerButton};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs, io,
    path::PathBuf,
    time::{Duration, Instant},
};

const FORK: &str = "Fork from this response";

fn forked(h: &mut Window) -> (Uuid, String) {
    wait(h, |h| h.state().fork.going.is_none());
    match h.state_mut().take_open_tab() {
        Some(Open::Fork(id, title)) => (id, title),
        _ => panic!("no fork opened"),
    }
}

fn chats(f: &Fixture) -> io::Result<usize> {
    Ok(f.sessions.chats()?.list()?.len())
}

#[test]
fn two_presses_make_one_chat_that_leads_back_to_this_one() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = f.window();
    h.state_mut().prompt = "A draft".to_owned();
    h.run_steps(2);
    // The new chat can only be written once this is over.
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let at = h.get_by_label(FORK).rect().center();
    press(&mut h, at, PointerButton::Primary);
    assert!(h.get_by_label(FORK).accesskit_node().is_disabled());
    press(&mut h, at, PointerButton::Primary);
    let turn = h.state().turns[0].number;
    let (ctx, sessions) = (h.ctx.clone(), f.sessions.clone());
    h.state_mut().fork_from(&ctx, &sessions, turn);
    f.db.execute_batch("COMMIT").unwrap();
    let (id, title) = forked(&mut h);
    assert_eq!((chats(&f)?, title.as_str()), (2, "Fork · First question"));
    // This chat keeps its draft and can be forked again.
    assert_eq!(h.state().composer(), "A draft");
    assert!(h.state().error.is_none());
    wait(&mut h, |h| {
        !h.get_by_label(FORK).accesskit_node().is_disabled()
    });

    let mut h = f.window_of(id);
    for text in ["First question", "Second question", "Third question"] {
        h.get_by_label(text);
    }
    assert_eq!(h.state().composer(), "");
    let link = h.get_by_label("Forked from First question").rect();
    assert!(link.top() > h.get_by_label("Third question").rect().bottom());
    click(&mut h, "Forked from First question");
    match h.state_mut().take_open_tab() {
        Some(Open::Conversation(source, name)) => {
            assert_eq!((source, name.as_str()), (f.id, "First question"));
        }
        _ => panic!("the original did not open"),
    }
    f.db.execute("DELETE FROM chats WHERE id=?", [f.id.to_string()])
        .unwrap();
    h.state_mut().updated = None;
    h.run_steps(4);
    h.get_by_label("Forked from another chat");
    Ok(())
}

#[test]
fn an_earlier_reply_is_forked_while_the_agent_works() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let running = "UPDATE turns SET state='running',created=unixepoch()*1000 WHERE prompt LIKE ?";
    f.db.execute(running, ["Third%"]).unwrap();
    let mut h = f.window();
    // The reply that is being written has no place to go on from yet.
    assert!(h.query_by_label(FORK).is_none());
    let mut answers: Vec<_> = h
        .get_all_by_label("An answer")
        .map(|answer| answer.rect().center())
        .collect();
    answers.sort_by(|a, b| a.y.total_cmp(&b.y));
    h.input_mut().events.push(Event::PointerMoved(answers[1]));
    h.run_steps(3);
    click(&mut h, FORK);
    let (id, _) = forked(&mut h);
    let turns = f.sessions.chats()?.history(id, None, 9)?;
    assert_eq!(turns.last().unwrap().prompt, "Second question");
    assert!(h.state().answering());

    // `/fork` takes the same one.
    h.state_mut().focus_composer = true;
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("/fork".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    let (again, _) = forked(&mut h);
    assert_eq!(f.sessions.chats()?.history(again, None, 9)?.len(), 2);
    assert_eq!(h.state().composer(), "");

    let f = Fixture::new(Provider::Gemini)?;
    let h = f.window();
    h.get_by_label("Copy message");
    assert!(h.query_by_label(FORK).is_none());
    Ok(())
}

#[test]
fn a_fork_that_fails_says_why_and_leaves_no_chat() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    fs::remove_dir_all(f.kept())?;
    let mut h = f.window();
    click(&mut h, FORK);
    wait(&mut h, |h| h.state().fork.going.is_none());
    let said = crate::toast::said(&h.ctx);
    assert!(
        said.iter().any(|said| said.starts_with(
            "Claude couldn't fork this chat, which stays as it was. Claude's own record"
        )),
        "{said:?}"
    );
    assert!(h.state_mut().take_open_tab().is_none());
    assert_eq!(chats(&f)?, 1);

    let mut h = f.window();
    f.db.execute("UPDATE turns SET answer=''", []).unwrap();
    h.state_mut().updated = None;
    h.state_mut().prompt = "/fork".to_owned();
    h.state_mut().focus_composer = true;
    h.run_steps(4);
    h.key_press(Key::Enter);
    h.run_steps(3);
    let error = h.state().error.clone().unwrap();
    assert_eq!(error, "There's no response to fork yet.");
    Ok(())
}

/// The whole window with a Claude chat in front, which has one turn.
pub(in crate::chat) fn desktop() -> io::Result<(Harness<'static, Desktop>, Fixture, PathBuf)> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let (path, sessions) = (
        h.state().workspace.clone().unwrap(),
        h.state().sessions.clone(),
    );
    let id = sessions.chats()?.create(&path, Provider::Claude)?;
    let profile = h.state().store.profile_dir();
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    let f = Fixture {
        root,
        sessions,
        id,
        db,
    };
    fs::create_dir_all(f.kept())?;
    f.turn("Question", "completed", &[])?;
    let ended = "UPDATE turns SET finished=?";
    f.db.execute(ended, [crate::sidebar::now_ms()]).unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.insert_in_group(Tab::Conversation(id, "Chat".into()), false, None);
    h.run_steps(4);
    Ok((h, f, path))
}

#[test]
fn a_fork_opens_beside_its_chat_and_gets_the_keyboard() -> io::Result<()> {
    let (mut h, _f, path) = desktop()?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let of = |id: Uuid| Tab::Conversation(id, "Chat".into());
    let first = tabs.front;
    tabs.insert_in_group(of(Uuid::new_v4()), false, None);
    tabs.focus(first);
    h.run_steps(4);
    h.get_by_label(FORK).click();
    h.run_steps(1);
    // Meanwhile the user is in another app.
    h.input_mut().focused = false;
    let until = Instant::now() + Duration::from_secs(20);
    while h.state().benches[&path].front == first {
        assert!(Instant::now() < until, "no fork opened");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(2);
    }
    let Some(Tab::Conversation(fork, _)) = h.state().benches[&path].front() else {
        panic!("another tab is in front");
    };
    let fork = *fork;
    let unread = loop {
        assert!(Instant::now() < until, "the fork is in no list");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
        if let Some((_, unread)) = h.state().inbox.chat(&path, fork) {
            break unread;
        }
    };
    assert!(!unread, "the reply was read in the old chat");
    h.input_mut().focused = true;
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.front, first + 1);
    assert_eq!(tabs.title(first + 1), "Fork · Question");
    let field = h.state().conversations[&fork].composer_input;
    assert!(field.is_some());
    assert_eq!(h.ctx.memory(|m| m.focused()), field);
    Ok(())
}
