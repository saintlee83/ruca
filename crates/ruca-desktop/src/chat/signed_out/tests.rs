use crate::chat::{Chat, Provider, Workspace, behavior::Behavior};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, Uuid, chat::signed_out::SignIn};
use std::{
    io,
    time::{Duration, Instant},
};

fn wait(h: &mut Harness<'_, Chat>, label: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    while h.query_by_label(label).is_none() {
        assert!(Instant::now() < until, "never showed {label:?}");
        h.state_mut().updated = None;
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::job::calm::settle(h);
}

#[test]
fn a_signed_out_chat_offers_the_sign_in_and_one_more_try() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("profile");
    let sessions = Store::at(&path)?;
    let chats = sessions.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(path.join("sessions/chats.sqlite3")).unwrap();
    let sid = Uuid::new_v4().to_string();
    let turn =
        "INSERT INTO turns(chat,session,state,prompt,error,created) VALUES(?,?,'failed','go',?,1)";
    let words = "Not logged in · Please run /login";
    let error = format!("Claude is not signed in. Run it.\n{words}");
    db.execute(turn, [&id.to_string(), &sid, &error]).unwrap();
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    let cwd = root.path().to_owned();
    let store = sessions.clone();
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 860.))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                let workspace = Workspace {
                    active: true,
                    drafts: None,
                    changed_files: true,
                    behavior: Behavior::default(),
                    cwd: &cwd,
                    files: None,
                    pictures: None,
                    peers: &[],
                };
                let mut look = Default::default();
                chat.show_styled(ui, &store, workspace, &mut width, &mut look, None);
            },
            chat,
        );
    wait(&mut h, &format!("Failed: {error}"));
    assert!(h.query_by_label("Sign in in a terminal…").is_none());

    db.execute_batch(&format!(
        "CREATE TABLE chat_signed_out(session TEXT PRIMARY KEY);
         INSERT INTO chat_signed_out VALUES('{sid}');"
    ))
    .unwrap();
    wait(&mut h, "Claude is not signed in");
    h.get_by_label(words);
    // The card says it once.
    assert!(h.query_by_label(&format!("Failed: {error}")).is_none());
    assert!(h.state().sign_in.is_none(), "nothing opens by itself");

    // What a click finds is handed on to the workbench, which opens the terminal.
    let sign_in = SignIn {
        argv: vec!["claude".into(), "auth".into(), "login".into()],
        variables: vec![],
    };
    let found = sign_in.clone();
    let ctx = h.ctx.clone();
    h.state_mut().signed_out.work = Some(crate::job::Job::start(&ctx, move || Ok(Some(found))));
    let until = Instant::now() + Duration::from_secs(60);
    while h.state().sign_in.is_none() {
        assert!(Instant::now() < until);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(h.state_mut().sign_in.take(), Some(sign_in));

    // Another message takes its place before the click arrives.
    wait(&mut h, "Try again");
    let next = Uuid::new_v4().to_string();
    db.execute(turn, [&id.to_string(), &next, "no"]).unwrap();
    h.state_mut().updated = Some(Instant::now());
    h.get_by_label("Try again").click();
    h.run_steps(2);
    let until = Instant::now() + Duration::from_secs(60);
    while h.query_by_label("Claude is not signed in").is_some() {
        assert!(Instant::now() < until);
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(chats.history(id, None, 5)?.len(), 2);
    Ok(())
}
