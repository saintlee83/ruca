use super::HINT;
use crate::chat::{Chat, Provider, Store};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, accesskit::Role};
use egui_kittest::{
    Harness, Node,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::{
    Uuid,
    chat::queued::{EditAction, Queued},
};
use std::{io, path::Path, time::Duration};

type Window = Harness<'static, Chat>;

const FIELD: &str = "a field beside the chat";

/// A chat with `texts` in its queue. That of a `failed` turn waits for the user.
fn window(root: &Path, turn: &str, texts: &[&str]) -> io::Result<(Store, Uuid, Window)> {
    beside(root, turn, texts, 0.0)
}

/// The same, with a text field of something else left of the chat, if it has a width.
fn beside(
    root: &Path,
    turn: &str,
    texts: &[&str],
    field: f32,
) -> io::Result<(Store, Uuid, Window)> {
    let sessions = Store::at(&root.join("profile"))?;
    let chats = sessions.chats()?;
    let id = chats.create(root, Provider::Codex)?;
    let db = rusqlite::Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    // Without a worker, a turn that is not new counts as ended.
    let sent = if turn == "running" {
        4_102_444_800_000_u64
    } else {
        1
    };
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created,finished) VALUES(?,?,?,'go',?,2)",
        rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), turn, sent],
    )
    .unwrap();
    for text in texts {
        chats.queue_add(id, (*text).into())?;
    }
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Codex]);
    let (store, cwd) = (sessions.clone(), root.to_owned());
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(900., 860.))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                crate::focus::begin(ui.ctx());
                let whole = ui.max_rect();
                let (left, right) = whole.split_left_right_at_x(whole.left() + field);
                if field > 0.0 {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                        ui.add(egui::TextEdit::singleline(&mut String::new()).id(FIELD.into()))
                    });
                }
                ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
                    chat.show(ui, &store, &cwd, &mut width, None)
                });
                crate::focus::finish(ui.ctx(), false);
            },
            chat,
        );
    h.run_steps(4);
    Ok((sessions, id, h))
}

fn rows(sessions: &Store, id: Uuid) -> Vec<Queued> {
    sessions.chats().unwrap().queue_list(id).unwrap()
}

fn order(sessions: &Store, id: Uuid) -> Vec<String> {
    let rows = rows(sessions, id).into_iter();
    rows.map(|row| row.prompt).collect()
}

fn grip<'a>(h: &'a Window, at: usize) -> Node<'a> {
    let mut grips: Vec<_> = h.get_all_by_label("Reorder message").collect();
    grips.sort_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    grips.swap_remove(at)
}

/// The place of the message whose grip has the keyboard.
fn held(h: &Window) -> Option<String> {
    let mut grips = h.query_all_by_label("Reorder message");
    grips.find(|grip| grip.is_focused())?.value()
}

fn point(h: &mut Window, at: Pos2, pressed: Option<bool>) {
    h.input_mut().events.push(match pressed {
        None => Event::PointerMoved(at),
        Some(pressed) => Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        },
    });
    h.step();
}

/// Takes the row by its grip and moves it to `to`, still held.
fn drag(h: &mut Window, from: usize, to: Pos2) {
    let at = grip(h, from).rect().center();
    point(h, at, None);
    point(h, at, Some(true));
    point(h, at.lerp(to, 0.5), None);
    point(h, to, None);
}

fn drop_at(h: &mut Window, at: Pos2) {
    point(h, at, Some(false));
    h.run_steps(4);
}

#[test]
fn the_arrow_keys_move_a_message_and_the_keyboard_stays_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // More than the panel shows at once.
    let texts: Vec<String> = (0..20).map(|n| format!("m{n}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let (sessions, id, mut h) = window(root.path(), "running", &texts)?;
    let node = grip(&h, 1);
    let shown = node.accesskit_node();
    assert_eq!(shown.role(), Role::Button);
    assert_eq!(shown.description().as_deref(), Some(HINT));
    assert_eq!(node.value().as_deref(), Some("2 of 20"));
    node.focus();
    h.run_steps(3);
    assert_eq!(held(&h).as_deref(), Some("2 of 20"));

    h.key_press(Key::ArrowUp);
    h.run_steps(4);
    assert_eq!(order(&sessions, id)[..3], ["m1", "m0", "m2"]);
    assert_eq!(held(&h).as_deref(), Some("1 of 20"));
    // There is nothing above the first one, and other keys with an arrow are not for the grip.
    h.key_press(Key::ArrowUp);
    h.run_steps(4);
    h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowDown);
    h.run_steps(4);
    assert_eq!(order(&sessions, id)[..3], ["m1", "m0", "m2"]);
    for _ in 0..12 {
        h.key_press(Key::ArrowDown);
        h.run_steps(3);
    }
    assert_eq!(order(&sessions, id)[11..14], ["m12", "m1", "m13"]);
    assert_eq!(held(&h).as_deref(), Some("13 of 20"));
    // The panel has scrolled along.
    h.run_steps(10);
    let (moved, panel) = (grip(&h, 12).rect(), h.get_by_label("Clear all").rect());
    let composer = h.get_by_role(Role::MultilineTextInput).rect();
    assert!(moved.top() > panel.bottom() && moved.bottom() < composer.top());
    // Escape leaves the grip, and the agent goes on.
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(held(&h).is_none() && h.state().stopping.is_none());
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_row_goes_where_it_is_let_go_and_nowhere_else() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, id, mut h) = window(root.path(), "failed", &["a", "b", "c"])?;
    let below = |h: &Window, at: usize| grip(h, at).rect().center() + egui::vec2(120., 6.);

    // To the end, and back between the others.
    let to = below(&h, 2);
    drag(&mut h, 0, to);
    drop_at(&mut h, to);
    assert_eq!(order(&sessions, id), ["b", "c", "a"]);
    let to = below(&h, 0);
    drag(&mut h, 2, to);
    drop_at(&mut h, to);
    assert_eq!(order(&sessions, id), ["b", "a", "c"]);

    // Let go over the transcript, on itself, or after Escape, it stays where it is.
    let away = egui::pos2(450., 120.);
    drag(&mut h, 0, away);
    drop_at(&mut h, away);
    let to = below(&h, 0);
    drag(&mut h, 0, to);
    drop_at(&mut h, to);
    let to = below(&h, 2);
    drag(&mut h, 0, to);
    h.key_press(Key::Escape);
    h.step();
    drop_at(&mut h, to);
    assert_eq!(order(&sessions, id), ["b", "a", "c"]);
    let revisions: Vec<_> = rows(&sessions, id).iter().map(|row| row.revision).collect();

    // The message was sent or deleted while it was dragged: no other takes its place.
    let to = below(&h, 2);
    drag(&mut h, 0, to);
    let gone = &rows(&sessions, id)[0];
    sessions
        .chats()?
        .queue_edit(id, gone.id, gone.revision, None)?;
    h.state_mut().updated = None;
    h.step();
    drop_at(&mut h, to);
    let left = rows(&sessions, id);
    assert_eq!(order(&sessions, id), ["a", "c"]);
    assert!(
        left.iter()
            .map(|row| row.revision)
            .eq(revisions[1..].iter().copied())
    );
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_long_queue_scrolls_under_the_dragged_row() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let texts: Vec<String> = (0..20).map(|n| format!("m{n}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let (sessions, id, mut h) = window(root.path(), "running", &texts)?;
    let top = h.get_by_label("Clear all").rect().bottom();
    for (from, y, first, last) in [(0, 195., "m1", "m0"), (19, 0., "m0", "m19")] {
        let to = egui::pos2(300., top + y);
        drag(&mut h, from, to);
        h.run_steps(60);
        drop_at(&mut h, to);
        let order = order(&sessions, id);
        assert_eq!([&*order[0], &*order[19]], [first, last]);
        h.run_steps(10);
    }
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_paused_queue_can_be_reordered_but_not_one_that_is_edited_or_was_changed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, id, mut h) = window(root.path(), "failed", &["a", "b", "c"])?;
    let chats = sessions.chats()?;
    let up = |h: &mut Window| {
        grip(h, 2).focus();
        h.run_steps(3);
        h.key_press(Key::ArrowUp);
        h.run_steps(4);
    };
    let version = chats.queue_review(id)?.delivery.version;
    chats.set_queue_paused(id, true, &version)?;
    h.state_mut().updated = None;
    h.run_steps(3);
    up(&mut h);
    assert_eq!(order(&sessions, id), ["a", "c", "b"]);

    // Another window edits a message: none passes it.
    let (edited, editor) = (&rows(&sessions, id)[1], Uuid::new_v4());
    let hold = |action| chats.queue_hold(id, edited.id, edited.revision, editor, action);
    hold(EditAction::Acquire)?;
    h.state_mut().updated = None;
    h.run_steps(3);
    assert!(grip(&h, 2).accesskit_node().is_disabled());
    up(&mut h);
    let to = grip(&h, 0).rect().center();
    drag(&mut h, 2, to);
    drop_at(&mut h, to);
    assert_eq!(order(&sessions, id), ["a", "c", "b"]);
    // The keyboard is where it was once the edit has ended.
    assert_eq!(held(&h).as_deref(), Some("3 of 3"));
    hold(EditAction::Release)?;

    // This window has not read yet that another one changed the message.
    h.state_mut().updated = None;
    h.run_steps(3);
    let last = &rows(&sessions, id)[2];
    let action = super::Move {
        id: last.id,
        revision: last.revision,
        before: Some(edited.id),
    };
    chats.queue_edit(id, last.id, last.revision, Some("other words".into()))?;
    let ctx = h.ctx.clone();
    let action = super::super::Action::Move(action);
    let refused = h.state_mut().queue_action(&ctx, &sessions, action);
    assert_eq!(
        refused.unwrap_err().to_string(),
        "The queue changed. Review it again."
    );
    assert_eq!(order(&sessions, id), ["a", "c", "other words"]);
    Ok(())
}

/// Such as the commit message, which has nothing to do with the agent.
#[test]
fn escape_in_a_field_beside_the_chat_does_not_stop_its_agent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_store, _, mut h) = beside(root.path(), "running", &[], 200.0)?;
    for search in [true, false] {
        h.state_mut().find.open = search;
        h.run_steps(2);
        h.ctx.memory_mut(|m| m.request_focus(FIELD.into()));
        h.run_steps(3);
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().find.open, search);
        assert!(h.state().stopping.is_none());
        // Nothing has the keyboard now, so the key is for the chat in front.
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(!h.state().find.open);
        assert_eq!(h.state().stopping.is_some(), !search);
    }
    Ok(())
}
