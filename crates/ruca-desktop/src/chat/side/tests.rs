use super::*;
use crate::chat::{
    drafts::tests::{body, restart, toggle},
    fork::tests::desktop,
    picker::Offered,
    rewind::tests::{Fixture, Window, wait},
};
use crate::shortcuts::Command;
use egui::{Event, ImeEvent, Key};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs,
    time::{Duration, Instant},
};

const ASK: &str = "Ask in a side chat";

fn focused(f: &Fixture) -> Window {
    let mut h = f.window();
    h.state_mut().focus_composer = true;
    h.run_steps(3);
    h
}

fn write(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
}

fn send(h: &mut Window, text: &str) {
    write(h, text);
    h.key_press(Key::Enter);
    h.run_steps(2);
}

/// The side chat, and what waits there to be sent.
fn made(h: &mut Window, f: &Fixture) -> io::Result<(Uuid, Vec<String>)> {
    wait(h, |h| h.state().side.going.is_none());
    let made = h.state_mut().side.made.take();
    let made = made.unwrap_or_else(|| panic!("no side chat: {:?}", h.state().error));
    let waits = f.sessions.chats()?.queue_list(made.id)?;
    // The last thing sent is the question, if there is one.
    if let Some(queued) = waits.first() {
        assert_eq!(sent(&h.ctx).last(), Some(&queued.id));
    }
    let waits = waits.into_iter().map(|queued| queued.prompt).collect();
    Ok((made.id, waits))
}

fn chats(f: &Fixture) -> io::Result<usize> {
    Ok(f.sessions.chats()?.list()?.len())
}

#[test]
fn a_draft_is_a_side_question_only_where_orca_reads_one() {
    let asks = |draft: &str| question(draft).map(|(_, question)| question);
    for (draft, asked) in [
        ("/btw Why?", "Why?"),
        ("/BTW\tWhy?", "Why?"),
        ("  /side\nWhy?\nAnd how? ", "Why?\nAnd how?"),
        ("/btw", ""),
        ("/side 이게\u{3000}왜 그래?", "이게\u{3000}왜 그래?"),
        ("/btw > A quote\n\nWhy?", "> A quote\n\nWhy?"),
        ("> A\r\n>  B\r\n\r\n/btw Why?", "> A\n>  B\n\nWhy?"),
        (
            "\n   > A\n \t\n> B\n\n   /side Why?",
            "> A\n \t\n> B\n\nWhy?",
        ),
        ("> A\n\n/btw ", "> A"),
    ] {
        assert_eq!(asks(draft).as_deref(), Some(asked), "{draft:?}");
    }
    for draft in [
        "",
        "btw Why?",
        "/btwfoo",
        "/btw-ish Why?",
        "/side.rs",
        "/sides",
        "Look: /btw Why?",
        "> /btw Why?",
        "> A\n/btw Why?",
        "> A\n\nSo\n\n/btw Why?",
        "> A\n\n    /btw Why?",
        "> A\n\n\t/btw Why?",
        "    > A\n\n/btw Why?",
        "> A\n\n/btwfoo",
    ] {
        assert_eq!(asks(draft), None, "{draft:?}");
    }
}

#[test]
fn a_question_is_asked_once_and_this_chat_stays_as_it_is() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let running = "UPDATE turns SET state='running',created=unixepoch()*1000 WHERE prompt LIKE ?";
    f.db.execute(running, ["Third%"]).unwrap();
    let chat = f.sessions.chats()?;
    chat.queue_add(f.id, "Later".into())?;
    let mut h = focused(&f);
    let before = serde_json::to_string(&chat.history(f.id, None, 9)?)?;
    // The new chat can only be written once this is over.
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    write(&mut h, "/btw Why?");
    h.get_by_label("Side chat");
    h.get_by_label("Goes to a fork beside this chat");
    assert!(!h.get_by_label(ASK).accesskit_node().is_disabled());
    // Neither what stops the turn nor what steers it is offered for it.
    h.input_mut().modifiers = egui::Modifiers::COMMAND;
    h.run_steps(2);
    h.get_by_label(ASK);
    h.input_mut().modifiers = Default::default();
    for _ in 0..2 {
        h.key_press(Key::Enter);
        h.run_steps(2);
    }
    h.get_by_label(GOING);
    assert!(h.get_by_label(ASK).accesskit_node().is_disabled());
    assert_eq!(h.state().composer(), "/btw Why?");
    // Another one waits for it, and says so.
    write(&mut h, " And how?");
    h.key_press(Key::Enter);
    h.run_steps(2);
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("still opening"), "{error}");
    h.state_mut().prompt = "/btw Why?".into();
    f.db.execute_batch("COMMIT").unwrap();

    let (side, waits) = made(&mut h, &f)?;
    assert_eq!((chats(&f)?, waits), (2, vec!["Why?".to_owned()]));
    // It goes on from the last reply that is finished.
    assert_eq!(chat.history(side, None, 9)?.len(), 2);
    assert_eq!(h.state().composer(), "");
    assert!(h.state().answering() && !h.state().submitting());
    assert_eq!(
        serde_json::to_string(&chat.history(f.id, None, 9)?)?,
        before
    );
    let queue = chat.queue_list(f.id)?;
    assert_eq!((queue.len(), queue[0].prompt.as_str()), (1, "Later"));

    // What was written since the command went stays, and so does a message for this chat.
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    send(&mut h, "/side What?");
    h.state_mut().prompt = "Go on".into();
    h.run_steps(2);
    f.db.execute_batch("COMMIT").unwrap();
    assert_eq!(made(&mut h, &f)?.1, ["What?"]);
    assert_eq!(h.state().composer(), "Go on");
    Ok(())
}

#[test]
fn a_question_that_cannot_be_asked_stays_in_the_composer() -> io::Result<()> {
    let ask = |f: &Fixture, why: &str| -> io::Result<()> {
        let mut h = focused(f);
        send(&mut h, "/btw Why?");
        wait(&mut h, |h| h.state().side.going.is_none());
        let error = h.state().error.clone().unwrap_or_default();
        assert!(error.contains(why), "{error}");
        assert_eq!(h.state().composer(), "/btw Why?");
        assert!(h.state().side.made.is_none());
        assert_eq!(chats(f)?, 1);
        assert!(f.sessions.chats()?.queue_list(f.id)?.is_empty());
        assert_eq!(f.sessions.chats()?.history(f.id, None, 9)?.len(), 3);
        Ok(())
    };
    let f = Fixture::new(Provider::Claude)?;
    fs::remove_dir_all(f.kept())?;
    ask(&f, "Claude couldn't open a side chat. Claude's own record")?;
    // The first reply is still being written, or there is none.
    f.db.execute("UPDATE turns SET answer=''", []).unwrap();
    ask(&f, "Available after the first reply.")?;
    let running = "UPDATE turns SET state='running',created=unixepoch()*1000 WHERE prompt LIKE ?";
    f.db.execute(running, ["Third%"]).unwrap();
    ask(&f, "Available when this reply finishes.")?;
    let f = Fixture::new(Provider::Gemini)?;
    ask(&f, "Gemini's chats can't be forked.")?;
    let import = "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'claude','x')";
    let f = Fixture::new(Provider::Codex)?;
    f.db.execute(import, [f.id.to_string()]).unwrap();
    let mut h = f.window();
    h.state_mut().prompt = "/btw Why?".into();
    h.run_steps(2);
    h.get_by_label("This chat can't be forked, so it has no side chats.");

    // Nor a chat that has not begun, or will be a bot's.
    let ctx = egui::Context::default();
    for (bot, why) in [(None, NO_REPLY), (Some(Uuid::new_v4()), "can't be forked")] {
        let mut chat = Chat {
            prompt: "/btw Why?".into(),
            bot,
            ..Chat::default()
        };
        assert!(chat.ask_beside(&ctx, &f.sessions, f.root.path(), Provider::Claude));
        assert!(chat.error.unwrap().contains(why));
        assert_eq!(chat.prompt, "/btw Why?");
    }

    // Only text goes along.
    let f = Fixture::new(Provider::Claude)?;
    let picture = f.root.path().join("a.png");
    image::RgbaImage::new(8, 8).save(&picture).unwrap();
    let mut h = focused(&f);
    let ctx = h.ctx.clone();
    h.state_mut().attach_paths(&ctx, None, vec![picture]);
    wait(&mut h, |h| h.state().pictures.ready());
    send(&mut h, "/btw Why?");
    assert_eq!(h.state().error.as_deref(), Some(TEXT_ONLY));
    assert_eq!(
        (h.state().composer(), h.state().pictures.count()),
        ("/btw Why?", 1)
    );
    assert!(h.state().side.going.is_none());
    Ok(())
}

#[test]
fn the_picker_writes_the_command_and_only_sending_runs_it() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = focused(&f);
    write(&mut h, "/bt");
    h.get_by_label("/btw Ask a side question in a fork beside this chat");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().composer(), "/btw ");
    assert!(h.state().side.going.is_none());
    h.get_by_label("Ask a side question");
    // Without a question the chat just opens.
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(made(&mut h, &f)?.1.is_empty());
    assert_eq!(h.state().composer(), "");

    f.db.execute("UPDATE turns SET answer=''", []).unwrap();
    h.state_mut().updated = None;
    h.run_steps(2);
    write(&mut h, "/si");
    h.get_by_label(&format!("/side {NO_REPLY}"));
    Ok(())
}

#[test]
fn a_skill_of_that_name_is_the_agent_s_when_it_was_picked() {
    let mut chat = Chat::of(Uuid::new_v4());
    let (claude, copilot) = (Provider::Claude, Provider::Copilot);
    chat.prompt = "/btw Why?".into();
    chat.offered = Offered::commands(claude, &["btw"]);
    assert!(chat.side_question(claude).is_some());
    assert!(chat.side_question(copilot).is_some());
    // It is all this agent has.
    chat.offered = Offered::commands(copilot, &["btw"]);
    assert!(chat.side_question(copilot).is_none());
    chat.commands.skill = Some("btw".into());
    assert!(chat.side_question(claude).is_none());
    chat.prompt = "/side Why?".into();
    assert!(chat.side_question(claude).is_some());
    assert!(chat.side_question(copilot).is_some());
}

#[test]
fn a_reply_that_is_picked_and_korean_go_along() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = focused(&f);
    let turn = h.state().turns[1].number;
    h.state_mut().pick_reply(turn, Some(Provider::Claude));
    h.run_steps(2);
    write(&mut h, "/btw 왜 ");
    // The Enter that ends a syllable sends nothing.
    let ime = |h: &mut Window, event| h.input_mut().events.push(Event::Ime(event));
    ime(&mut h, ImeEvent::Enabled);
    ime(&mut h, ImeEvent::Preedit("그래".into()));
    h.run_steps(1);
    h.key_press(Key::Enter);
    h.run_steps(1);
    assert!(h.state().side.going.is_none());
    ime(&mut h, ImeEvent::Commit("그래".into()));
    h.run_steps(2);
    assert!(h.state().side.going.is_none());
    h.key_press(Key::Enter);
    h.run_steps(2);
    let (_, waits) = made(&mut h, &f)?;
    let (quote, said) = ruca_sessions::chat::reply::Quote::split(&waits[0]);
    assert_eq!((quote.unwrap().excerpt(), said), ("An answer", "왜 그래"));
    assert!(!h.state().replies.selected(Some(f.id)));
    Ok(())
}

type App = Harness<'static, Desktop>;

fn ask(h: &mut App, id: Uuid, text: &str) {
    let chat = h.state_mut().conversations.get_mut(&id).unwrap();
    chat.prompt = text.into();
    chat.focus_composer = true;
    h.run_steps(3);
    // Not let go yet: that has a frame of its own, in which a side chat that is open by now takes
    // the keyboard, and `opened` looks at the frame before.
    h.key_down(Key::Enter);
    h.run_steps(1);
    h.key_up(Key::Enter);
}

fn opened(h: &mut App, path: &Path, before: usize) -> Uuid {
    let until = Instant::now() + Duration::from_secs(60);
    while h.state().benches[path].list.len() == before {
        let errors = || {
            h.state()
                .conversations
                .values()
                .map(|chat| chat.error.clone())
        };
        assert!(Instant::now() < until, "{:?}", errors().collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    let field = h.ctx.memory(|m| m.focused());
    let tabs = h.state().benches[path].list.iter();
    let last = tabs.filter_map(|tab| match tab {
        Tab::Conversation(id, title) if title.starts_with("Fork · ") => Some(*id),
        _ => None,
    });
    let side = last.last().unwrap();
    // The first chat hears no key from the moment on in which this one comes to the front.
    if front(h, path) == key(side) {
        assert_eq!(field, None);
    }
    h.run_steps(3);
    side
}

fn key(id: Uuid) -> String {
    Tab::Conversation(id, String::new()).key()
}

fn front(h: &App, path: &Path) -> String {
    h.state().benches[path].front().unwrap().key()
}

/// The side chat is on screen, and the keyboard stays with the chat it is from.
fn beside(h: &App, path: &Path, chat: Uuid, side: Uuid) {
    let tabs = &h.state().benches[path];
    let (left, right) = tabs.group_fronts().unwrap();
    let shown = (tabs.list[left].key(), tabs.list[right].key());
    assert_eq!(shown, (key(chat), key(side)));
    assert_eq!(front(h, path), key(chat));
}

/// The queued messages that were sent because the user asked for it.
fn sent(ctx: &egui::Context) -> Vec<Uuid> {
    let sent = ctx.data_mut(|d| d.get_temp::<Vec<(Uuid, bool)>>("sent-queued".into()));
    let sent = sent.unwrap_or_default().into_iter();
    sent.filter_map(|(id, asked)| asked.then_some(id)).collect()
}

#[test]
fn a_side_chat_opens_beside_with_the_keyboard_and_closing_it_leads_back() -> io::Result<()> {
    let (mut h, f, path) = desktop()?;
    let own = Tab::Conversation(f.id, String::new()).key();
    let before = h.state().benches[&path].list.len();
    ask(&mut h, f.id, "/btw Why?");
    let side = opened(&mut h, &path, before);
    let waits = f.sessions.chats()?.queue_list(side)?;
    assert_eq!((waits.len(), waits[0].prompt.as_str()), (1, "Why?"));
    assert_eq!(sent(&h.ctx), [waits[0].id]);

    // Both are on screen, and what is typed goes to the side chat.
    let shown = |h: &App| {
        let tabs = &h.state().benches[&path];
        let (left, right) = tabs.group_fronts().unwrap();
        (tabs.list[left].key(), tabs.list[right].key())
    };
    let beside = Tab::Conversation(side, String::new()).key();
    assert_eq!(shown(&h), (own.clone(), beside.clone()));
    let tabs = &h.state().benches[&path];
    assert!(tabs.front().unwrap().key() == beside && !tabs.group.as_ref().unwrap().down);
    let field = h.state().conversations[&side].composer_input;
    assert!(field.is_some());
    assert_eq!(h.ctx.memory(|m| m.focused()), field);
    assert_eq!(h.state().conversations[&f.id].composer(), "");

    // Its own side chat opens where the first chat is, and goes away the same way.
    f.db.execute("DELETE FROM chat_prompts", []).unwrap();
    ask(&mut h, side, "/btw ");
    let other = opened(&mut h, &path, before + 1);
    let third = Tab::Conversation(other, String::new()).key();
    assert_eq!(shown(&h), (third, beside.clone()));
    assert_eq!(sent(&h.ctx).len(), 1);
    let close = |h: &mut App| {
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::W);
        h.run_steps(4);
    };
    close(&mut h);
    assert_eq!(shown(&h), (own.clone(), beside.clone()));
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.focus(tabs.index_of(&beside).unwrap());
    h.run_steps(3);
    close(&mut h);
    let tabs = &h.state().benches[&path];
    assert!(tabs.front().unwrap().key() == own && tabs.group.is_none());
    // The keyboard is back too.
    let field = h.state().conversations[&f.id].composer_input;
    assert!(field.is_some());
    assert_eq!(h.ctx.memory(|m| m.focused()), field);
    Ok(())
}

#[test]
fn a_side_chat_waits_behind_the_tab_the_user_went_to() -> io::Result<()> {
    let (mut h, f, path) = desktop()?;
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    ask(&mut h, f.id, "/btw Why?");
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let away = tabs.insert_in_group(
        Tab::Conversation(Uuid::new_v4(), "Other".into()),
        false,
        None,
    );
    let before = tabs.list.len();
    h.run_steps(2);
    f.db.execute_batch("COMMIT").unwrap();
    // The chat it is from is not drawn any more, and hears of it all the same.
    let side = opened(&mut h, &path, before);
    let tabs = &h.state().benches[&path];
    assert!(tabs.front == away && tabs.group.is_none());
    assert_eq!(h.state().conversations[&f.id].composer(), "");
    let waits = f.sessions.chats()?.queue_list(side)?;
    assert_eq!(sent(&h.ctx), [waits[0].id]);
    Ok(())
}

#[test]
fn a_side_chat_takes_no_key_from_a_palette() -> io::Result<()> {
    let (mut h, f, path) = desktop()?;
    let before = h.state().benches[&path].list.len();
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    ask(&mut h, f.id, "/btw Why?");
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::JumpPalette);
    h.run_steps(4);
    let write = |h: &mut App, text: &str| {
        h.input_mut().events.push(Event::Text(text.into()));
        h.run_steps(2);
    };
    write(&mut h, "ruca");
    f.db.execute_batch("COMMIT").unwrap();
    let side = opened(&mut h, &path, before);
    write(&mut h, " docs");
    assert_eq!(h.state().palette.as_deref(), Some("ruca docs"));
    beside(&h, &path, f.id, side);
    assert_eq!(h.state().conversations[&f.id].composer(), "");
    Ok(())
}

#[test]
fn the_saved_draft_goes_with_the_question_and_never_with_a_later_one() -> io::Result<()> {
    let (mut h, f, path) = desktop()?;
    toggle(&mut h);
    let own = Tab::Conversation(f.id, String::new()).key();
    let write = |h: &mut App, text: &str| {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.focus(tabs.index_of(&own).unwrap());
        h.run_steps(2);
        let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
        chat.focus_composer = true;
        h.run_steps(2);
        h.input_mut().events.push(Event::Text(text.into()));
        h.run_steps(2);
    };
    let before = h.state().benches[&path].list.len();
    write(&mut h, "/btw Why?");
    assert_eq!(body(&h).as_deref(), Some("/btw Why?"));
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    h.key_press(Key::Enter);
    h.run_steps(2);
    write(&mut h, " And how?");
    f.db.execute_batch("COMMIT").unwrap();
    // Who writes on does so in the same place, whatever opens beside.
    let side = opened(&mut h, &path, before);
    beside(&h, &path, f.id, side);
    let field = h.state().conversations[&f.id].composer_input;
    assert!(field.is_some());
    assert_eq!(h.ctx.memory(|m| m.focused()), field);
    write(&mut h, "");
    assert_eq!(body(&h).as_deref(), Some("/btw Why? And how?"));

    // The window closes while the side chat is made, which then is there at the next start.
    let (locked, ready) = std::sync::mpsc::channel();
    let profile = h.state().store.profile_dir().join("sessions/chats.sqlite3");
    let lock = std::thread::spawn(move || {
        let db = rusqlite::Connection::open(profile).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        locked.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        db.execute_batch("COMMIT").unwrap();
    });
    ready.recv().unwrap();
    h.key_press(Key::Enter);
    h.run_steps(1);
    assert!(h.state().conversations[&f.id].side_sent());
    h.state_mut().end_side_chats();
    lock.join().unwrap();
    let mut h = restart(h)?;
    assert_eq!(h.state().benches[&path].list.len(), before + 2);
    write(&mut h, "");
    assert_eq!(h.state().conversations[&f.id].composer(), "");
    assert_eq!(body(&h), None);
    let waits = "SELECT count(*) FROM chat_prompts WHERE prompt='Why? And how?'";
    assert_eq!(f.db.query_row(waits, [], |r| r.get(0)), Ok(1));
    Ok(())
}
