use super::*;
use crate::{
    chat::{Pending, Provider},
    job::Job,
    shortcuts::Command,
    tests::window,
};
use eframe::egui::{self, Key, Modifiers, accesskit::Role};
use egui_kittest::kittest::Queryable;
use std::{io, time::Duration};

type Window = egui_kittest::Harness<'static, Desktop>;

fn draft(app: &Desktop) -> Uuid {
    let Some(Tab::Draft(id)) = app.front_tab() else {
        panic!("expected a new draft")
    };
    *id
}

fn plus(h: &mut Window) -> Uuid {
    h.get_by_label("New tab").click();
    h.run_steps(2);
    // The menu follows the legacy Chat tab in the accessibility tree.
    h.get_all_by_role_and_label(Role::Button, "Chat")
        .last()
        .unwrap()
        .click();
    h.run_steps(3);
    draft(h.state())
}

fn type_text(h: &mut Window, text: &str) {
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(2);
}

fn reopen(h: &mut Window) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
    h.run_steps(3);
}

// Use the real background receipt channel with a local store fixture. No agent is launched.
fn sending(ctx: &egui::Context, typed: &str, result: io::Result<Uuid>) -> Option<Pending> {
    Some(Pending {
        conversation: None,
        typed: Some(typed.into()),
        reply: None,
        request: Job::start(ctx, move || result),
    })
}

fn wait_for_receipt(h: &mut Window, draft: Uuid) {
    let path = h.state().workspace.clone().unwrap();
    for _ in 0..6_000 {
        h.run_steps(1);
        let tabs = &h.state().benches[&path];
        if tabs
            .chat_drafts
            .get(&draft)
            .is_none_or(|chat| chat.pending.is_none())
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("draft did not receive its send result");
}

#[test]
fn plus_opens_independent_focused_drafts_and_leaves_the_current_chat_intact() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let history = h.state().sessions.chats()?.create(&path, Provider::Codex)?;
    let chat = h.state_mut().chat_panes.get_mut(&path).unwrap();
    chat.open(history);
    chat.add_to_composer("original");
    h.run_steps(2);
    let first = plus(&mut h);
    type_text(&mut h, "first draft");
    let photo = root.path().join("one.png");
    image::RgbaImage::new(2, 2).save(&photo).unwrap();
    let ctx = h.ctx.clone();
    let chat = h
        .state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .chat_drafts
        .get_mut(&first)
        .unwrap();
    assert_eq!(chat.composer(), "first draft");
    chat.pictures.pick(&ctx, [photo])?;
    let second = plus(&mut h);
    assert_ne!(first, second);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    type_text(&mut h, "second draft");
    let app = h.state();
    let tabs = &app.benches[&path];
    assert_eq!(tabs.chat_drafts[&second].composer(), "second draft");
    assert_eq!(tabs.chat_drafts[&second].conversation(), None);
    assert!(tabs.chat_drafts[&second].pictures.is_empty());
    assert_eq!(tabs.chat_drafts[&first].composer(), "first draft");
    assert!(!tabs.chat_drafts[&first].pictures.is_empty());
    assert_eq!(app.chat_panes[&path].composer(), "original");
    assert_eq!(app.chat_panes[&path].conversation(), Some(history));
    assert_eq!(app.sessions.chats()?.list()?.len(), 1);

    let close = format!("Close {}", tabs.title(tabs.front));
    h.get_all_by_label(&close).last().unwrap().click();
    h.run_steps(2);
    assert_eq!(draft(h.state()), first);
    reopen(&mut h);
    assert_eq!(draft(h.state()), second);
    assert_eq!(
        h.state().benches[&path].chat_drafts[&second].composer(),
        "second draft"
    );

    // Cycle through all chat variants, skipping the workspace browser.
    let app = h.state_mut();
    app.benches
        .get_mut(&path)
        .unwrap()
        .reveal(Tab::Conversation(history, String::new()));
    app.run_command(&ctx, Command::NextSameType);
    assert!(matches!(app.front_tab(), Some(Tab::Chat)));
    app.run_command(&ctx, Command::NextSameType);
    assert_eq!(draft(app), first);
    app.run_command(&ctx, Command::NextSameType);
    assert_eq!(draft(app), second);
    app.run_command(&ctx, Command::NextSameType);
    assert!(matches!(app.front_tab(), Some(Tab::Conversation(saved, _)) if *saved == history));
    app.run_command(&ctx, Command::NextSameType);
    h.run_steps(3);
    h.get_by_label("New conversation").click();
    h.run_steps(3);
    let third = draft(h.state());
    assert!(third != first && third != second);
    assert_eq!(h.state().chat_panes[&path].composer(), "original");
    assert_eq!(h.state().sessions.chats()?.list()?.len(), 1);
    Ok(())
}

#[test]
fn landing_restores_the_empty_tab_identity_without_persisting_composer_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    h.state().sessions.chats()?.create(&path, Provider::Codex)?;
    h.state_mut().benches.get_mut(&path).unwrap().list.clear();
    h.run_steps(2);
    h.get_by_label("Chat").click();
    h.run_steps(3);
    let id = draft(h.state());
    type_text(&mut h, "private unfinished text");
    let ctx = h.ctx.clone();
    assert_eq!(
        h.state().benches[&path].chat_drafts[&id].composer(),
        "private unfinished text"
    );
    h.state_mut().save_state(&ctx);
    let profile = root.path().join("state");
    assert!(
        !std::fs::read_to_string(profile.join("desktop.json"))?.contains("private unfinished text")
    );
    let mut saved = h.state().snapshot(&ctx);
    saved
        .workspaces
        .get_mut(path.to_str().unwrap())
        .unwrap()
        .tabs
        .push(crate::state::SavedTab::Draft(id));
    saved.store(&profile)?;
    let mut reopened = Desktop::new(ruca_workspace::Store::new(profile))?;
    assert_eq!(draft(&reopened), id);
    assert!(matches!(reopened.benches[&path].list[1], Tab::Draft(other) if other != id));
    let chat = reopened
        .benches
        .get_mut(&path)
        .unwrap()
        .chat_draft(id, &reopened.installed_agents);
    chat.load(&reopened.sessions, &path)?;
    assert_eq!(chat.conversation(), None);
    assert_eq!(chat.composer(), "");
    assert_eq!(reopened.sessions.chats()?.list()?.len(), 1);
    Ok(())
}

#[test]
fn split_first_send_moves_the_pane_with_its_color_position_and_group() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.open_chat_draft(path.clone())
        .start_with(Provider::Claude, None, None, "one".into());
    let left = draft(app);
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.move_to_group(1, true, false, false);
    app.open_chat_draft_in_group(path.clone(), true).start_with(
        Provider::Codex,
        Some("chosen".into()),
        Some("full-access".into()),
        "two".into(),
    );
    let right = draft(app);
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.pin(tabs.front);
    tabs.colors
        .insert(Tab::Draft(right).key(), "#123456".into());
    let at = tabs.front;
    tabs.titles
        .insert(tabs.list[at].key(), "Release notes".into());
    let other = tabs.index_of(&Tab::Draft(left).key()).unwrap();
    tabs.focus(other);
    let fronts = tabs.group_fronts();
    assert_eq!(fronts, Some((other, at)));
    assert!(app.sessions.chats()?.list()?.is_empty());
    h.run_steps(3);
    assert_eq!(h.get_all_by_label("Send").count(), 2);
    // Both panes are new. Only the group in front should claim the keyboard.
    type_text(&mut h, " left");
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let id = app.sessions.chats()?.create(&path, Provider::Codex)?;
    let chat = app
        .benches
        .get_mut(&path)
        .unwrap()
        .chat_drafts
        .get_mut(&right)
        .unwrap();
    assert_eq!(chat.model.as_deref(), Some("chosen"));
    assert_eq!(chat.composer(), "two");
    chat.pending = sending(&ctx, "two", Ok(id));
    wait_for_receipt(&mut h, right);
    type_text(&mut h, "!");
    let app = h.state();
    let tabs = &app.benches[&path];
    assert_eq!(draft(app), left);
    assert_eq!(tabs.group_fronts(), fronts);
    assert_eq!(tabs.chat_drafts[&left].composer(), "one left!");
    assert!(!tabs.chat_drafts.contains_key(&right));
    assert!(at < tabs.pinned);
    assert!(matches!(tabs.list[at], Tab::Conversation(saved, _) if saved == id));
    assert_eq!(tabs.colors[&tabs.list[at].key()], "#123456");
    assert!(!tabs.colors.contains_key(&Tab::Draft(right).key()));
    assert_eq!(tabs.title(at), "Release notes");
    assert!(!tabs.titles.contains_key(&Tab::Draft(right).key()));
    assert_eq!(app.conversations[&id].conversation(), Some(id));
    assert_eq!(app.conversations[&id].composer(), "");
    Ok(())
}

#[test]
fn a_closed_draft_receives_its_own_success_or_failure_before_reopening() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    let id = h.state().sessions.chats()?.create(&path, Provider::Codex)?;
    for success in [true, false] {
        let app = h.state_mut();
        let chat = app.open_chat_draft(path.clone());
        chat.add_to_composer("keep on failure");
        chat.pending = sending(
            &ctx,
            "keep on failure",
            if success {
                Ok(id)
            } else {
                Err(io::Error::other("refused"))
            },
        );
        let key = draft(app);
        let tabs = app.benches.get_mut(&path).unwrap();
        tabs.colors.insert(Tab::Draft(key).key(), "#123456".into());
        tabs.pin(tabs.front);
        let old = tabs.close(tabs.front);
        tabs.remember_closed(old);
        let original = tabs.front().unwrap().key();
        wait_for_receipt(&mut h, key);
        assert_eq!(h.state().front_tab().unwrap().key(), original);
        reopen(&mut h);
        let app = h.state();
        let tabs = &app.benches[&path];
        assert!(tabs.front < tabs.pinned);
        assert_eq!(tabs.colors[&tabs.front().unwrap().key()], "#123456");
        if success {
            assert!(matches!(app.front_tab(), Some(Tab::Conversation(saved, _)) if *saved == id));
            assert!(!tabs.chat_drafts.contains_key(&key));
        } else {
            assert_eq!(draft(app), key);
            assert_eq!(tabs.chat_drafts[&key].composer(), "keep on failure");
            assert_eq!(tabs.chat_drafts[&key].error.as_deref(), Some("refused"));
        }
    }
    Ok(())
}

#[test]
fn selecting_a_provider_updates_only_the_active_draft_and_its_label() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    for text in ["one", "two"] {
        let chat = app.open_chat_draft(path.clone());
        chat.providers = Some(vec![Provider::Codex, Provider::Claude]);
        chat.start_with(
            Provider::Codex,
            Some("codex-model".into()),
            None,
            text.into(),
        );
    }
    h.run_steps(3);
    // The provider is in the toolbar, above model and permission options.
    h.get_all_by_role(Role::ComboBox).next().unwrap().click();
    h.run_steps(2);
    h.get_by_label("Claude").click();
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    let second = draft(h.state());
    let Tab::Draft(first) = tabs.list[tabs.front - 1] else {
        panic!("missing first draft")
    };
    assert_eq!(tabs.title(tabs.front - 1), "Codex Chat");
    assert_eq!(tabs.title(tabs.front), "Claude Chat");
    assert_eq!(
        tabs.chat_drafts[&first].model.as_deref(),
        Some("codex-model")
    );
    assert_eq!(tabs.chat_drafts[&first].composer(), "one");
    assert_eq!(tabs.chat_drafts[&second].model, None);
    assert_eq!(tabs.chat_drafts[&second].composer(), "two");
    assert_eq!(tabs.chat_drafts[&second].tab_agent(), Some("claude"));
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn opening_history_before_the_first_receipt_keeps_one_session_and_its_newer_input() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let id = app.sessions.chats()?.create(&path, Provider::Codex)?;
    app.open_chat_draft(path.clone()).pending = sending(&ctx, "", Ok(id));
    let owner = draft(app);
    let tabs = app.benches.get_mut(&path).unwrap();
    let count = tabs.list.len();
    tabs.reveal(Tab::Conversation(id, "existing".into()));
    app.conversations
        .entry(id)
        .or_insert_with(|| Chat::of(id))
        .add_to_composer("new input");
    wait_for_receipt(&mut h, owner);
    let app = h.state();
    let tabs = &app.benches[&path];
    assert_eq!(tabs.list.len(), count);
    assert!(matches!(app.front_tab(), Some(Tab::Conversation(open, _)) if *open == id));
    assert!(tabs.chat_drafts.is_empty());
    assert_eq!(app.conversations[&id].composer(), "new input");
    Ok(())
}

#[test]
fn focus_review_rechecks_a_pending_composer_after_a_hidden_receipt() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let path = h.state().workspace.clone().unwrap();
    let a = plus(&mut h);
    type_text(&mut h, "kept");
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let pending = Pending {
        conversation: None,
        typed: Some("kept".into()),
        reply: None,
        request: Job::start(&h.ctx, move || {
            rx.recv_timeout(Duration::from_secs(10))
                .map_err(io::Error::other)?;
            Err(io::Error::other("fixture rejected the request"))
        }),
    };
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .chat_drafts
        .get_mut(&a)
        .unwrap()
        .pending = Some(pending);
    h.run_steps(2);
    assert!(
        h.state().benches[&path].chat_drafts[&a]
            .composer_input
            .is_none()
    );
    let b = plus(&mut h);
    tx.send(()).unwrap();
    wait_for_receipt(&mut h, a);
    assert!(
        h.state().benches[&path].chat_drafts[&a]
            .composer_input
            .is_none()
    );
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::OpenBracket);
    h.run_steps(4);
    assert_eq!(draft(h.state()), a);
    assert!(
        h.state().benches[&path].chat_drafts[&a]
            .composer_input
            .is_some()
    );
    type_text(&mut h, "!");
    let drafts = &h.state().benches[&path].chat_drafts;
    assert_eq!(drafts[&a].composer(), "kept!");
    assert!(drafts[&b].composer().is_empty());
    Ok(())
}

#[test]
fn a_closed_chat_tab_lets_go_of_its_transcript_and_reopens_as_it_was() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let chats = h.state().sessions.chats()?;
    let id = chats.create(&path, Provider::Codex)?;
    chats.create(&path, Provider::Codex)?;
    let db = root.path().join("state/sessions/chats.sqlite3");
    rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created)
             VALUES(?,?,'the question','the answer','completed',1)",
            [id.to_string(), Uuid::new_v4().to_string()],
        )
        .unwrap();
    let open = |h: &mut Window| {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.reveal(Tab::Conversation(id, "the question".into()));
        h.run_steps(4);
        h.get_by_label("the answer");
    };
    open(&mut h);
    let chat = h.state_mut().conversations.get_mut(&id).unwrap();
    chat.add_to_composer("unsent words");
    assert_eq!(chat.list.len(), 2);

    // Behind another tab it keeps everything.
    h.state_mut().benches.get_mut(&path).unwrap().focus(0);
    h.run_steps(3);
    assert_eq!(h.state().conversations[&id].turns.len(), 1);
    open(&mut h);

    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.close(tabs.front);
    h.run_steps(3);
    let chat = &h.state().conversations[&id];
    assert!(chat.turns.is_empty());
    assert_eq!(chat.list.len(), 1);
    assert_eq!(chat.title().as_deref(), Some("the question"));
    open(&mut h);
    assert_eq!(h.state().conversations[&id].composer(), "unsent words");
    Ok(())
}
