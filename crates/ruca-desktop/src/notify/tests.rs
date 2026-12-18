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
