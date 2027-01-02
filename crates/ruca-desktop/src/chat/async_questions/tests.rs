//! Two views of a real disposable conversation. Provider events are seeded
//! by the same fixture as the paired host tests. Nothing launches a CLI.
use super::*;
use crate::chat::{Chat, looks};
use crate::job::calm::settle;
use egui::{Event, Modifiers, PointerButton, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::async_questions::Question;
use rusqlite::{Connection, params};
use std::fs;

use crate::codex_question;

const SKIP: &str = "Skip this question";
const DRAFT: &str = "My unfinished draft";
type Window = Harness<'static, Chat>;

struct Fixture {
    cwd: PathBuf,
    sessions: Store,
    db: Connection,
    chat: Uuid,
    turn: u64,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path().join("work");
        fs::create_dir(&cwd)?;
        let profile = dir.path().join("profile");
        let sessions = Store::at(&profile)?;
        let chat = sessions.chats()?.create(&cwd, Provider::Codex)?;
        let db = Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
        db.execute(
            "UPDATE chats SET thread=? WHERE id=?",
            [Uuid::new_v4().to_string(), chat.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,finished)
            VALUES(?,?,'Original request','Original answer','completed',1,2)",
            params![chat.to_string(), Uuid::new_v4().to_string()],
        )
        .unwrap();
        let turn = db.last_insert_rowid() as u64;
        Ok(Self {
            cwd,
            sessions,
            chat,
            turn,
            db,
            _dir: dir,
        })
    }

    fn seed(&self, title: &str) -> io::Result<Card> {
        codex_question::seed(
            &self.sessions.chats()?,
            &self.db,
            self.chat,
            self.turn,
            title,
            &["First", "Second"],
        )
    }

    fn current(&self) -> io::Result<Option<Card>> {
        self.sessions.chats()?.async_questions(self.chat)
    }

    fn window(&self) -> Window {
        let (sessions, cwd) = (self.sessions.clone(), self.cwd.clone());
        let mut chat = Chat::of(self.chat);
        chat.providers = Some(vec![Provider::Codex]);
        chat.prompt = DRAFT.to_owned();
        let mut width = "comfortable".to_owned();
        let mut h = Harness::builder()
            .with_size(egui::vec2(880., 900.))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
                chat,
            );
        settle(&mut h);
        h
    }

    fn untouched(&self) -> io::Result<()> {
        let chats = self.sessions.chats()?;
        let turns = chats.history(self.chat, None, 5)?;
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].prompt, "Original request");
        assert_eq!(turns[0].answer, "Original answer");
        assert!(chats.queue_list(self.chat)?.is_empty());
        assert!(self.sessions.list()?.is_empty());
        Ok(())
    }
}

fn look(h: &mut Window) {
    h.state_mut().updated = Instant::now().checked_sub(looks::EVERY);
    settle(h);
}

#[test]
fn resuming_after_an_expired_first_read_checks_again_without_a_store_change() -> io::Result<()> {
    let f = Fixture::new()?;
    let card = f.seed("Still waiting here?")?;
    let chats = f.sessions.chats()?;
    let info = chats.info(f.chat)?;
    let mut questions = Questions::default();
    questions.read(&chats, Some(&info), None, &info.cwd, &[]);
    let (sessions, cwd, chat) = (f.sessions.clone(), f.cwd.clone(), f.chat);
    let mut h = Harness::new_ui_state(
        move |ui, (visible, questions): &mut (bool, Questions)| {
            if *visible {
                questions.show(ui, &sessions, Some(chat), &cwd, true);
            }
        },
        (false, questions),
    );
    let ctx = h.ctx.clone();
    h.state_mut().1.refresh(&ctx, &f.sessions);
    // Leave the completed first reply in the channel while the view is
    // suspended. No second call to read() and no database write follow.
    settle(&mut h);
    let (visible, questions) = h.state_mut();
    assert!(!questions.due && questions.shown.is_none());
    let expired = Instant::now() - Duration::from_secs(12);
    questions.reading.as_mut().unwrap().0 = expired;
    *visible = true;
    settle(&mut h);
    let questions = &h.state().1;
    assert!(questions.checked.is_some_and(|checked| checked > expired));
    assert_eq!(questions.shown.as_ref(), Some(&card));
    h.get_by_label("Still waiting here?");
    f.untouched()
}

#[test]
fn a_transient_read_error_allows_one_delayed_retry() -> io::Result<()> {
    let f = Fixture::new()?;
    let card = f.seed("Readable again?")?;
    let mut h = f.window();
    let failed = |ctx: &egui::Context| {
        Job::start(ctx, || -> io::Result<Option<Card>> {
            Err(io::ErrorKind::WouldBlock.into())
        })
    };
    let ctx = h.ctx.clone();
    let questions = &mut h.state_mut().async_questions;
    questions.update(None);
    questions.reading = Some((Instant::now(), failed(&ctx)));
    settle(&mut h);
    assert!(matches!(h.state().async_questions.retry, Retry::Waiting(_)));
    h.state_mut().async_questions.retry = Retry::Waiting(Instant::now() - Duration::from_secs(1));
    settle(&mut h);
    assert_eq!(h.state().async_questions.shown.as_ref(), Some(&card));
    let questions = &mut h.state_mut().async_questions;
    questions.retry = Retry::Used;
    questions.reading = Some((Instant::now(), failed(&ctx)));
    settle(&mut h);
    let questions = &h.state().async_questions;
    assert!(matches!(questions.retry, Retry::Used));
    assert!(questions.shown.is_none() && questions.reading.is_none() && !questions.due);
    Ok(())
}

#[test]
fn another_window_sees_skip_without_an_answer_or_changes_to_the_original_turn() -> io::Result<()> {
    let f = Fixture::new()?;
    let mut first = f.window();
    let mut other = f.window();
    assert!(first.query_by_label(SKIP).is_none());
    let title = "Which target should I use?";
    f.seed(title)?;
    for view in [&mut first, &mut other] {
        look(view);
        view.get_by_label(title);
        view.get_by_label(&format!("Turn {}", f.turn));
        view.get_by_label("• First");
        view.get_by_label(SCOPE);
        assert!(!view.get_by_label(SKIP).accesskit_node().is_disabled());
        assert!(view.query_by_label("Waiting for your answer").is_none());
        assert!(!view.state().asks.waiting());
        assert_eq!(view.state().composer(), DRAFT);
    }
    let reads = first.state().reads;
    for _ in 0..4 {
        look(&mut first);
    }
    assert_eq!(first.state().reads, reads);
    first.get_by_label(SKIP).click();
    settle(&mut first);
    look(&mut other);
    for view in [&first, &other] {
        assert!(view.query_by_label(title).is_none() && view.query_by_label(SKIP).is_none());
        assert_eq!(view.state().composer(), DRAFT);
        assert!(view.state().pending.is_none());
    }
    assert!(f.current()?.is_none());
    f.untouched()
}

#[test]
fn old_clicks_cannot_skip_a_replacement_even_before_the_next_refresh() -> io::Result<()> {
    let f = Fixture::new()?;
    let first = f.seed("First card?")?;
    let mut h = f.window();
    let other = f.sessions.chats()?;
    assert!(other.skip_async_questions(f.chat, &first.item_id)?);
    assert!(!other.skip_async_questions(f.chat, &first.item_id)?);
    let second = f.seed("Second card?")?;
    h.state_mut().updated = Some(Instant::now());
    h.get_by_label(SKIP).click();
    settle(&mut h);
    look(&mut h);
    h.get_by_label("Second card?");
    assert!(other.skip_async_questions(f.chat, &first.item_id).is_err());
    assert_eq!(f.current()?, Some(second));

    // A pointer held on the second card is released as another arrives.
    let pos = h.get_by_label(SKIP).rect().center();
    let click = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    h.input_mut()
        .events
        .extend([Event::PointerMoved(pos), click(true)]);
    h.step();
    let third = f.seed("Third card?")?;
    h.state_mut().updated = None;
    h.input_mut().events.push(click(false));
    settle(&mut h);
    h.get_by_label("Third card?");
    assert_eq!(f.current()?, Some(third));
    assert_eq!(h.state().composer(), DRAFT);
    f.untouched()
}

#[test]
fn rechecking_a_replaced_folder_hides_its_card_without_a_database_write() -> io::Result<()> {
    let f = Fixture::new()?;
    f.seed("This workspace only?")?;
    let mut h = f.window();
    h.get_by_label(SKIP);
    fs::rename(&f.cwd, f.cwd.with_file_name("old"))?;
    fs::create_dir(&f.cwd)?;
    h.state_mut().async_questions.checked = Instant::now().checked_sub(Duration::from_secs(4));
    settle(&mut h);
    assert!(h.query_by_label(SKIP).is_none());
    let state: String =
        f.db.query_row("SELECT state FROM chat_async_questions", [], |r| r.get(0))
            .unwrap();
    assert_eq!(state, "open");
    f.untouched()
}

#[test]
fn a_failed_follow_up_never_relabels_an_earlier_question() -> io::Result<()> {
    let f = Fixture::new()?;
    f.seed("Still open?")?;
    f.db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created,finished)
        VALUES(?,?,'Failed follow-up','failed',3,4)",
        params![f.chat.to_string(), Uuid::new_v4().to_string()],
    )
    .unwrap();
    let h = f.window();
    h.get_by_label("Still open?");
    h.get_by_label(&format!("Turn {}", f.turn));
    h.get_by_label("Failed follow-up");
    assert_eq!(f.current()?.unwrap().turn, f.turn);
    assert_eq!(h.state().composer(), DRAFT);
    Ok(())
}

#[test]
fn a_different_chat_workspace_or_context_retains_no_card() -> io::Result<()> {
    let f = Fixture::new()?;
    let card = f.seed("Original question?")?;
    let mut h = f.window();
    h.get_by_label(SKIP);
    let chats = f.sessions.chats()?;
    let other = chats.create(&f.cwd, Provider::Codex)?;
    h.state_mut().open(other);
    h.run_steps(3);
    assert!(h.query_by_label(SKIP).is_none());
    h.state_mut().open(f.chat);
    settle(&mut h);
    h.get_by_label(SKIP);
    let elsewhere = f.cwd.with_file_name("other");
    fs::create_dir(&elsewhere)?;
    h.state_mut().load(&f.sessions, &elsewhere)?;
    assert!(h.state().async_questions.shown.is_none());
    assert_eq!(f.current()?, Some(card));
    settle(&mut h);
    h.get_by_label(SKIP);
    let version = chats.chat_context(f.chat)?.version.unwrap();
    chats.clear_chat_context(f.chat, &version, Uuid::new_v4())?;
    h.state_mut().updated = None;
    h.step();
    assert!(h.query_by_label(SKIP).is_none());
    look(&mut h);
    h.get_by_label("Context cleared");
    assert!(h.query_by_label(SKIP).is_none());
    assert_eq!(h.state().composer(), DRAFT);
    f.untouched()
}

#[test]
fn an_optional_card_never_answers_a_synchronous_permission_request() -> io::Result<()> {
    let f = Fixture::new()?;
    f.db.execute(
        "UPDATE turns SET state='running',created=4102444800000,finished=NULL WHERE number=?",
        [f.turn],
    )
    .unwrap();
    let request = serde_json::json!({"method":"item/commandExecution/requestApproval","params":{"command":"pwd"}});
    f.db.execute(
        "INSERT INTO chat_asks(item,chat,session,created,label,request,state)
        SELECT ?,chat,session,1,'Codex',?,'pending' FROM turns WHERE number=?",
        params![Uuid::new_v4().to_string(), request.to_string(), f.turn],
    )
    .unwrap();
    let mut h = f.window();
    assert!(h.state().asks.waiting() && h.query_by_label(SKIP).is_none());
    f.seed("Independent question?")?;
    look(&mut h);
    h.get_by_label(SKIP).click();
    settle(&mut h);
    assert!(h.state().asks.waiting());
    assert!(h.query_by_label(SKIP).is_none());
    h.get_by_label("Allow");
    let untouched: bool =
        f.db.query_row(
            "SELECT state='pending' AND answer IS NULL FROM chat_asks",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(untouched);
    assert_eq!(h.state().composer(), DRAFT);
    f.untouched()
}

#[test]
fn long_korean_questions_wrap_in_a_short_card_and_navigation_never_submits() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.chat;
    let cwd = f.cwd.clone();
    let store = f.sessions.clone();
    let title = "어떤대상을선택할까요".repeat(110);
    let questions = vec![
        Question {
            title: title.clone(),
            options: vec!["긴선택지".repeat(75)],
        },
        Question {
            title: "다음 질문".into(),
            options: vec!["https://example.invalid".into()],
        },
    ];
    let shown = Card {
        turn: f.turn,
        session_id: chat,
        item_id: "a".repeat(64),
        questions,
    };
    let source = Source {
        chat,
        workspace: cwd.clone(),
        created: 1,
    };
    let questions = Questions {
        shown: Some(shown),
        source: Some(source),
        checked: Some(Instant::now()),
        ..Default::default()
    };
    let mut h = Harness::builder()
        .with_size(egui::vec2(312., 410.))
        .build_ui_state(
            move |ui, state: &mut Questions| {
                state.show(ui, &store, Some(chat), &cwd, true);
            },
            questions,
        );
    h.run_steps(5);
    let skip = h.get_by_label("Skip all 2 questions").rect();
    assert!(
        skip.left() >= 0. && skip.right() <= 312. && skip.bottom() <= 410.,
        "{skip:?}"
    );
    let question = h.get_by_label(&title).rect();
    assert!(
        question.width() <= 312. && question.height() > 156.,
        "{question:?}"
    );
    h.get_by_label("Next question").click();
    h.run_steps(3);
    h.get_by_label("다음 질문");
    h.get_by_label("• https://example.invalid");
    assert!(h.query_by_role(Role::Link).is_none());
    h.get_by_label("Previous question").click();
    h.run_steps(3);
    assert_eq!(h.state().page, 0);
    assert!(h.state().skipping.is_none());
    f.untouched()
}
