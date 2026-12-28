use super::*;
use crate::chat::{Chat, Provider};
use egui::{Event, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

type Window = Harness<'static, Chat>;
const FAILED: &str = "Couldn't continue this chat. Try again, or send a message.";

struct Fixture {
    sessions: Store,
    id: Uuid,
    db: rusqlite::Connection,
    calls: mpsc::Receiver<InterruptedTurn>,
    complete: mpsc::Sender<io::Result<Option<u64>>>,
}

impl Fixture {
    fn new(root: &Path) -> io::Result<(Window, Self)> {
        let path = root.join("profile");
        let sessions = Store::at(&path)?;
        let id = sessions.chats()?.create(root, Provider::Codex)?;
        let db = rusqlite::Connection::open(path.join("sessions/chats.sqlite3")).unwrap();
        db.execute(
            "UPDATE chats SET thread=? WHERE id=?",
            rusqlite::params![Uuid::new_v4().to_string(), id.to_string()],
        )
        .unwrap();
        let (ask, calls) = mpsc::channel();
        let (complete, result) = mpsc::channel();
        let result = Mutex::new(result);
        let fixture = Self {
            sessions: sessions.clone(),
            id,
            db,
            calls,
            complete,
        };
        fixture.add("interrupted");
        let mut chat = Chat::of(id);
        chat.providers = Some(vec![Provider::Codex]);
        chat.continuation.dispatch = Some(Arc::new(move |cut| {
            ask.send(cut.clone()).unwrap();
            result
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(60))
                .unwrap()
        }));
        let cwd = root.to_owned();
        let mut width = "comfortable".to_owned();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1000., 860.))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
                chat,
            );
        h.run_steps(4);
        h.get_by_label("Continue");
        Ok((h, fixture))
    }

    fn add(&self, state: &str) {
        self.db.execute(
            "INSERT INTO turns(chat,session,state,prompt,answer,created) VALUES(?,?,?,'Question','Partial answer',1)",
            rusqlite::params![self.id.to_string(),Uuid::new_v4().to_string(),state]
        ).unwrap();
    }

    fn click(&self, h: &mut Window, label: &str) -> InterruptedTurn {
        h.get_by_label(label).click();
        h.run_steps(3);
        let request = self.calls.recv_timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(request.chat(), self.id);
        assert!(h.state().continuation.waiting());
        assert!(h.state().pending.is_none());
        h.get_by_label("Continuing…");
        assert!(h.query_by_label("Continue").is_none());
        request
    }

    fn settle(&self, h: &mut Window, result: io::Result<Option<u64>>) {
        self.complete.send(result).unwrap();
        wait(h, |state| !state.continuation.waiting());
        assert!(self.calls.try_recv().is_err());
    }
}

fn wait(h: &mut Window, ready: impl Fn(&Chat) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !ready(h.state()) {
        h.run_steps(2);
        assert!(Instant::now() < until, "the chat did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
}

#[test]
fn continue_never_consumes_the_draft_quote_image_goal_or_concurrent_edits() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, fixture) = Fixture::new(root.path())?;
    let path = root.path().join("draft.png");
    image::RgbaImage::new(8, 8).save(&path).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().pictures.pick(&ctx, [path])?;
    wait(&mut h, |c| c.pictures.ready());
    h.get_by_label("Goal").click();
    h.run_steps(3);
    h.get_by_label("Reply to Codex").click();
    h.run_steps(3);
    h.input_mut().events.push(Event::Text("보낼 내용".into()));
    h.run_steps(3);
    assert_eq!(h.state().composer(), "보낼 내용");
    let input = h.state().composer_input.unwrap();
    let requested = fixture.click(&mut h, "Continue");
    assert_eq!(requested.number(), h.state().turns[0].number);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    h.state_mut()
        .continuation
        .start(&ctx, &fixture.sessions, requested);
    h.input_mut().events.push(Event::Text(" 추가".into()));
    h.run_steps(3);
    assert_eq!(h.state().composer(), "보낼 내용 추가");
    fixture.settle(&mut h, Ok(Some(2)));
    // A delayed journal refresh may still show the old interrupted turn.
    assert!(h.query_by_label("Continue").is_none());
    assert_eq!(h.state().composer(), "보낼 내용 추가");
    assert!(h.state().replies.selected(Some(fixture.id)));
    assert!(h.state().goal_mode);
    h.get_by_label("Preview image 1");
    let chats = fixture.sessions.chats()?;
    assert!(chats.attachments(fixture.id)?.is_empty());
    assert!(chats.queue_list(fixture.id)?.is_empty());
    assert!(chats.options(fixture.id, None, None)?.goal.is_none());
    assert_eq!(chats.history(fixture.id, None, 10)?.len(), 1);
    Ok(())
}

#[test]
fn retry_is_bound_to_the_same_interruption_and_dismiss_keeps_the_newer_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, fixture) = Fixture::new(root.path())?;
    h.state_mut().prompt = "do not submit".into();
    h.state_mut().error = Some("old failure".into());
    h.state_mut().stalled = true;
    h.run_steps(3);
    let original = fixture.click(&mut h, "Continue");
    assert!(h.query_by_label("old failure").is_none());
    fixture.settle(&mut h, Err(io::Error::other("offline")));
    h.get_by_label(FAILED);
    assert!(!h.state().stalled);
    assert!(h.state().error.is_none());
    h.state_mut().prompt = "a newer unsent draft".into();
    h.run_steps(3);
    assert_eq!(fixture.click(&mut h, "Retry"), original);
    fixture.settle(&mut h, Err(io::Error::other("still offline")));
    h.get_by_label(FAILED);
    h.get_by_label("Dismiss").click();
    h.run_steps(3);
    assert!(h.query_by_label("Retry").is_none());
    assert!(h.query_by_label(FAILED).is_none());
    h.get_by_label("Continue");
    assert_eq!(h.state().composer(), "a newer unsent draft");
    assert!(h.state().pending.is_none());
    assert_eq!(
        fixture
            .sessions
            .chats()?
            .history(fixture.id, None, 5)?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn another_turn_supersedes_continue_and_an_older_page_can_never_retry_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, fixture) = Fixture::new(root.path())?;
    let first = fixture.click(&mut h, "Continue");
    fixture.add("completed");
    fixture.settle(&mut h, Ok(None));
    assert!(h.query_by_label("Continue").is_none());
    assert!(h.query_by_label(FAILED).is_none());
    h.state_mut().before = Some(first.number() + 1);
    h.state_mut().updated = None;
    h.run_steps(3);
    h.get_by_label("Interrupted");
    assert!(h.query_by_label("Continue").is_none());
    h.state_mut().go_latest();
    fixture.add("interrupted");
    h.run_steps(3);
    let newer = fixture.click(&mut h, "Continue");
    assert_ne!(newer, first);
    fixture.settle(&mut h, Err(io::Error::other("failure")));
    h.get_by_label(FAILED);
    h.state_mut().before = Some(first.number() + 1);
    h.state_mut().updated = None;
    h.run_steps(3);
    assert!(h.query_by_label("Retry").is_none());
    h.state_mut().go_latest();
    h.run_steps(3);
    h.get_by_label(FAILED);
    fixture.add("completed");
    h.state_mut().updated = None;
    h.run_steps(3);
    assert!(h.query_by_label("Retry").is_none());
    assert!(h.query_by_label(FAILED).is_none());
    Ok(())
}

#[test]
fn queue_or_missing_thread_hides_continue_and_a_late_failure_stays_with_its_chat() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, fixture) = Fixture::new(root.path())?;
    let chats = fixture.sessions.chats()?;
    let queue = chats.queue_add(fixture.id, "held".into())?;
    // Hold automatic queue dispatch so this test never starts a real CLI.
    h.state_mut().stalled = true;
    h.state_mut().updated = None;
    h.run_steps(4);
    assert!(h.query_by_label("Continue").is_none());
    chats.queue_edit(fixture.id, queue.id, queue.revision, None)?;
    fixture
        .db
        .execute("UPDATE chats SET thread=NULL", [])
        .unwrap();
    h.state_mut().updated = None;
    h.run_steps(3);
    assert!(h.query_by_label("Continue").is_none());
    fixture
        .db
        .execute("UPDATE chats SET thread=?", [Uuid::new_v4().to_string()])
        .unwrap();
    h.state_mut().updated = None;
    h.run_steps(3);
    h.state_mut().prompt = "original".into();
    fixture.click(&mut h, "Continue");
    let other = chats.create(root.path(), Provider::Codex)?;
    h.state_mut().open(other);
    h.state_mut().prompt = "other".into();
    h.run_steps(2);
    fixture.settle(&mut h, Err(io::Error::other("late")));
    assert_eq!(h.state().conversation(), Some(other));
    assert_eq!(h.state().composer(), "other");
    assert!(h.query_by_label(FAILED).is_none());
    h.state_mut().open(fixture.id);
    h.run_steps(3);
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("original")
    );
    Ok(())
}
