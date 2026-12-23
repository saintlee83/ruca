//! No agent starts: a stand-in writes the turn that a real send would have made.
use super::*;
use crate::{
    bots::tests::{Window, pressed, setup, wait},
    tabs::Tab,
};
use egui_kittest::kittest::Queryable;
use rusqlite::{Connection, params};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Records the message, then fails as often as `failures` says.
fn stand_in(db: PathBuf, failures: usize) -> (Send, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let sent = count.clone();
    let send: Send = Arc::new(move |_, chat, text| {
        let db = Connection::open(&db).map_err(io::Error::other)?;
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,'Ready','completed',1)",
            params![chat.to_string(), Uuid::new_v4().to_string(), text],
        )
        .map_err(io::Error::other)?;
        if sent.fetch_add(1, Ordering::SeqCst) < failures {
            return Err(io::Error::other("The agent did not start."));
        }
        Ok(1)
    });
    (send, count)
}

fn database(h: &Window) -> PathBuf {
    let profile = h.state().store.profile_dir();
    profile.join("sessions/chats.sqlite3")
}

fn pick(h: &mut Window, bot: &str) {
    let role = egui::accesskit::Role::RadioButton;
    let pos = h.get_by_role_and_label(role, bot).rect().center();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
}

#[test]
fn the_message_names_the_folder_and_keeps_the_goal_as_the_owner_s_words() {
    let asked = message("/work/site", "Site\nfix", "  ship it ").unwrap();
    assert!(asked.starts_with("[Your owner handed you the workspace Site fix. "));
    assert!(asked.contains("Its path is /work/site; "));
    assert!(asked.ends_with("Your owner's words:\nship it"));
    let idle = message("/work/site", "Site", " ").unwrap();
    assert!(idle.contains("Run no commands."));
    assert!(!idle.contains("Your owner's words"));
    assert!(message("/work/a\nb", "Site", "").is_err());
}

#[test]
fn trying_again_sends_the_message_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, _, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let bot = chats.bot(one)?;
    let (send, count) = stand_in(database(&h), 1);
    let request = Uuid::new_v4();
    let go = |request| deliver(&chats, &bot, request, "Take it", Some("ask"), &send);
    assert!(go(request).is_err());
    let chat = go(request)?;
    assert_eq!(go(request)?, chat);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(chats.history(chat, None, 10)?.len(), 1);
    // Another hand-over is another chat.
    assert_ne!(go(Uuid::new_v4())?, chat);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn hand_overs_at_the_same_time_each_send_in_a_chat_of_their_own() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, _, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let bot = chats.bot(one)?;
    let (send, count) = stand_in(database(&h), 0);
    let go = |request, send| deliver(&chats, &bot, request, "Take it", None, send);
    // The first one has its chat and has sent nothing when the others ask for theirs.
    let late: Send = Arc::new(|_, _, _| Err(io::Error::other("Not yet.")));
    let first = Uuid::new_v4();
    assert!(go(first, &late).is_err());
    let blank = chats.start_bot_session(one, Uuid::new_v4())?.session_id;
    let second = go(Uuid::new_v4(), &send)?;
    let first = go(first, &send)?;
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert!(first != second && blank != first && blank != second);
    assert!(chats.history(blank, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn the_dialog_hands_the_workspace_to_the_picked_bot_only_on_the_click() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, b, one, two) = setup(root.path())?;
    let (send, count) = stand_in(database(&h), 0);
    let site = root.path().join("site");
    let app = h.state_mut();
    app.open_hand_over(site.clone(), "Site".into());
    app.bot_list.hand_over.as_mut().unwrap().send = send;
    h.run_steps(3);
    h.get_by_label("Hand Site to a bot");
    // Without a bot there is nobody to hand it to.
    pressed(&mut h, "Hand over");
    assert!(h.state().bot_list.hand_over.as_ref().unwrap().job.is_none());
    pick(&mut h, "Alpine");
    h.run_steps(5);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    pressed(&mut h, "Hand over");
    wait(&mut h, |h| h.state().bot_list.hand_over.is_none());
    wait(&mut h, |h| {
        matches!(h.state().front_tab(), Some(Tab::Conversation(..)))
    });
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(h.state().error, None);
    assert_eq!(h.state().workspace.as_deref(), Some(b.as_path()));
    let Some(Tab::Conversation(chat, _)) = h.state().front_tab() else {
        panic!("the bot's chat is not in front");
    };
    let chats = h.state().sessions.chats()?;
    assert_eq!(chats.bot_of_chat(*chat)?, Some(two));
    assert_ne!(chats.bot_of_chat(*chat)?, Some(one));
    let said = &chats.history(*chat, None, 1)?[0].prompt;
    assert!(said.contains(site.to_str().unwrap()), "{said}");
    Ok(())
}

#[test]
fn going_back_to_a_bot_that_was_told_opens_its_chat_and_tells_it_nothing_more() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, ..) = setup(root.path())?;
    let (send, count) = stand_in(database(&h), 2);
    let app = h.state_mut();
    app.open_hand_over(root.path().join("site"), "Site".into());
    app.bot_list.hand_over.as_mut().unwrap().send = send;
    h.run_steps(3);
    for bot in ["Zebra", "Alpine"] {
        pick(&mut h, bot);
        pressed(&mut h, "Hand over");
        wait(&mut h, |h| {
            let dialog = h.state().bot_list.hand_over.as_ref().unwrap();
            dialog.job.is_none() && dialog.error.is_some()
        });
    }
    pick(&mut h, "Zebra");
    pressed(&mut h, "Hand over");
    wait(&mut h, |h| {
        matches!(h.state().front_tab(), Some(Tab::Conversation(..)))
    });
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(h.state().workspace.as_deref(), Some(a.as_path()));
    Ok(())
}

#[test]
fn only_a_git_workspace_offers_hand_to_bot_and_only_with_bots_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let repo = root.path().join("site");
    std::fs::create_dir(&repo)?;
    let made = std::process::Command::new("git")
        .args(["init", "-q", "-b", "trunk"])
        .current_dir(&repo)
        .status()?;
    assert!(made.success());
    let (mut h, a, ..) = setup(root.path())?;
    let project = h.state().store.add(&repo)?;
    let path = project.path.clone();
    let app = h.state_mut();
    app.projects.push(project.clone());
    app.select_project(Some(project), Some(path.clone()));
    // Whether the menu of the lowest card of that name has the item.
    let offered = |h: &mut Window, card: &str| {
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        let card = h
            .get_all_by_role_and_label(egui::accesskit::Role::Button, card)
            .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .unwrap();
        let pos = card.rect().center();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerMoved(pos));
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(2);
        }
        h.get_by_label("Edit Details…");
        h.query_by_label("Hand to bot…").is_some()
    };
    wait(&mut h, |h| h.query_all_by_label("trunk").next().is_some());
    h.state_mut().settings.bots.enabled = false;
    assert!(!offered(&mut h, "trunk"));
    h.state_mut().settings.bots.enabled = true;
    assert!(offered(&mut h, "trunk"));
    h.get_by_label("Hand to bot…").click();
    h.run_steps(3);
    let dialog = h.state().bot_list.hand_over.as_ref().unwrap();
    assert_eq!((&dialog.path, dialog.name.as_str()), (&path, "trunk"));
    h.state_mut().bot_list.hand_over = None;

    let folder = h.state().projects.iter().find(|p| p.path == a).cloned();
    h.state_mut().select_project(folder, Some(a));
    assert!(!offered(&mut h, "alpha"));
    Ok(())
}
