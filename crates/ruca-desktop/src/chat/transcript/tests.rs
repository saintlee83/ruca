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

pub(in crate::chat) struct Fixture {
    id: Uuid,
    pub(in crate::chat) db: Connection,
    sessions: Store,
}

impl Fixture {
    pub(in crate::chat) fn new(root: &Path, count: u64) -> io::Result<Self> {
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
                                peers: &[],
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
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        h.run_steps(2);
        if check(h) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "page {:?} at {:?} did not settle, {:?}",
            page(h),
            h.state().chat.transcript.view.scroll.map(|s| s.1),
            h.state().chat.transcript.view.error.as_ref().map(|e| &e.1)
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
fn a_turn_that_changed_while_the_newest_were_out_of_the_view_is_read_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 3)?;
    let mut h = fixture.window(root.path());
    let answer = |h: &WindowHarness| h.state().chat.turns[2].answer.clone();
    h.state_mut().chat.transcript.view.gap = true;
    let more = "UPDATE turns SET answer='answer 3 and more' WHERE prompt='question 3'";
    fixture.db.execute(more, []).unwrap();
    h.state_mut().chat.updated = None;
    h.run_steps(2);
    assert_eq!(answer(&h), "answer 3");
    h.state_mut().chat.go_latest();
    h.run_steps(4);
    assert_eq!(answer(&h), "answer 3 and more");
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

/// The chat in a window without a screen reader. The harness always stands in for one, and then
/// every turn is drawn.
pub(in crate::chat) struct Quiet<'a> {
    pub(in crate::chat) ctx: egui::Context,
    fixture: &'a Fixture,
    root: &'a Path,
    pub(in crate::chat) chat: Chat,
    time: f64,
    dialog: bool,
    /// The middle of each text painted last.
    pub(in crate::chat) places: Vec<(String, egui::Pos2)>,
}

impl Transcript {
    /// How high the turn at `index` of those in the view was drawn last.
    pub(in crate::chat) fn measured_height(&self, index: usize) -> f32 {
        self.measured[index].size.y
    }
}

impl<'a> Quiet<'a> {
    pub(in crate::chat) fn new(fixture: &'a Fixture, root: &'a Path) -> Self {
        let mut chat = Chat::of(fixture.id);
        chat.providers = Some(vec![Provider::Codex]);
        let ctx = egui::Context::default();
        crate::configure_style(&ctx);
        Self {
            ctx,
            fixture,
            root,
            chat,
            time: 0.,
            dialog: false,
            places: vec![],
        }
    }

    /// The texts painted and where, after some frames.
    pub(in crate::chat) fn run(
        &mut self,
        frames: usize,
        mut events: Vec<Event>,
    ) -> Vec<(String, f32)> {
        let mut texts = vec![];
        for _ in 0..frames {
            self.time += 0.25;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(820., 650.),
                )),
                time: Some(self.time),
                events: std::mem::take(&mut events),
                ..Default::default()
            };
            let mut width = "comfortable".to_owned();
            let output = self.ctx.run(input, |ctx| {
                crate::focus::begin(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let sessions = &self.fixture.sessions;
                    self.chat.show(ui, sessions, self.root, &mut width, None);
                });
                if self.dialog {
                    egui::Modal::new("dialog".into())
                        .show(ctx, |ui| ui.button("OK").request_focus());
                }
                crate::focus::finish(ctx, false);
            });
            texts = output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some((
                        t.galley.text().to_owned(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>();
        }
        let middle = |(text, rect): &(String, egui::Rect)| (text.clone(), rect.center());
        self.places = texts.iter().map(middle).collect();
        let top = |(text, rect): (String, egui::Rect)| (text, rect.top());
        texts.into_iter().map(top).collect()
    }

    /// Clicks what is painted as `text`.
    pub(in crate::chat) fn click(&mut self, text: &str) {
        let found = self.places.iter().find(|(painted, _)| painted == text);
        let pos = found.unwrap_or_else(|| panic!("no {text}")).1;
        for pressed in [true, false] {
            let button = Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.run(1, vec![Event::PointerMoved(pos), button]);
        }
        self.run(3, vec![]);
    }

    /// Leaves the end of the chat, as a reader does.
    pub(in crate::chat) fn detach(&mut self) {
        let up = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 170.),
            modifiers: Modifiers::NONE,
        };
        self.run(20, vec![Event::PointerMoved(egui::pos2(350., 180.)), up]);
    }

    pub(in crate::chat) fn offset(&self, to: Option<f32>) -> f32 {
        let (id, _) = self.chat.transcript.view.scroll.unwrap();
        let mut state = egui::scroll_area::State::load(&self.ctx, id).unwrap();
        if let Some(y) = to {
            state.offset.y = y;
            state.store(&self.ctx, id);
        }
        state.offset.y
    }

    /// egui forgets a text the frame after nobody asked for it.
    pub(in crate::chat) fn laid_out(&self) -> usize {
        self.ctx.fonts(|fonts| fonts.num_galleys_in_cache())
    }
}

#[track_caller]
pub(in crate::chat) fn top_of(texts: &[(String, f32)], wanted: &str) -> f32 {
    let found = texts.iter().find(|(text, _)| text == wanted);
    found
        .unwrap_or_else(|| panic!("no {wanted} in {texts:?}"))
        .1
}

#[test]
fn turns_out_of_sight_keep_their_room_without_being_laid_out() -> io::Result<()> {
    let mut frames = vec![];
    for turns in [5, 25] {
        let root = tempfile::tempdir()?;
        let fixture = Fixture::new(root.path(), turns)?;
        let answer = "One paragraph of the answer.\n\n".repeat(40);
        let sql = "UPDATE turns SET answer=answer||char(10)||char(10)||?";
        fixture.db.execute(sql, [answer]).unwrap();
        let mut h = Quiet::new(&fixture, root.path());
        h.run(20, vec![]);
        frames.push(h.laid_out());
        assert_eq!(h.chat.turns.len() as u64, turns);
        let end = h.offset(None);
        h.detach();
        h.offset(Some(0.));
        let texts = h.run(20, vec![]);
        frames.push(h.laid_out());
        assert!((0. ..200.).contains(&top_of(&texts, "question 1")));
        h.offset(Some(100_000.));
        h.run(20, vec![]);
        assert!((h.offset(None) - end).abs() < 2.);
    }
    // Five times as many turns, and no more than a few words of the others.
    assert!(frames[2] < frames[0] + 10, "{frames:?}");
    assert!(frames[3] < frames[1] + 10, "{frames:?}");
    Ok(())
}

#[test]
fn a_turn_that_grew_out_of_sight_does_not_move_what_is_read() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 25)?;
    let answer = "UPDATE turns SET answer=?1 WHERE (number<12)=?2";
    let lines: String = (0..60).map(|n| format!("line {n}\n\n")).collect();
    fixture.db.execute(answer, params![lines, false]).unwrap();
    let short = "word  ".repeat(100);
    fixture.db.execute(answer, params![short, true]).unwrap();
    let mut h = Quiet::new(&fixture, root.path());
    h.run(4, vec![]);
    h.detach();
    // Turn 12 fills the view, and turn 11 ends too far above it to be drawn.
    let room = |h: &Quiet<'_>, turn: usize| h.chat.transcript.measured[turn - 1].size.y;
    let above: f32 = (1..12).map(|turn| room(&h, turn) + 12.).sum();
    h.offset(Some(16. + above + 260.));
    let texts = h.run(4, vec![]);
    let inside =
        |(text, y): &&(String, f32)| text.starts_with("line ") && (200. ..300.).contains(y);
    let (line, y) = texts.iter().find(inside).unwrap();
    // As long as before, and many times as tall.
    let tall = short.replace("  ", "\n\n");
    fixture.db.execute(answer, params![tall, true]).unwrap();
    h.chat.updated = None;
    // A chat only gets longer answers. This one is read as by a pane that has none yet.
    h.chat.known = Default::default();
    let before = room(&h, 11);
    assert_eq!(top_of(&h.run(4, vec![]), line), *y);
    assert_eq!(h.chat.turns[10].answer, tall);
    assert_eq!(room(&h, 11), before);
    h.offset(Some(h.offset(None) - 100.));
    let now = top_of(&h.run(4, vec![]), line);
    assert!(room(&h, 11) > before + 500.);
    assert!((now - y - 100.).abs() < 2., "from {y} to {now}");
    Ok(())
}

#[test]
fn the_tab_key_reaches_the_turns_out_of_sight() -> io::Result<()> {
    let mut stops = vec![];
    for turns in [5, 25] {
        let root = tempfile::tempdir()?;
        let fixture = Fixture::new(root.path(), turns)?;
        // Show more is in each of them.
        let sql = "UPDATE turns SET prompt=prompt||?, answer=?";
        let (prompt, answer) = ("\nline".repeat(20), "word\n\n".repeat(60));
        fixture.db.execute(sql, params![prompt, answer]).unwrap();
        let mut h = Quiet::new(&fixture, root.path());
        h.run(4, vec![]);
        let mut seen = vec![];
        // Until it starts again.
        for _ in 0..200 {
            let tab = Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            h.run(3, vec![tab]);
            let focus = h.ctx.memory(|m| m.focused());
            if seen.contains(&focus) {
                break;
            }
            seen.push(focus);
        }
        stops.push(seen.len());
    }
    assert_eq!(stops[1], stops[0] + 20);
    Ok(())
}

#[test]
fn a_marked_message_out_of_sight_keeps_the_mark_until_the_newest_is_asked_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 25)?;
    let answer = "word\n\n".repeat(60);
    fixture
        .db
        .execute("UPDATE turns SET answer=?", [answer])
        .unwrap();
    let mut h = Quiet::new(&fixture, root.path());
    h.chat.focus_composer = true;
    h.run(8, vec![]);
    let press = |h: &mut Quiet<'_>, modifiers, key| {
        let key = Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        h.run(4, vec![key]);
    };
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    let answer = crate::chat::steers::answer_part(0);
    assert!(h.chat.walk.on(25, answer));
    press(&mut h, Modifiers::NONE, Key::Home);
    assert!(h.chat.walk.on(1, 0));
    let focus = h.ctx.memory(|m| m.focused());
    for _ in 0..15 {
        press(&mut h, Modifiers::NONE, Key::PageDown);
    }
    for dialog in [true, false] {
        h.dialog = dialog;
        h.run(8, vec![]);
        assert!(h.chat.walk.on(1, 0), "with the dialog: {dialog}");
        assert_eq!(h.ctx.memory(|m| m.focused()) == focus, !dialog);
    }
    let over = |y: &f32| {
        let layer = h.ctx.layer_id_at(egui::pos2(410., *y));
        layer.is_some_and(|layer| layer.order == egui::Order::Foreground)
    };
    let y = (0..650).map(|y| y as f32).find(over).unwrap() + 12.;
    let pos = egui::pos2(410., y);
    for pressed in [true, false] {
        let button = Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        h.run(1, vec![Event::PointerMoved(pos), button]);
    }
    h.run(8, vec![]);
    assert!(h.chat.transcript.follows());
    assert!(h.chat.walk.on(25, answer));
    Ok(())
}

#[test]
fn a_press_beside_the_chat_keeps_the_focus_it_gives() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 1)?;
    let mut chat = Chat::of(fixture.id);
    chat.providers = Some(vec![Provider::Codex]);
    let (store, cwd) = (fixture.sessions.clone(), root.path().to_owned());
    let mut width = "comfortable".to_owned();
    let tree = egui::Id::new("tree");
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 650.))
        .build_ui(move |ui| {
            // As in the explorer, a press on its empty part gives a widget in it the keyboard.
            egui::SidePanel::left("explorer").show_inside(ui, |ui| {
                let area = ui.available_rect_before_wrap();
                let empty = ui.interact(area, ui.id().with("empty"), egui::Sense::click());
                let row = egui::Rect::from_min_size(area.min, egui::vec2(20., 20.));
                ui.interact(row, tree, egui::Sense::click());
                if empty.is_pointer_button_down_on() {
                    ui.memory_mut(|m| m.request_focus(tree));
                }
            });
            chat.show(ui, &store, &cwd, &mut width, None);
        });
    h.run_steps(4);
    let pos = egui::pos2(50., 400.);
    h.input_mut().events.extend([
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
    ]);
    h.step();
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(tree));
    Ok(())
}

#[test]
fn a_message_that_find_unfolded_gives_its_room_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 25)?;
    // Matches in the first message, which Find unfolds, and in the last one, which it shows.
    let sql = "UPDATE turns SET prompt=prompt||? WHERE number IN (1,25)";
    let prompt = "\nneedle".repeat(20);
    fixture.db.execute(sql, [prompt]).unwrap();
    let mut h = Quiet::new(&fixture, root.path());
    h.run(4, vec![]);
    let folded = h.chat.transcript.measured[0].size.y;
    h.chat.open_find();
    h.run(2, vec![]);
    h.run(1, vec![Event::Text("needle".into())]);
    let until = Instant::now() + Duration::from_secs(20);
    while !h.chat.find.expand(1, 0) {
        assert!(Instant::now() < until, "Find found nothing");
        std::thread::sleep(Duration::from_millis(8));
        h.run(1, vec![]);
    }
    // Back from the first match is the last one.
    let back = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::SHIFT,
    };
    h.run(3, vec![]);
    if h.offset(None) < 600. {
        h.run(3, vec![back]);
    }
    assert!(h.offset(None) > 600.);
    h.chat.find.close();
    h.run(3, vec![]);
    assert_eq!(h.chat.transcript.measured[0].size.y, folded);
    Ok(())
}

#[test]
fn a_message_of_the_rail_is_shown_from_the_end_of_the_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 25)?;
    let mut h = fixture.window(root.path());
    h.state_mut().chat.rail.toggle();
    h.run_steps(3);
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("QUESTION 3".into()));
    wait(&mut h, |h| {
        h.query_by_role_and_label(Role::Button, "question 3")
            .is_some()
    });
    h.get_by_role_and_label(Role::Button, "question 3").click();
    h.run_steps(6);
    let at = h.get_by_role_and_label(Role::Label, "question 3").rect();
    assert!((0. ..200.).contains(&at.top()), "{at:?}");
    h.get_by_label("Jump to latest");
    Ok(())
}

#[test]
fn a_closed_chat_gives_up_its_turns_unless_its_reader_scrolled_up() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 142)?;
    let mut h = fixture.window(root.path());
    let close = |h: &mut WindowHarness| {
        h.state_mut().visible = false;
        h.run_steps(2);
        let frame = h.ctx.cumulative_frame_nr();
        h.state_mut().chat.release_closed(frame + 1);
    };
    close(&mut h);
    assert!(h.state().chat.turns.is_empty());
    fixture.add(143);
    h.state_mut().visible = true;
    h.run_steps(4);
    assert_eq!(page(&h), (119, 143));
    h.get_by_label("answer 143");
    assert!(h.query_by_label("Jump to latest").is_none());

    // The chat goes on while its tab is closed, so the newest page has other turns.
    detach(&mut h);
    move_to(&mut h, 400.);
    let anchor = h.state().chat.transcript.view.anchor.unwrap().number;
    let label = format!("question {anchor}");
    let y = h.get_by_label(&label).rect().top();
    close(&mut h);
    for number in 144..=154 {
        fixture.add(number);
    }
    assert!(anchor < 130);
    h.state_mut().visible = true;
    h.run_steps(4);
    assert_eq!(page(&h).1, 154);
    let after = h.get_by_label(&label).rect().top();
    assert!((after - y).abs() <= 2., "moved from {y} to {after}");
    Ok(())
}

#[test]
fn an_earlier_page_of_an_idle_chat_shows_what_was_allowed_in_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 56)?;
    fixture
        .db
        .execute(
            "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
             SELECT ?,chat,session,created,'Bash','done','You allowed Bash' FROM turns
             WHERE prompt='question 20'",
            [Uuid::new_v4().to_string()],
        )
        .unwrap();
    let mut h = fixture.window(root.path());
    detach(&mut h);
    move_to(&mut h, 120.);
    wait(&mut h, |h| page(h) == (7, 56));
    wait(&mut h, |h| h.query_by_label("You allowed Bash").is_some());
    Ok(())
}

#[test]
fn an_earlier_page_stays_when_something_takes_other_room_right_after_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 56)?;
    let mut h = fixture.window(root.path());
    // One pass a step, or none could come between the page and the next look at the chat.
    h.ctx
        .options_mut(|o| o.max_passes = std::num::NonZeroUsize::MIN);
    detach(&mut h);
    move_to(&mut h, 120.);
    let y = h.get_by_label("question 34").rect().top();
    let deadline = Instant::now() + Duration::from_secs(90);
    while page(&h) != (7, 56) {
        assert!(Instant::now() < deadline, "the earlier page did not come");
        std::thread::sleep(Duration::from_millis(1));
        h.step();
    }
    h.state_mut().chat.transcript.reflow();
    h.run_steps(4);
    assert_eq!(page(&h), (7, 56));
    let after = h.get_by_label("question 34").rect().top();
    assert!((after - y).abs() <= 2., "from {y} to {after}");
    Ok(())
}

#[test]
fn a_section_and_a_picture_change_the_room_of_their_turn_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 25)?;
    let answer = "UPDATE turns SET answer=?1 WHERE (number=5)=?2";
    let lines: String = (0..60).map(|n| format!("line {n}\n\n")).collect();
    fixture.db.execute(answer, params![lines, false]).unwrap();
    let inside = "text\n\n".repeat(20);
    let text = format!(
        "![shot](https://a.example/1.png)\n\n<details><summary>Log</summary>\n\n{inside}</details>"
    );
    fixture.db.execute(answer, params![text, true]).unwrap();
    let mut h = Quiet::new(&fixture, root.path());
    crate::image_decode::install(&h.ctx);
    let (go, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    crate::markdown::use_web(
        &h.ctx,
        std::sync::Arc::new(move |_| {
            let wait = Duration::from_secs(60);
            gate.lock()
                .unwrap()
                .recv_timeout(wait)
                .map_err(io::Error::other)?;
            let kind = image::ImageFormat::Png;
            Ok(crate::image_decode::fixtures::raster(kind, 30, 400))
        }),
    );
    h.run(4, vec![]);
    h.detach();
    let room = |h: &Quiet<'_>, turn: usize| h.chat.transcript.measured[turn - 1].size.y;
    let above = |h: &Quiet<'_>, turn: usize| -> f32 { (1..turn).map(|t| room(h, t) + 12.).sum() };
    h.offset(Some(above(&h, 5)));
    h.run(4, vec![]);
    let folded = room(&h, 5);
    h.click("Load image");
    h.click("Log");
    let open = room(&h, 5);
    assert!(open > folded + 300., "{folded} to {open}");

    // Out of sight again, too far above to be drawn, and only then the picture comes.
    h.offset(Some(above(&h, 6) + 260.));
    let texts = h.run(4, vec![]);
    let inside =
        |(text, y): &&(String, f32)| text.starts_with("line ") && (200. ..300.).contains(y);
    let (line, y) = texts.iter().find(inside).unwrap();
    go.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(top_of(&h.run(4, vec![]), line), *y);
    assert_eq!(room(&h, 5), open);
    // Back in sight it takes its room, and what is read stays where it was.
    h.offset(Some(h.offset(None) - 100.));
    let now = top_of(&h.run(4, vec![]), line);
    assert!(room(&h, 5) > open + 300., "{open} to {}", room(&h, 5));
    assert!((now - y - 100.).abs() < 2., "from {y} to {now}");
    Ok(())
}
