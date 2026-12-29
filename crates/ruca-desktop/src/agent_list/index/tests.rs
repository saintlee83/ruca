use super::super::{
    fixture,
    history_tests::{Panel, settle},
};
use crate::{Page, right_sidebar::Activity, settings::Pane, tests::window};
use egui_kittest::kittest::Queryable;
use ruca_sessions::chat::Provider;
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

const MISSING: &str = "Ruca's chats are still being indexed. More matches can follow.";

/// A window with more to index than one step takes in: the search is on, and "oldest" is not
/// indexed yet.
fn behind(root: &Path) -> io::Result<Panel> {
    let h = window(root)?;
    let cwd = h.state().workspace.clone().unwrap();
    let store = &h.state().sessions;
    for (second, word) in ["oldest", "middle", "newest"].iter().enumerate() {
        fixture(store, &cwd, Provider::Codex, word, second as u8)?;
    }
    open(root)?
        .execute("UPDATE turns SET answer=?", ["x ".repeat(700_000)])
        .map_err(io::Error::other)?;
    let status = store.chats()?.configure_vault_search(true)?;
    assert_eq!(status["phase"], "indexing");
    Ok(h)
}

fn open(root: &Path) -> io::Result<rusqlite::Connection> {
    rusqlite::Connection::open(root.join("state/sessions/chats.sqlite3")).map_err(io::Error::other)
}

/// Holds the write lock, so that the work on the index stands still, and the window must not.
fn hold(root: &Path) -> io::Result<rusqlite::Connection> {
    let db = open(root)?;
    db.busy_timeout(Duration::from_secs(60))
        .map_err(io::Error::other)?;
    db.execute_batch("BEGIN IMMEDIATE")
        .map_err(io::Error::other)?;
    Ok(db)
}

fn until(h: &mut Panel, there: impl Fn(&Panel) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !there(h) {
        assert!(Instant::now() < deadline, "that never came");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(8));
    }
}

#[test]
fn an_unfinished_index_goes_on_by_itself_and_the_panel_says_so_meanwhile() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = behind(temp.path())?;
    let held = hold(temp.path())?;
    h.state_mut().activity = Activity::Agents;
    until(&mut h, |h| h.state().agent_list.index.building());
    h.run_steps(1);
    h.get_by_label("Titles, and inside Ruca's chats · indexing 0%");
    // A title is found as ever, and nobody says that there is nothing else.
    until(&mut h, |h| h.state().agent_list.rows.len() == 3);
    h.state_mut().agent_search = "Task 1".into();
    h.run_steps(2);
    h.get_by_label("Task 1");
    h.get_by_label(MISSING);
    h.state_mut().agent_search = "oldest".into();
    h.run_steps(2);
    h.get_by_label(MISSING);
    assert!(h.query_by_label("No matching sessions to show.").is_none());

    held.execute_batch("ROLLBACK").map_err(io::Error::other)?;
    drop(held);
    settle_errors(&mut h);
    assert!(h.query_by_label(MISSING).is_none());
    h.get_by_label("Titles, and inside Ruca's chats · 6 msgs");
    assert_eq!(h.state().agent_list.results.rows.len(), 1);
    let status = h.state().sessions.chats()?.vault_search_status()?;
    assert_eq!(status["phase"], "current");
    Ok(())
}

/// Settles, also when a search met the lock for too long and has to be asked again.
fn settle_errors(h: &mut Panel) {
    until(h, |h| !h.state().agent_list.loading());
    if h.query_by_label("Retry search").is_some() {
        h.get_by_label("Retry search").click();
    }
    settle(h);
}

#[test]
fn settings_say_how_far_it_is_and_turn_it_off_meanwhile() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = behind(temp.path())?;
    h.set_size(eframe::egui::vec2(1200., 3000.));
    let held = hold(temp.path())?;
    h.state_mut().page = Page::Settings;
    h.state_mut().settings_pane = Pane::Agents;
    until(&mut h, |h| h.state().agent_list.index.building());
    h.run_steps(1);
    h.get_by_label("This computer · indexing 0%. Until that is done, a search can miss messages.");
    held.execute_batch("ROLLBACK").map_err(io::Error::other)?;
    drop(held);
    h.get_by_label(super::super::INSIDE).click();
    h.run_steps(1);
    assert_eq!(h.state().agent_list.index.on(), Some(false));
    until(&mut h, |h| !h.state().agent_list.index.loading());
    let index = &h.state().agent_list.index;
    assert!(
        !index.searched() && index.error.is_none(),
        "{:?}",
        index.error
    );
    h.run_steps(1);
    h.get_by_label("This computer · 0 msgs indexed");
    assert!(!h.state().sessions.chats()?.search_status()?.initialized);
    Ok(())
}

#[test]
fn after_a_failure_nothing_is_tried_again_before_the_user_says_so() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = behind(temp.path())?;
    h.state_mut().agent_list.index.error = Some("The disk is full".into());
    h.state_mut().activity = Activity::Agents;
    until(&mut h, |h| h.query_by_label("The disk is full").is_some());
    settle(&mut h);
    let phase = |h: &Panel| -> io::Result<_> {
        Ok(h.state().sessions.chats()?.vault_search_status()?["phase"].clone())
    };
    assert_eq!(phase(&h)?, "indexing");
    h.get_by_label("Try again").click();
    h.run_steps(2);
    settle(&mut h);
    assert_eq!(phase(&h)?, "current");
    assert!(h.query_by_label("The disk is full").is_none());
    Ok(())
}

#[test]
fn what_is_left_of_an_index_that_was_turned_off_goes_when_the_panel_opens() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = behind(temp.path())?;
    // As when Ruca was closed while it removed a large one.
    let db = open(temp.path())?;
    db.execute_batch(
        "UPDATE chat_search_control SET enabled=0;
         DROP TRIGGER chat_search_insert; DROP TRIGGER chat_search_update;
         DROP TRIGGER chat_search_delete; DROP TABLE chat_search_dirty;
         ALTER TABLE chat_search_fts RENAME TO chat_search_gone_1;",
    )
    .map_err(io::Error::other)?;
    h.state_mut().activity = Activity::Agents;
    let left = || {
        let sql = "SELECT count(*) FROM sqlite_schema WHERE name GLOB 'chat_search_gone_*'";
        db.query_row(sql, [], |r| r.get::<_, u64>(0)).unwrap()
    };
    until(&mut h, |_| left() == 0);
    settle(&mut h);
    h.get_by_label("Titles only · search off");
    assert!(!h.state().agent_list.index.building());
    Ok(())
}
