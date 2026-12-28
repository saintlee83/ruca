use super::*;
use crate::{
    chat::{Chat, Provider},
    controls::spoken::tests::heard,
};
use egui_kittest::Harness;
use ruca_sessions::Store;
use rusqlite::{Connection, params};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

struct View {
    chat: Chat,
    shown: bool,
}

type Window = Harness<'static, View>;

/// An empty chat in a pane of its own, and where its turns are kept.
fn window(root: &Path) -> io::Result<(Window, Connection, Uuid)> {
    let store = Store::at(&root.join("profile"))?;
    let id = store.chats()?.create(root, Provider::Claude)?;
    let db = Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    let (cwd, mut width) = (root.to_owned(), "comfortable".to_owned());
    let mut h = Harness::new_ui_state(
        move |ui, view: &mut View| {
            if view.shown {
                view.chat.show(ui, &store, &cwd, &mut width, None);
            }
        },
        View { chat, shown: true },
    );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok((h, db, id))
}

/// A turn that a worker still to start has.
fn begin(db: &Connection, chat: Uuid) {
    add(db, chat, "running", 4_102_444_800_000);
}

fn add(db: &Connection, chat: Uuid, state: &str, created: u64) {
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,'Go',?)",
        params![chat.to_string(), Uuid::new_v4().to_string(), state, created],
    )
    .unwrap();
}

fn end_as(db: &Connection, state: &str, error: Option<&str>) {
    let sql = "UPDATE turns SET state=?,error=?,finished=created+9 WHERE state='running'";
    assert_eq!(db.execute(sql, params![state, error]).unwrap(), 1);
}

/// All that is said until the chat has `count` turns, the last one in `state`, and a while after.
fn until(h: &mut Window, count: usize, state: &str) -> Vec<String> {
    let limit = Instant::now() + Duration::from_secs(30);
    let mut said = vec![];
    loop {
        said.extend(heard(h, 1));
        let turns = &h.state().chat.turns;
        if turns.len() == count && turns.last().is_some_and(|turn| turn.state == state) {
            break;
        }
        assert!(Instant::now() < limit, "never {count} turns, {state}");
        std::thread::sleep(Duration::from_millis(10));
    }
    said.extend(heard(h, 8));
    said
}

#[test]
fn the_end_of_each_turn_is_said_once_for_the_chat_in_view() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, db, chat) = window(root.path())?;
    for (count, state, error, words) in [
        (1, "completed", None, "Claude finished"),
        // The same words again, for another turn.
        (2, "completed", None, "Claude finished"),
        (
            3,
            "failed",
            Some("\nNo such model\nTry another"),
            "Claude failed: No such model",
        ),
        (4, "interrupted", None, "Claude was stopped"),
        (
            5,
            "failed",
            Some("fatal: unable to access 'https://user:hunter2@example.org/a.git'"),
            "Claude failed: fatal: unable to access 'https://example.org/a.git'",
        ),
    ] {
        begin(&db, chat);
        assert_eq!(until(&mut h, count, "running"), [""; 0]);
        end_as(&db, state, error);
        assert_eq!(until(&mut h, count, state), [words]);
    }
    Ok(())
}

#[test]
fn what_ends_out_of_view_is_not_said_when_the_chat_is_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, db, chat) = window(root.path())?;
    begin(&db, chat);
    assert_eq!(until(&mut h, 1, "running"), [""; 0]);
    h.state_mut().shown = false;
    h.run_steps(2);
    end_as(&db, "completed", None);
    h.state_mut().shown = true;
    assert_eq!(until(&mut h, 1, "completed"), [""; 0]);
    // Nor is what was said before said again.
    begin(&db, chat);
    until(&mut h, 2, "running");
    end_as(&db, "completed", None);
    assert_eq!(until(&mut h, 2, "completed"), ["Claude finished"]);
    h.state_mut().shown = false;
    h.run_steps(2);
    h.state_mut().shown = true;
    assert_eq!(heard(&mut h, 8), [""; 0]);
    Ok(())
}

#[test]
fn turns_that_an_undone_rewind_brings_back_have_not_just_ended() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, db, chat) = window(root.path())?;
    add(&db, chat, "completed", 1);
    assert_eq!(until(&mut h, 1, "completed"), [""; 0]);
    for state in ["completed", "failed", "imported"] {
        add(&db, chat, state, 2);
    }
    assert_eq!(until(&mut h, 4, "imported"), [""; 0]);
    // One that came and ended between two reads has.
    add(&db, chat, "completed", 4_102_444_800_000);
    assert_eq!(until(&mut h, 5, "completed"), ["Claude finished"]);
    Ok(())
}

#[test]
fn what_a_row_of_the_turn_says_is_not_said_again() {
    use ruca_sessions::chat::{decided::Notice, steps::Step};
    let turn = |state: &str| Turn {
        number: 1,
        session: Uuid::from_u128(1),
        state: state.into(),
        prompt: String::new(),
        image_attachments: vec![],
        answer: String::new(),
        error: (state == "failed").then(|| "Blocked by hook: Frozen".into()),
        created_ms: 0,
        steps: vec![Step {
            action: "Blocked by hook".into(),
            target: "Frozen".into(),
            notice: Some(Notice::Held),
            ..Step::default()
        }],
        finished_ms: None,
        context_cleared: false,
    };
    let mut ended = Ended::default();
    for state in ["running", "failed"] {
        ended.turns(Uuid::from_u128(2), "Claude", &[turn(state)]);
    }
    assert_eq!(ended.said, "Claude failed");
}

#[test]
fn only_what_was_at_work_or_is_new_has_ended() {
    let mut ended = Ended::default();
    let chat = Uuid::from_u128(1);
    let turn = |place: u64, end: Option<&str>| Seen {
        place,
        id: Id::new(place),
        end: end.map(str::to_owned),
    };
    let mut read = |chat, turns: Vec<Seen>| {
        let before = ended.times;
        ended.read(chat, turns);
        (ended.times > before).then(|| ended.said.clone())
    };
    assert_eq!(read(chat, vec![turn(5, Some("old"))]), None);
    // Between two reads, a turn began and ended. Older ones were loaded.
    let turns = vec![turn(4, Some("older")), turn(5, Some("old"))];
    assert_eq!(read(chat, turns), None);
    let turns = vec![turn(5, Some("old")), turn(6, Some("quick"))];
    assert_eq!(read(chat, turns).as_deref(), Some("quick"));
    let turns = vec![turn(7, None), turn(8, None)];
    assert_eq!(read(chat, turns), None);
    let turns = vec![turn(7, Some("one")), turn(8, Some("other"))];
    assert_eq!(read(chat, turns).as_deref(), Some("one. other"));
    // Another chat has its own past.
    let turns = vec![turn(9, Some("elsewhere"))];
    assert_eq!(read(Uuid::from_u128(2), turns), None);
}
