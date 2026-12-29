use super::{
    super::{
        AgentList, NEWEST, PAGE, fixture,
        history_tests::{Panel, settle},
        rows, thousands,
    },
    *,
};
use crate::{right_sidebar::Activity, tests::window};
use eframe::egui::{self, Key};
use egui_kittest::kittest::Queryable;
use ruca_sessions::{Uuid, chat::Provider};
use std::{io, path::Path, time::Duration};

/// Puts `oldest` first and then as many chats in `folder` as are listed.
fn many(root: &Path, first: Uuid, oldest: &[(Uuid, &str)]) -> rusqlite::Result<()> {
    let mut db = rusqlite::Connection::open(root.join("state/sessions/chats.sqlite3"))?;
    let tx = db.transaction()?;
    let said = |chat: &str, text: &str, at: usize| {
        tx.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'completed',?)",
            (chat, Uuid::new_v4().to_string(), text, at as i64),
        )
    };
    for (at, (chat, title)) in oldest.iter().enumerate() {
        said(&chat.to_string(), title, at)?;
    }
    for n in 0..NEWEST {
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO chats(id,cwd,provider,created)
             SELECT ?1,cwd,provider,1 FROM chats WHERE id=?2",
            [&id, &first.to_string()],
        )?;
        said(&id, &format!("Filler {n}"), 1000 + n)?;
    }
    tx.commit()
}

#[test]
fn a_chat_too_old_for_the_list_is_found_by_its_title_and_the_limit_is_told() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let cwd = h.state().workspace.clone().unwrap();
    let other = temp.path().join("other");
    std::fs::create_dir(&other)?;
    let store = h.state().sessions.clone();
    let chats = store.chats()?;
    let old = chats.create(&cwd, Provider::Claude)?;
    let twin = chats.create(&cwd, Provider::Claude)?;
    let first = chats.create(&other, Provider::Codex)?;
    let oldest = [(old, "Price rule"), (twin, "Price list")];
    many(temp.path(), first, &oldest).map_err(io::Error::other)?;
    h.state_mut().activity = Activity::Agents;
    h.state_mut().agent_list.everywhere = true;
    settle(&mut h);
    let line =
        "Of Ruca's 2,003 chats, only the newest 2,000 are read. Type a title to find an older one.";
    h.get_by_label(line);
    h.get_by_label("25 of 2,000 sessions");

    let shown = |h: &Panel, title: &str| h.query_by_label(title).is_some();
    h.state_mut().agent_search = "PRICE".into();
    settle(&mut h);
    assert!(shown(&h, "Price rule") && shown(&h, "Price list") && !shown(&h, line));
    // The row that is marked stays so while the list is read again and a chat comes in.
    let field = egui::Id::new("agent-search");
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.run_steps(2);
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert!(h.state().agent_list.keys.marks(old));
    fixture(&store, &other, Provider::Claude, "New price", 9)?;
    h.state_mut().agent_list.read = None;
    settle(&mut h);
    assert!(shown(&h, "New price") && shown(&h, "Price rule"));
    assert!(h.state().agent_list.keys.marks(old));

    // With the search of messages on, a title that no message has is found too, once.
    let named = ruca_sessions::chat::titles::Change::Rename("Rebate for May".into());
    chats.change_title(twin, 0, named)?;
    chats.configure_vault_search(true)?;
    h.state_mut().agent_list.again();
    h.state_mut().agent_search = "rebate".into();
    settle(&mut h);
    assert!(shown(&h, "Rebate for May"));
    h.state_mut().agent_search = "price".into();
    settle(&mut h);
    assert_eq!(h.state().agent_list.results.rows.len(), 3);
    assert_eq!(h.query_all_by_label("Price rule").count(), 1);
    h.get_by_label("Price rule").click();
    h.run_steps(3);
    assert_eq!(h.state().chat_panes[&cwd].conversation(), Some(old));
    h.state_mut().agent_search.clear();
    h.run_steps(3);
    assert!(h.state().agent_list.older.rows.is_empty());
    h.get_by_label(
        "Of Ruca's 2,004 chats, only the newest 2,000 are read. Type a title to find an older one.",
    );
    Ok(())
}

#[test]
fn a_title_among_the_messages_found_follows_them() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let cwd = h.state().workspace.clone().unwrap();
    let store = h.state().sessions.clone();
    let chats = store.chats()?;
    fixture(&store, &cwd, Provider::Claude, "A discount for all", 1)?;
    let named = chats.create(&cwd, Provider::Claude)?;
    let title = ruca_sessions::chat::titles::Change::Rename("Discount rules".into());
    chats.change_title(named, 0, title)?;
    chats.configure_vault_search(true)?;
    h.state_mut().activity = Activity::Agents;
    h.state_mut().agent_search = "discount".into();
    settle(&mut h);
    assert_eq!(h.state().agent_list.results.rows.len(), 1);
    h.get_by_label("2 results · Most relevant");
    let top = |label: &str| h.get_by_label(label).rect().top();
    assert!(top("A discount for all") < top("Discount rules"));
    Ok(())
}

#[test]
fn a_marked_row_stays_listed_when_newer_ones_push_it_off_the_page() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let cwd = h.state().workspace.clone().unwrap();
    let store = h.state().sessions.clone();
    let mut last = Uuid::nil();
    for n in (0..PAGE).rev() {
        last = fixture(&store, &cwd, Provider::Claude, &format!("Row {n}"), n as u8)?;
    }
    h.state_mut().activity = Activity::Agents;
    settle(&mut h);
    h.ctx
        .memory_mut(|m| m.request_focus(egui::Id::new("agent-search")));
    h.run_steps(2);
    for _ in 1..PAGE {
        h.key_press(Key::ArrowDown);
        h.run_steps(1);
    }
    assert!(h.state().agent_list.keys.marks(last));
    fixture(&store, &cwd, Provider::Claude, "Newer", 59)?;
    h.state_mut().agent_list.read = None;
    settle(&mut h);
    assert_eq!(h.state().agent_list.rows.len(), PAGE + 1);
    assert!(h.state().agent_list.keys.marks(last));
    Ok(())
}

#[test]
fn show_more_goes_on_after_a_marked_row_beyond_the_page() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    h.set_size(egui::vec2(1500., 2400.));
    let cwd = h.state().workspace.clone().unwrap();
    let store = h.state().sessions.clone();
    for n in 0..56 {
        fixture(&store, &cwd, Provider::Claude, &format!("Row {n}"), n)?;
    }
    h.state_mut().activity = Activity::Agents;
    h.state_mut().agent_list.shown = 56;
    settle(&mut h);
    h.ctx
        .memory_mut(|m| m.request_focus(egui::Id::new("agent-search")));
    h.run_steps(2);
    for _ in 1..52 {
        h.key_press(Key::ArrowDown);
        h.run_steps(1);
    }
    // As after a change in View options.
    h.state_mut().agent_list.shown = PAGE;
    h.run_steps(3);
    h.get_by_label("52 of 56 sessions");
    h.get_by_label("Show more sessions").click();
    h.run_steps(3);
    h.get_by_label("56 of 56 sessions");
    Ok(())
}

fn wait(mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(4));
    }
}

#[test]
fn the_list_is_read_again_only_when_something_was_written() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::at(&temp.path().join("profile"))?;
    fixture(&store, temp.path(), Provider::Claude, "One", 1)?;
    let ctx = Context::default();
    let mut list = AgentList::default();
    let read = |list: &mut AgentList| {
        // As after ten seconds.
        list.read = None;
        wait(|| {
            assert!(list.refresh(&ctx, &store, temp.path(), false).is_none());
            list.job.is_none()
        });
    };
    read(&mut list);
    assert_eq!(list.rows.len(), 1);
    list.rows[0].title = "As first read".into();
    read(&mut list);
    assert_eq!(list.rows[0].title, "As first read");

    fixture(&store, temp.path(), Provider::Claude, "Two", 2)?;
    read(&mut list);
    let titles: Vec<_> = list.rows.iter().map(|row| row.title.as_str()).collect();
    assert_eq!(titles, ["Two", "One"]);
    list.rows[0].title = "As then read".into();
    // Another scope is not what was read, and Refresh reads in any case.
    list.everywhere = true;
    read(&mut list);
    assert_eq!(list.rows[0].title, "Two");
    Ok(())
}

#[test]
fn chats_that_were_set_aside_leave_the_list() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::at(&temp.path().join("profile"))?;
    fixture(&store, temp.path(), Provider::Claude, "Damaged", 1)?;
    let ctx = Context::default();
    let mut list = AgentList::default();
    let read = |list: &mut AgentList| {
        list.read = None;
        wait(|| {
            assert!(list.refresh(&ctx, &store, temp.path(), false).is_none());
            list.job.is_none()
        });
    };
    read(&mut list);
    assert_eq!(list.rows.len(), 1);
    // As the recovery does, which has an empty file begun in its place.
    crate::chat::shared_connection(&ctx).lock().close();
    drop(Store::at(&temp.path().join("new"))?.chats()?);
    let file = |profile: &str, end: &str| {
        let name = format!("{profile}/sessions/chats.sqlite3{end}");
        temp.path().join(name)
    };
    for end in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(file("profile", end));
    }
    std::fs::rename(file("new", ""), file("profile", ""))?;
    read(&mut list);
    assert!(list.rows.is_empty());
    Ok(())
}

#[test]
fn an_answer_to_an_earlier_title_is_not_taken_for_the_later_one() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::at(&temp.path().join("profile"))?;
    fixture(&store, temp.path(), Provider::Claude, "Apple", 1)?;
    let pear = fixture(&store, temp.path(), Provider::Claude, "Pear", 2)?;
    let ctx = Context::default();
    // Started by hand, as one look can both start the job and take its answer.
    let chats = store.chats()?;
    let job = Job::start(&ctx, move || {
        let every = json!({"unlimited": true});
        Ok(rows(&chats.vault_titled(every, Some("apple"))?.0))
    });
    let mut older = Older {
        title: "apple".into(),
        job: Some(job),
        ..Default::default()
    };
    // Its answer is there by now, and nobody takes it.
    std::thread::sleep(Duration::from_millis(300));
    older.update(&ctx, &store, "pear", &[]);
    assert!(older.rows.is_empty() && older.loading());
    wait(|| {
        older.update(&ctx, &store, "pear", &[]);
        !older.loading()
    });
    let found: Vec<_> = older.rows.iter().map(|row| row.chat).collect();
    assert_eq!(found, [pear]);
    // What the list has itself by now is not there twice.
    let listed = older.rows.clone();
    older.again(&listed);
    assert!(older.rows.is_empty());
    older.update(&ctx, &store, "", &[]);
    assert!(!older.loading());
    Ok(())
}

#[test]
fn numbers_are_written_in_groups_of_three() {
    let numbers = [0, 999, 2000, 1234567].map(thousands);
    assert_eq!(numbers, ["0", "999", "2,000", "1,234,567"]);
}
