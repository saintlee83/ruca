use super::*;
use crate::chat::{Chat, Provider};
use egui::{Event, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use rusqlite::{Connection, params};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

struct View {
    chat: Chat,
    appearance: crate::chat::appearance::Preferences,
    behavior: crate::chat::behavior::Behavior,
    visible: bool,
}

type WindowHarness = Harness<'static, View>;

struct Fixture {
    id: Uuid,
    db: Connection,
    sessions: Store,
}

impl Fixture {
    fn new(root: &Path, count: u64) -> io::Result<Self> {
        let profile = root.join("profile");
        let sessions = Store::at(&profile)?;
        let id = sessions.chats()?.create(root, Provider::Codex)?;
        let db = Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
        let view = Self { id, db, sessions };
        for number in 1..=count {
            view.add(number);
        }
        Ok(view)
    }

    fn add(&self, number: u64) {
        self.db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,?,'completed',?)",
            params![self.id.to_string(),Uuid::new_v4().to_string(),format!("question {number}"),
                format!("answer {number}"),1_700_000_000_000u64+number]
        ).unwrap();
    }

    fn window(&self, root: &Path) -> WindowHarness {
        let (store, cwd) = (self.sessions.clone(), root.to_owned());
        let mut chat = Chat::of(self.id);
        chat.providers = Some(vec![Provider::Codex]);
        let mut width = "comfortable".to_string();
        let mut h = Harness::builder()
            .with_size(egui::vec2(820., 650.))
            .build_ui_state(
                move |ui, view: &mut View| {
                    if view.visible {
                        view.chat.show_styled(
                            ui,
                            &store,
                            crate::chat::Workspace {
                                active: true,
                                drafts: None,
                                changed_files: true,
                                behavior: view.behavior,
                                cwd: &cwd,
                                files: None,
                                pictures: None,
                            },
                            &mut width,
                            &mut view.appearance,
                            None,
                        );
                    } else {
                        ui.label("Other tab");
                    }
                },
                View {
                    chat,
                    appearance: Default::default(),
                    behavior: Default::default(),
                    visible: true,
                },
            );
        h.run_steps(4);
        h
    }
}

fn page(h: &WindowHarness) -> (u64, u64) {
    let turns = &h.state().chat.turns;
    assert!(turns.len() <= RETAINED);
    assert!(turns.windows(2).all(|w| w[0].number < w[1].number));
    (turns.first().unwrap().number, turns.last().unwrap().number)
}

fn wait(h: &mut WindowHarness, check: impl Fn(&WindowHarness) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        h.run_steps(2);
        if check(h) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "page {:?} did not settle",
            page(h)
        );
        std::thread::sleep(Duration::from_millis(8));
    }
}

fn detach(h: &mut WindowHarness) {
    h.input_mut().events.extend([
        Event::PointerMoved(egui::pos2(350., 180.)),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 170.),
            modifiers: Modifiers::NONE,
        },
    ]);
    h.run_steps(20);
    h.get_by_label("Jump to latest");
}

/// Position the actual ScrollArea just as a scrollbar drag would, avoiding
/// frame-rate-dependent trackpad momentum in the pixel assertions.
fn move_to(h: &mut WindowHarness, y: f32) {
    let (id, _) = h.state().chat.transcript.view.scroll.unwrap();
    let mut state = egui::scroll_area::State::load(&h.ctx, id).unwrap();
    state.offset.y = y;
    state.store(&h.ctx, id);
    h.step();
}

#[test]
fn prepending_retains_the_visible_row_through_refresh_and_the_last_short_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 56)?;
    let mut h = fixture.window(root.path());
    assert_eq!(page(&h), (32, 56));
    detach(&mut h);
    move_to(&mut h, 120.);
    let y = h.get_by_label("question 34").rect().top();
    wait(&mut h, |h| page(h) == (7, 56));
    let after = h.get_by_label("question 34").rect().top();
    assert!(
        (after - y).abs() <= 2.,
        "question 34 moved from {y} to {after}"
    );
    h.state_mut().chat.updated = None;
    h.run_steps(3);
    assert_eq!(page(&h), (7, 56));
    move_to(&mut h, 80.);
    let y = h.get_by_label("question 9").rect().top();
    wait(&mut h, |h| page(h) == (1, 56));
    assert!((h.get_by_label("question 9").rect().top() - y).abs() <= 2.);
    assert!(h.query_by_label("Earlier turns").is_none());
    assert!(h.query_by_label("New").is_none());
    assert!(h.state().chat.before.is_none());
    Ok(())
}

#[test]
fn paging_beyond_a_hundred_turns_moves_both_ways_and_jump_keeps_the_draft_focus() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 142)?;
    let mut h = fixture.window(root.path());
    detach(&mut h);
    for first in [93, 68, 43, 18, 1] {
        move_to(&mut h, 80.);
        wait(&mut h, |h| page(h).0 == first);
    }
    assert_eq!(page(&h), (1, 100));
    assert!(h.state().chat.transcript.off_tail());
    move_to(&mut h, 100_000.);
    wait(&mut h, |h| page(h).1 == 117);
    assert_eq!(page(&h), (18, 117));
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Text("unsent words".into()));
    h.run_steps(2);
    let input = h.state().chat.composer_input.unwrap();
    h.get_by_label("Jump to latest").click();
    h.run_steps(5);
    assert_eq!(page(&h), (118, 142));
    assert!(h.query_by_label("Jump to latest").is_none());
    assert_eq!(h.state().chat.composer(), "unsent words");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    assert!(!h.state().chat.transcript.off_tail());
    Ok(())
}

#[test]
fn hidden_updates_mark_the_first_agent_reply_until_conversation_input() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 1)?;
    let mut h = fixture.window(root.path());
    assert!(h.query_by_label("New").is_none());
    fixture.add(2);
    h.state_mut().chat.updated = None;
    h.run_steps(4);
    assert!(h.query_by_label("New").is_none());
    h.state_mut().visible = false;
    h.run_steps(4);
    fixture.add(3);
    fixture.add(4);
    h.state_mut().visible = true;
    h.run_steps(4);
    let marker = h.get_by_label("New").rect();
    assert!(marker.top() > h.get_by_label("question 3").rect().bottom());
    assert!(marker.bottom() < h.get_by_label("answer 3").rect().top());
    h.get_by_label("Find in chat").click();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("answer".into()));
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(3);
    h.get_by_label("New");
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("reply draft".into()));
    h.run_steps(3);
    assert_eq!(h.state().chat.composer(), "reply draft");
    assert!(h.query_by_label("New").is_none());
    Ok(())
}

#[test]
fn new_messages_are_not_marked_with_the_setting_off() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 1)?;
    let mut h = fixture.window(root.path());
    h.state_mut().visible = false;
    h.run_steps(4);
    fixture.add(2);
    h.state_mut().visible = true;
    h.state_mut().behavior.mark_new = false;
    h.run_steps(4);
    h.get_by_label("answer 2");
    assert!(h.query_by_label("New").is_none());
    h.state_mut().behavior.mark_new = true;
    h.run_steps(2);
    h.get_by_label("New");
    Ok(())
}

#[test]
fn a_queued_message_leaves_the_transcript_where_it_is_with_the_setting_off() -> io::Result<()> {
    for follow in [false, true] {
        let root = tempfile::tempdir()?;
        let fixture = Fixture::new(root.path(), 30)?;
        let mut h = fixture.window(root.path());
        h.state_mut().behavior.scroll_on_send = follow;
        detach(&mut h);
        h.state_mut().chat.prompt = "one more".into();
        h.state_mut().chat.enqueue(&fixture.sessions, None)?;
        h.run_steps(20);
        let away = h.query_by_label("Jump to latest").is_some();
        assert_eq!(away, !follow);
    }
    Ok(())
}

#[test]
fn a_failed_page_waits_for_manual_retry_and_never_replaces_live_turns() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 30)?;
    fixture
        .db
        .execute("UPDATE turns SET image_ids='broken' WHERE number=1", [])
        .unwrap();
    let mut h = fixture.window(root.path());
    detach(&mut h);
    move_to(&mut h, 0.);
    wait(&mut h, |h| h.state().chat.transcript.view.error.is_some());
    assert_eq!(page(&h), (6, 30));
    fixture
        .db
        .execute("UPDATE turns SET image_ids='[]' WHERE number=1", [])
        .unwrap();
    h.run_steps(6);
    assert!(h.state().chat.transcript.view.paging.is_none());
    h.get_by_label("Retry earlier turns").click();
    wait(&mut h, |h| page(h) == (1, 30));
    assert!(h.state().chat.transcript.view.error.is_none());
    Ok(())
}

#[test]
fn clock_uses_the_local_calendar_day_and_handles_out_of_range_values() {
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(9));
    let today = jiff::Timestamp::from_second(86400).unwrap().to_zoned(zone);
    let (short, full) = local_time(16 * 3600 * 1000, &today).unwrap();
    assert_eq!(short, "01:00");
    assert!(full.contains("+09:00"));
    assert_eq!(local_time(0, &today).unwrap().0, "Yesterday 09:00");
    assert!(local_time(u64::MAX, &today).is_none());
}

#[test]
fn switching_while_paging_drops_the_old_read_but_remembers_each_transcripts_marker()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let fixture = Fixture::new(temp.path(), 40)?;
    let other = fixture
        .sessions
        .chats()?
        .create(temp.path(), Provider::Codex)?;
    let mut h = fixture.window(temp.path());
    detach(&mut h);
    move_to(&mut h, 60.);
    h.state_mut().chat.open(other);
    h.run_steps(4);
    assert!(h.state().chat.turns.is_empty());
    assert!(h.state().chat.transcript.view.paging.is_none());
    fixture.add(41);
    h.state_mut().chat.open(fixture.id);
    h.run_steps(3);
    assert_eq!(h.state().chat.transcript.marker(Some(fixture.id)), Some(41));
    assert_eq!(h.state().chat.transcript.marker(Some(other)), None);
    h.state_mut().chat.open(other);
    h.run_steps(3);
    assert!(h.query_by_label("New").is_none());
    h.state_mut().chat.open(fixture.id);
    h.run_steps(3);
    h.get_by_label("New");
    Ok(())
}

#[test]
fn inactive_windows_and_growing_replies_mark_once_without_marking_local_prompts() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let fixture = Fixture::new(temp.path(), 1)?;
    let mut h = fixture.window(temp.path());
    h.input_mut().focused = false;
    h.run_steps(3);
    fixture.add(2);
    h.input_mut().focused = true;
    h.run_steps(3);
    h.get_by_label("New");
    let mut transcript = Transcript::default();
    let mut turns = fixture
        .sessions
        .chats()?
        .history(fixture.id, None, HISTORY_PAGE)?;
    let turn = turns.last_mut().unwrap();
    turn.state = "running".into();
    turn.answer.clear();
    transcript.observe(fixture.id, &turns);
    transcript.away = true;
    transcript.observe(fixture.id, &turns);
    assert_eq!(transcript.marker(Some(fixture.id)), None);
    turns.last_mut().unwrap().answer = "streamed response".into();
    transcript.observe(fixture.id, &turns);
    assert_eq!(transcript.marker(Some(fixture.id)), Some(2));
    transcript.dismiss(Some(fixture.id));
    let mut question = turns.last().unwrap().clone();
    question.number = 3;
    question.answer.clear();
    turns.push(question);
    transcript.observe(fixture.id, &turns);
    assert_eq!(transcript.marker(Some(fixture.id)), None);
    Ok(())
}

#[test]
fn a_wheel_gesture_prefetches_once_without_losing_live_appends_or_dismissing_new() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 30)?;
    let mut h = fixture.window(root.path());
    h.input_mut().events.extend([
        Event::PointerMoved(egui::pos2(360., 180.)),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 5000.),
            modifiers: Modifiers::NONE,
        },
    ]);
    wait(&mut h, |h| page(h) == (1, 30));
    h.run_steps(20);
    fixture.add(31);
    h.state_mut().chat.updated = None;
    h.run_steps(3);
    assert_eq!(page(&h), (1, 31));
    assert!(h.state().chat.transcript.view.paging.is_none());
    assert_eq!(h.state().chat.transcript.marker(Some(fixture.id)), Some(31));
    h.get_by_label("Jump to latest").click();
    h.run_steps(5);
    assert_eq!(page(&h), (7, 31));
    assert!(h.query_by_label("Jump to latest").is_none());
    h.get_by_label("New");
    Ok(())
}

#[test]
fn a_large_gap_never_joins_unrelated_pages_and_jump_shows_the_first_available_unread_reply()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 30)?;
    let mut h = fixture.window(root.path());
    detach(&mut h);
    h.state_mut().visible = false;
    h.run_steps(3);
    for number in 31..=57 {
        fixture.add(number);
    }
    h.state_mut().visible = true;
    h.run_steps(4);
    assert_eq!(page(&h), (6, 30));
    assert!(h.state().chat.transcript.off_tail());
    h.get_by_label("Jump to latest").click();
    h.run_steps(4);
    assert_eq!(page(&h), (33, 57));
    assert_eq!(h.state().chat.transcript.marker(Some(fixture.id)), Some(33));
    assert!(!h.state().chat.transcript.off_tail());
    Ok(())
}

#[test]
fn changing_chat_size_keeps_the_visible_history_turn_at_its_previous_position() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 20)?;
    let mut h = fixture.window(root.path());
    detach(&mut h);
    move_to(&mut h, 830.);
    let number = h.state().chat.transcript.view.anchor.unwrap().number;
    let label = format!("question {number}");
    let top = h.get_by_label(&label).rect().top();
    h.state_mut().appearance.step(8.);
    h.run_steps(4);
    assert_eq!(
        h.state().chat.transcript.view.anchor.unwrap().number,
        number
    );
    assert!((h.get_by_label(&label).rect().top() - top).abs() <= 2.);
    h.get_by_label("Jump to latest");
    Ok(())
}

/// The harness always stands in for a screen reader, for which every turn is drawn.
#[test]
fn turns_out_of_sight_keep_their_room_without_being_laid_out() -> io::Result<()> {
    let mut frames = vec![];
    for turns in [5, 25] {
        let root = tempfile::tempdir()?;
        let fixture = Fixture::new(root.path(), turns)?;
        let answer = "One paragraph of the answer.\n\n".repeat(40);
        let sql = "UPDATE turns SET answer=answer||char(10)||char(10)||?";
        fixture.db.execute(sql, [answer]).unwrap();
        let mut chat = Chat::of(fixture.id);
        chat.providers = Some(vec![Provider::Codex]);
        let mut width = "comfortable".to_owned();
        let ctx = egui::Context::default();
        crate::configure_style(&ctx);
        let mut time = 0.;
        // The texts painted and where, after some frames.
        let mut run = |chat: &mut Chat, mut events: Vec<Event>| {
            let mut texts = vec![];
            for _ in 0..20 {
                time += 0.25;
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(820., 650.),
                    )),
                    time: Some(time),
                    events: std::mem::take(&mut events),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        chat.show(ui, &fixture.sessions, root.path(), &mut width, None);
                    });
                });
                texts = output
                    .shapes
                    .into_iter()
                    .filter_map(|s| match s.shape {
                        egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos.y)),
                        _ => None,
                    })
                    .collect();
            }
            // egui forgets a text the frame after nobody asked for it.
            (texts, ctx.fonts(|fonts| fonts.num_galleys_in_cache()))
        };
        let offset = |chat: &Chat, to: Option<f32>| {
            let (id, _) = chat.transcript.view.scroll.unwrap();
            let mut state = egui::scroll_area::State::load(&ctx, id).unwrap();
            if let Some(y) = to {
                state.offset.y = y;
                state.store(&ctx, id);
            }
            state.offset.y
        };
        frames.push(run(&mut chat, vec![]).1);
        assert_eq!(chat.turns.len() as u64, turns);
        let end = offset(&chat, None);
        let up = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 170.),
            modifiers: Modifiers::NONE,
        };
        run(
            &mut chat,
            vec![Event::PointerMoved(egui::pos2(350., 180.)), up],
        );
        offset(&chat, Some(0.));
        let (texts, count) = run(&mut chat, vec![]);
        frames.push(count);
        let first = texts.iter().find(|(text, _)| text == "question 1").unwrap();
        assert!((0. ..200.).contains(&first.1), "{first:?}");
        offset(&chat, Some(100_000.));
        run(&mut chat, vec![]);
        assert!((offset(&chat, None) - end).abs() < 2.);
    }
    // Five times as many turns, and no more than a few words of the others.
    assert!(frames[2] < frames[0] + 10, "{frames:?}");
    assert!(frames[3] < frames[1] + 10, "{frames:?}");
    Ok(())
}
