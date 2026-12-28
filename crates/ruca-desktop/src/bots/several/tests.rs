//! Several bots in the sidebar of the real window, on scratch profiles. No agent is started.
use super::*;
use crate::bots::{
    HOME,
    catalog::{Query, Sort},
    delete::tests::{says, turn},
    tests::{Window, pressed, setup, wait},
};
use crate::tabs::{Tab, Tabs};
use egui::{Event, PointerButton};
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::chat::{Provider, bots::Role};
use std::path::Path;

/// Alpine, Middle and Zebra, in this order.
fn three(root: &Path) -> io::Result<(Window, [Uuid; 3])> {
    let (mut h, a, _, zebra, alpine) = setup(root)?;
    let role = Role {
        name: "Middle".into(),
        purpose: "Watch the café's release".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let middle = h
        .state()
        .sessions
        .chats()?
        .register_bot(&a, Provider::Codex, role)?;
    h.state_mut().settings.bots.sort = Sort::Name;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.rows.len() == 3);
    Ok((h, [alpine, middle, zebra]))
}

fn button(h: &mut Window, bot: &str, button: PointerButton, modifiers: Modifiers) {
    crate::job::calm::settle(h);
    let pos = h.get_by_label(bot).rect().center();
    press_at(h, pos, button, modifiers);
}

fn press_at(h: &mut Window, pos: egui::Pos2, button: PointerButton, modifiers: Modifiers) {
    h.input_mut().modifiers = modifiers;
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        });
        h.step();
    }
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(3);
}

fn click(h: &mut Window, bot: &str, modifiers: Modifiers) {
    button(h, bot, PointerButton::Primary, modifiers);
}

fn menu(h: &mut Window, bot: &str) {
    button(h, bot, PointerButton::Secondary, Modifiers::NONE);
}

fn key(h: &mut Window, modifiers: Modifiers, key: Key) {
    // As a keyboard sends it: the modifier goes down first.
    h.input_mut().modifiers = modifiers;
    h.step();
    h.key_press_modifiers(modifiers, key);
    h.step();
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(3);
}

/// The rows that a screen reader calls selected.
fn picked(h: &Window) -> Vec<&'static str> {
    // The head of an open chat has the name as well.
    let on = |name: &&str| {
        h.query_all_by_label(name).any(|row| {
            let node = row.accesskit_node();
            node.toggled() == Some(egui::accesskit::Toggled::True)
                || node.is_selected() == Some(true)
        })
    };
    ["Alpine", "Middle", "Zebra"]
        .into_iter()
        .filter(on)
        .collect()
}

fn paused(h: &Window, bots: [Uuid; 3]) -> io::Result<[bool; 3]> {
    let chats = h.state().sessions.chats()?;
    let mut paused = [false; 3];
    for (paused, bot) in paused.iter_mut().zip(bots) {
        *paused = chats.bot(bot)?.paused;
    }
    Ok(paused)
}

#[test]
fn modifier_clicks_pick_bots_and_only_a_plain_click_opens_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = three(root.path())?;
    click(&mut h, "Alpine", Modifiers::COMMAND);
    click(&mut h, "Zebra", Modifiers::COMMAND);
    assert_eq!(picked(&h), ["Alpine", "Zebra"]);
    click(&mut h, "Alpine", Modifiers::COMMAND);
    assert_eq!(picked(&h), ["Zebra"]);
    // From the row clicked last, both ways.
    click(&mut h, "Zebra", Modifiers::SHIFT);
    assert_eq!(picked(&h), ["Alpine", "Middle", "Zebra"]);
    click(&mut h, "Middle", Modifiers::SHIFT);
    assert_eq!(picked(&h), ["Alpine", "Middle"]);
    assert!(h.state().sessions.chats()?.list()?.is_empty());

    // A menu over the list is not beside it, but the rest of the window is.
    menu(&mut h, "Alpine");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(picked(&h), ["Alpine", "Middle"]);
    click(&mut h, "Explorer", Modifiers::NONE);
    assert!(picked(&h).is_empty());

    // The bot that was opened is one of those a modifier click goes on with, as in Orca.
    click(&mut h, "Middle", Modifiers::NONE);
    assert_eq!(h.state().sessions.chats()?.list()?.len(), 1);
    assert!(picked(&h).is_empty());
    click(&mut h, "Zebra", Modifiers::COMMAND);
    assert_eq!(picked(&h), ["Middle", "Zebra"]);
    // The menu of a row that is not picked is about that row alone.
    menu(&mut h, "Alpine");
    h.get_by_label("Pause bot");
    assert!(picked(&h).is_empty());
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_list_that_moves_as_a_row_is_pressed_keeps_what_is_picked() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = three(root.path())?;
    // The first chat on a card brings a note above the list. Here the note comes with the very
    // frame of the press.
    h.state_mut().settings.cards_introduced = true;
    click(&mut h, "Middle", Modifiers::NONE);
    h.run_steps(2);
    let pos = h.get_by_label("Zebra").rect().center();
    h.state_mut().cards_intro = true;
    press_at(&mut h, pos, PointerButton::Primary, Modifiers::COMMAND);
    assert!(h.get_by_label("Alpine").rect().top() > pos.y);
    assert_eq!(picked(&h), ["Middle", "Zebra"]);
    Ok(())
}

#[test]
fn one_menu_pauses_and_resumes_the_picked_bots_and_tells_which_failed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bots) = three(root.path())?;
    click(&mut h, "Alpine", Modifiers::COMMAND);
    click(&mut h, "Zebra", Modifiers::COMMAND);
    menu(&mut h, "Zebra");
    assert!(h.query_by_label("Pause bot").is_none());
    assert!(h.query_by_label_contains("Resume").is_none());
    pressed(&mut h, "Pause 2 bots");
    wait(&mut h, |h| h.state().bot_list.change.is_none());
    assert_eq!(paused(&h, bots)?, [true, false, true]);
    assert!(picked(&h).is_empty());

    click(&mut h, "Alpine", Modifiers::COMMAND);
    click(&mut h, "Zebra", Modifiers::SHIFT);
    menu(&mut h, "Middle");
    h.get_by_label("Pause 1 bot");
    pressed(&mut h, "Resume 2 bots");
    wait(&mut h, |h| h.state().bot_list.change.is_none());
    assert_eq!(paused(&h, bots)?, [false; 3]);
    assert_eq!(h.state().error, None);

    // One of them is gone by then: the others are paused all the same.
    let chats = h.state().sessions.chats()?;
    let shown = chats.review_bot_deletion(bots[1])?;
    chats.delete_bot(bots[1], &shown)?;
    let ctx = h.ctx.clone();
    h.state_mut()
        .bot_action(&ctx, Ask::Pause(bots.to_vec(), true));
    let store = h.state().sessions.clone();
    // Its row can be gone before the result is told.
    h.state_mut()
        .bot_list
        .rows
        .retain(|row| row.bot.id != bots[1]);
    wait(&mut h, |h| h.state().error.is_some());
    let error = h.state_mut().error.take().unwrap();
    assert!(
        error.starts_with("Paused 2 of 3 bots.\nMiddle: "),
        "{error}"
    );
    assert!(store.chats()?.bot(bots[0])?.paused && store.chats()?.bot(bots[2])?.paused);
    Ok(())
}

#[test]
fn a_bot_that_is_paused_as_ruca_quits_stays_paused() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bots) = three(root.path())?;
    let ctx = h.ctx.clone();
    let path = root.path().join("profile/sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(path).map_err(io::Error::other)?;
    let db = std::sync::Arc::new(std::sync::Mutex::new(db));
    // Another writer keeps every change waiting for a while.
    let busy = || {
        let held = db.clone();
        held.lock().unwrap().execute_batch("BEGIN IMMEDIATE")?;
        Ok(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            held.lock().unwrap().execute_batch("COMMIT").unwrap();
        }))
    };
    // The window does not wait for the first word to give a second one, which is what counts.
    let hold = |sql| db.lock().unwrap().execute_batch(sql);
    hold("BEGIN IMMEDIATE").map_err(io::Error::other)?;
    h.state_mut()
        .bot_action(&ctx, Ask::Pause(bots.to_vec(), true));
    h.state_mut()
        .bot_action(&ctx, Ask::Pause(vec![bots[0]], false));
    hold("COMMIT").map_err(io::Error::other)?;
    wait(&mut h, |h| h.state().bot_list.change.is_none());
    assert_eq!(h.state().error, None);
    assert_eq!(paused(&h, bots)?, [false, true, true]);

    let second = busy().map_err(io::Error::other::<rusqlite::Error>)?;
    h.state_mut()
        .bot_action(&ctx, Ask::Pause(vec![bots[1]], false));
    eframe::App::on_exit(h.state_mut(), None);
    assert!(h.state().bot_list.change.is_none());
    assert_eq!(paused(&h, bots)?, [false, false, true]);
    second.join().unwrap();
    Ok(())
}

#[test]
fn what_a_filter_hides_is_not_picked_any_more() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = three(root.path())?;
    click(&mut h, "Alpine", Modifiers::COMMAND);
    click(&mut h, "Zebra", Modifiers::SHIFT);
    assert_eq!(picked(&h).len(), 3);
    h.state_mut().bot_list.search = Some("e".into());
    h.run_steps(2);
    h.state_mut().bot_list.search = Some("zeb".into());
    h.run_steps(2);
    menu(&mut h, "Zebra");
    h.get_by_label("Pause bot");
    assert!(h.query_by_label_contains("bots…").is_none());
    h.key_press(Key::Escape);
    h.run_steps(2);
    h.state_mut().bot_list.search = None;
    h.run_steps(2);
    assert_eq!(picked(&h), ["Zebra"]);
    h.state_mut().settings.bots_folded = true;
    h.run_steps(2);
    h.state_mut().settings.bots_folded = false;
    h.run_steps(2);
    assert!(picked(&h).is_empty());
    Ok(())
}

#[test]
fn the_keys_of_a_row_pick_the_next_one_ask_to_delete_and_let_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bots) = three(root.path())?;
    click(&mut h, "Alpine", Modifiers::COMMAND);
    key(&mut h, Modifiers::SHIFT, Key::ArrowDown);
    assert_eq!(picked(&h), ["Alpine", "Middle"]);
    let focused = |h: &Window, bot: Uuid| h.ctx.memory(|m| m.has_focus(row_id(bot)));
    assert!(focused(&h, bots[1]));
    key(&mut h, Modifiers::SHIFT, Key::ArrowDown);
    assert_eq!(picked(&h).len(), 3);
    key(&mut h, Modifiers::SHIFT, Key::ArrowUp);
    assert_eq!(picked(&h), ["Alpine", "Middle"]);
    // Command or Ctrl and Enter are a click with it.
    key(&mut h, Modifiers::COMMAND, Key::Enter);
    assert_eq!(picked(&h), ["Alpine"]);
    key(&mut h, Modifiers::COMMAND, Key::Enter);
    assert_eq!(picked(&h), ["Alpine", "Middle"]);
    assert!(h.state().sessions.chats()?.list()?.is_empty());

    key(&mut h, Modifiers::SHIFT, Key::F10);
    h.get_by_label("Pause 2 bots");
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert_eq!(picked(&h), ["Alpine", "Middle"]);
    assert!(focused(&h, bots[1]));
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert!(picked(&h).is_empty());
    assert!(focused(&h, bots[1]));

    // Delete workspace has these.
    key(
        &mut h,
        Modifiers::COMMAND | Modifiers::SHIFT,
        Key::Backspace,
    );
    assert!(h.state().bot_list.deleting.is_none());
    // Without a selection it is the bot the keys are at.
    key(&mut h, Modifiers::NONE, Key::Delete);
    assert!(says(&h, "Delete Middle?"));
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().bot_list.deleting.is_none());
    key(&mut h, Modifiers::SHIFT, Key::ArrowDown);
    key(&mut h, Modifiers::COMMAND, Key::Backspace);
    assert!(says(&h, "Delete 2 bots?"));
    assert!(says(&h, "Middle") && says(&h, "Zebra") && !says(&h, "Alpine"));
    // Enter, meant for the row, does not agree to it.
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(h.state().sessions.chats()?.bots()?.len(), 4);
    Ok(())
}

#[test]
fn bots_are_marked_read_and_unread_and_muted_from_the_row_and_together() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [alpine, middle, zebra]) = three(root.path())?;
    let chats = h.state().sessions.chats()?;
    menu(&mut h, "Zebra");
    // Nothing of it has ended, so there is nothing to read.
    assert!(h.query_by_label("Mark Unread").is_none());
    h.key_press(Key::Escape);
    for bot in [alpine, middle] {
        let home = chats.open_bot_thread(bot, HOME)?;
        turn(root.path(), home, "completed")?;
    }
    let unread = |h: &Window| -> Vec<Uuid> {
        let rows = h.state().bot_list.rows.iter();
        let rows = rows.filter(|row| row.matches(Show::Unread));
        let mut unread: Vec<_> = rows.map(|row| row.bot.id).collect();
        unread.sort();
        unread
    };
    let mut both = vec![alpine, middle];
    both.sort();
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| unread(h) == both);
    click(&mut h, "Alpine", Modifiers::COMMAND);
    click(&mut h, "Zebra", Modifiers::SHIFT);
    menu(&mut h, "Zebra");
    pressed(&mut h, "Mark 2 Read");
    wait(&mut h, |h| unread(h).is_empty());
    menu(&mut h, "Middle");
    pressed(&mut h, "Mark Unread");
    wait(&mut h, |h| unread(h) == [middle]);

    click(&mut h, "Alpine", Modifiers::COMMAND);
    click(&mut h, "Zebra", Modifiers::COMMAND);
    menu(&mut h, "Zebra");
    h.get_by_label("Mark 1 Unread");
    pressed(&mut h, "Mute Notifications");
    let muted = |h: &Window, bot| h.state().settings.bots.notifications(bot).muted;
    assert!(muted(&h, alpine) && muted(&h, zebra) && !muted(&h, middle));
    let about = h.get_by_label("Zebra").accesskit_node().description();
    assert!(about.unwrap().contains("Notifications muted"));
    menu(&mut h, "Zebra");
    pressed(&mut h, "Unmute Notifications");
    assert!(!muted(&h, zebra));
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_bot_marked_as_read_has_no_open_chat_that_activity_calls_unread() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [_, middle, _]) = three(root.path())?;
    let home = h.state().sessions.chats()?.open_bot_thread(middle, HOME)?;
    turn(root.path(), home, "completed")?;
    let app = h.state_mut();
    let here = app.workspace.clone().unwrap();
    // Behind another tab, as the one in front is read by itself.
    let chat = Tab::Conversation(home, "Home".into());
    app.benches
        .insert(here, Tabs::new(vec![Tab::Browser, chat], 0));
    app.mark_items(&[ThreadKey::Chat(home)], false);
    app.bot_list.invalidate();
    wait(&mut h, |h| {
        let mut rows = h.state().bot_list.rows.iter();
        rows.any(|row| row.matches(Show::Unread)) && h.state().unread_threads() == 1
    });
    let ctx = h.ctx.clone();
    h.state_mut()
        .bot_action(&ctx, Ask::Read(vec![middle], true));
    wait(&mut h, |h| h.state().bot_list.change.is_none());
    assert_eq!(h.state().unread_threads(), 0);
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn marking_a_bots_chat_in_activity_marks_it_for_the_bot() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [_, middle, _]) = three(root.path())?;
    let home = h.state().sessions.chats()?.open_bot_thread(middle, HOME)?;
    turn(root.path(), home, "completed")?;
    let app = h.state_mut();
    let here = app.workspace.clone().unwrap();
    // Behind another tab, as the one in front is read by itself.
    let chat = Tab::Conversation(home, "Home".into());
    app.benches
        .insert(here, Tabs::new(vec![Tab::Browser, chat], 0));
    app.mark_items(&[ThreadKey::Chat(home)], false);
    app.bot_list.invalidate();
    let unread = |h: &Window| {
        let mut rows = h.state().bot_list.rows.iter();
        let bot = rows.any(|row| row.bot.id == middle && row.matches(Show::Unread));
        (bot, h.state().unread_threads())
    };
    wait(&mut h, |h| unread(h) == (true, 1));
    h.state_mut().activity_view = true;
    pressed(&mut h, "Thread list options");
    pressed(&mut h, "Mark all read");
    wait(&mut h, |h| unread(h) == (false, 0));
    // One mark for both, also the other way.
    let ctx = h.ctx.clone();
    h.state_mut()
        .mark_shown(&ctx, &[ThreadKey::Chat(home)], false);
    wait(&mut h, |h| unread(h) == (true, 1));
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn the_key_that_ends_a_syllable_does_not_save_a_bots_name() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [_, _, zebra]) = three(root.path())?;
    let chats = h.state().sessions.chats()?;
    h.state_mut().renaming_bot = Some((zebra, "Zebra ".into()));
    h.run_steps(3);
    crate::tests::end_syllable(&mut h);
    assert!(h.state().renaming_bot.is_some());
    assert_eq!(chats.bot(zebra)?.role.name, "Zebra");
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state().renaming_bot.is_none());
    assert!(chats.bot(zebra)?.role.name.contains('한'));
    Ok(())
}

#[test]
fn a_click_elsewhere_saves_a_bots_name_and_escape_gives_it_up() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [alpine, _, zebra]) = three(root.path())?;
    let chats = h.state().sessions.chats()?;
    let name = || chats.bot(zebra).unwrap().role.name;
    h.state_mut().renaming_bot = Some((zebra, " Okapi ".into()));
    h.run_steps(3);
    click(&mut h, "Alpine", Modifiers::NONE);
    assert_eq!(name(), "Okapi");
    assert!(h.state().renaming_bot.is_none());
    // The click does what it is for all the same.
    wait(&mut h, |h| match h.state().front_tab() {
        Some(Tab::Conversation(chat, _)) => chats.bot_of_chat(*chat).unwrap() == Some(alpine),
        _ => false,
    });
    h.state_mut().renaming_bot = Some((zebra, "Not this".into()));
    h.run_steps(3);
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().renaming_bot.is_none());
    h.state_mut().renaming_bot = Some((zebra, "  ".into()));
    h.run_steps(3);
    click(&mut h, "Middle", Modifiers::NONE);
    assert!(h.state().renaming_bot.is_none());
    assert_eq!(name(), "Okapi");
    Ok(())
}

#[test]
fn a_click_elsewhere_saves_the_syllable_that_is_still_typed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [_, _, zebra]) = three(root.path())?;
    h.state_mut().renaming_bot = Some((zebra, String::new()));
    h.run_steps(3);
    let typing = egui::ImeEvent::Preedit("한".into());
    let typing = [egui::ImeEvent::Enabled, typing].map(Event::Ime);
    h.input_mut().events.extend(typing);
    h.run_steps(2);
    click(&mut h, "Middle", Modifiers::NONE);
    let name = h.state().sessions.chats()?.bot(zebra)?.role.name;
    assert_eq!(name, "한");
    Ok(())
}

#[test]
fn a_renamed_bot_is_found_by_its_new_name_at_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [_, _, zebra]) = three(root.path())?;
    let ctx = h.ctx.clone();
    h.state_mut()
        .bot_action(&ctx, Ask::Rename(zebra, "Quokka".into()));
    // No frame has passed, so the list was not read again yet.
    let query = Query::new(Some("quokka"));
    let mut rows = h.state().bot_list.rows.iter();
    assert!(rows.any(|row| row.name_matches(&query)));
    Ok(())
}

#[test]
fn the_keys_an_input_method_ends_a_syllable_with_open_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [_, _, zebra]) = three(root.path())?;
    let chats = h.state().sessions.chats()?;
    chats.rename_bot(zebra, "제브라")?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.query_by_label("제브라").is_some());
    pressed(&mut h, "Search bots");
    let field = egui::Id::new("bot-search");
    let press = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let send = |h: &mut Window, events: Vec<Event>| {
        h.input_mut().events.extend(events);
        h.run_steps(3);
    };
    let ime = |text: &str| Event::Ime(egui::ImeEvent::Preedit(text.into()));
    send(&mut h, vec![Event::Ime(egui::ImeEvent::Enabled), ime("제")]);
    send(&mut h, vec![press(Key::ArrowDown)]);
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    let end = Event::Ime(egui::ImeEvent::Commit("제".into()));
    send(&mut h, vec![end, press(Key::Enter)]);
    assert_eq!(h.state().bot_list.search.as_deref(), Some("제"));
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    assert!(chats.list()?.is_empty());
    send(&mut h, vec![press(Key::Enter)]);
    assert_eq!(chats.bot_of_chat(chats.list()?[0].id)?, Some(zebra));
    Ok(())
}

#[test]
fn enter_opens_the_first_match_and_the_arrows_go_between_the_field_and_the_rows() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, [_, middle, zebra]) = three(root.path())?;
    let chats = h.state().sessions.chats()?;
    // Only its purpose says it, so it comes after the one that has it in its name.
    chats.rename_bot(zebra, "Release")?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.query_by_label("Release").is_some());
    pressed(&mut h, "Search bots");
    let field = egui::Id::new("bot-search");
    let focused = |h: &Window, id| h.ctx.memory(|m| m.has_focus(id));
    // Without a text, Enter opens nothing.
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert!(chats.list()?.is_empty());
    assert!(focused(&h, field));
    h.input_mut().events.push(Event::Text("RELEASE".into()));
    h.run_steps(3);
    assert!(h.query_by_label("Alpine").is_none());
    assert!(h.get_by_label("Release").rect().top() < h.get_by_label("Middle").rect().top());
    wait(&mut h, |h| says(h, "2 matches"));
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert!(focused(&h, row_id(zebra)));
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert!(focused(&h, row_id(middle)));
    key(&mut h, Modifiers::NONE, Key::ArrowUp);
    key(&mut h, Modifiers::NONE, Key::ArrowUp);
    assert!(focused(&h, field));
    key(&mut h, Modifiers::NONE, Key::Enter);
    let open = chats.list()?;
    assert_eq!(open.len(), 1);
    assert_eq!(chats.bot_of_chat(open[0].id)?, Some(zebra));
    // Escape on a result closes the search and stays on the bot.
    h.ctx.memory_mut(|m| m.request_focus(row_id(middle)));
    h.run_steps(2);
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().bot_list.search.is_none());
    assert!(focused(&h, row_id(middle)));
    h.get_by_label("Alpine");
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_search_finds_a_phrase_or_words_without_case_and_accents() {
    let finds = |typed: &str, text: &str| Query::new(Some(typed)).finds(text);
    for (typed, text) in [
        ("", "Anything"),
        ("rev eng", "Eng - Reviewer"),
        ("ENG  rev", "Eng - Reviewer"),
        ("viewer", "Eng - Reviewer"),
        ("cafe", "Watch the CAFE\u{301}"),
        ("CAFÉ", "watch the cafe"),
        ("하", "한국어 봇"),
        ("한국", "\u{1112}\u{1161}\u{11ab}\u{1100}\u{116e}\u{11a8}"),
        ("ΟΔΟΣ", "οδος"),
        // The next syllable has begun, and an accent alone is nothing to search for yet.
        ("한ㄱ", "한국어 봇"),
        ("´", "Anything"),
    ] {
        assert!(finds(typed, text), "{typed} in {text}");
    }
    for (typed, text) in [
        ("view eng", "Eng - Reviewer"),
        ("rev zebra", "Eng - Reviewer"),
        ("reviewr", "Eng - Reviewer"),
    ] {
        assert!(!finds(typed, text), "{typed} in {text}");
    }
}

#[test]
fn the_options_button_says_how_many_filters_are_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = three(root.path())?;
    h.get_by_label("Bot options");
    h.state_mut().settings.bots.hide_paused = true;
    h.run_steps(2);
    h.get_by_label("Bot options (1 filter active)");
    h.state_mut().settings.bots.show = Show::Working;
    h.run_steps(2);
    h.get_by_label("Bot options (2 filters active)");
    Ok(())
}
