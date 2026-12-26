use super::*;
use crate::chat::{edit_cards::tests::edit, outputs::tests::seen};
use eframe::egui::{Event, TextEdit, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::edits::Kind;
use ruca_sessions::chat::steps::Step;
use std::{
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

struct Pane {
    view: View,
    sessions: Store,
    cwd: PathBuf,
    turns: Arc<Vec<Turn>>,
    scroll: Option<f32>,
    draft: String,
    works: bool,
    waits: bool,
    asked: Option<FileAction>,
}

type Window = Harness<'static, Pane>;

fn composer() -> Id {
    Id::new("cli-composer")
}

impl Pane {
    fn new(root: &Path, turns: Vec<Turn>) -> io::Result<Self> {
        Ok(Self {
            view: View::default(),
            sessions: Store::at(root)?,
            cwd: root.to_owned(),
            turns: Arc::new(turns),
            scroll: None,
            draft: String::new(),
            works: false,
            waits: false,
            asked: None,
        })
    }

    fn draw(&mut self, ui: &mut Ui) {
        let appearance = Default::default();
        let place = Place {
            sessions: &self.sessions,
            workspace: Workspace {
                active: true,
                drafts: None,
                changed_files: true,
                behavior: Default::default(),
                cwd: &self.cwd,
                files: None,
                pictures: None,
                peers: &[],
            },
            width: "comfortable",
            appearance: &appearance,
        };
        self.view.frame(ui.ctx(), place).show(ui, |ui| {
            let turns = &self.turns;
            self.view.begin(ui, place, turns, None, composer(), true);
            ui.add(TextEdit::singleline(&mut self.draft).id(composer()));
            let shown = Shown {
                agent: Provider::Claude,
                turns,
                chat: None,
                cwd: &self.cwd,
                earlier: false,
                works: self.works,
                waits: self.waits,
            };
            let scroll = &mut self.scroll;
            let below = |ui: &mut Ui| {
                ui.label("The terminal");
            };
            let asked = self.view.show(ui, place, &shown, composer(), scroll, below);
            self.asked = asked.or(self.asked.take());
        });
    }
}

fn paint(root: &Path, turns: Vec<Turn>) -> io::Result<Window> {
    let mut h = Harness::builder()
        .with_size(vec2(700., 500.))
        .build_ui_state(|ui, pane: &mut Pane| pane.draw(ui), Pane::new(root, turns)?);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok(h)
}

fn turn(number: u64, prompt: &str, answer: &str) -> Turn {
    Turn {
        number,
        session: Uuid::from_u128(number.into()),
        state: "completed".into(),
        prompt: prompt.into(),
        image_attachments: vec![],
        answer: answer.into(),
        error: None,
        created_ms: number * 1000,
        steps: vec![],
        finished_ms: Some(number * 1000 + 2000),
        context_cleared: false,
    }
}

fn long(number: u64) -> Turn {
    turn(
        number,
        &format!("prompt {number}"),
        &format!("answer {number}\n\n").repeat(9),
    )
}

#[test]
fn an_agent_s_answer_has_markdown_its_steps_and_links_as_in_a_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let answer =
        "**Done**, see [the code](src/a.rs#L3).\n\n```rust\nfn main() {}\n```\n\n<b>bold</b>";
    let changed = root.path().join("src/a.rs");
    let mut done = turn(1, "Fix it", answer);
    done.steps = vec![
        Step {
            action: "Ran".into(),
            target: "cargo test".into(),
            id: Some("a".into()),
            output: Some("all passed".into()),
            ended_ms: Some(1),
            ..Step::default()
        },
        edit(
            changed.to_str().unwrap(),
            Kind::Edited,
            "@@ -1,1 +1,1 @@\n-a\n+b\n",
        ),
    ];
    let mut h = paint(root.path(), vec![done])?;
    assert!(seen(&h, "Fix it").is_some());
    assert!(seen(&h, "Done").is_some() && seen(&h, "**").is_none());
    h.get_by_label("Copy code");
    h.get_by_label("Copy message");
    // The files it changed stand below, its steps are a click away.
    assert!(seen(&h, "a.rs").is_some());
    assert!(seen(&h, "cargo test").is_none());
    h.get_by_label("Worked for 2s").click();
    h.run_steps(3);
    assert!(seen(&h, "cargo test").is_some());
    h.get_by_role_and_label(Role::Link, "the code").click();
    h.run_steps(3);
    let asked = h.state_mut().asked.take();
    assert!(matches!(asked, Some(FileAction::Open(link)) if link == "src/a.rs#L3"));
    Ok(())
}

#[test]
fn an_agent_that_waits_for_an_answer_never_looks_at_work_or_done() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut now = turn(1, "Fix it", "");
    (now.state, now.finished_ms) = ("running".into(), None);
    let mut h = paint(root.path(), vec![turn(0, "Before", "ok"), now])?;
    h.state_mut().works = true;
    h.run_steps(2);
    assert!(seen(&h, "Working for ").is_some());
    let asks = "Waiting for your answer in the terminal";
    h.state_mut().waits = true;
    h.run_steps(2);
    assert!(seen(&h, asks).is_some() && seen(&h, "Working for ").is_none());
    // It has not written yet what it works on.
    Arc::make_mut(&mut h.state_mut().turns).pop();
    h.run_steps(2);
    assert!(seen(&h, asks).is_some());
    h.state_mut().waits = false;
    h.run_steps(2);
    assert!(seen(&h, "Working").is_some());
    h.state_mut().works = false;
    h.run_steps(2);
    assert!(seen(&h, "Working").is_none());
    Ok(())
}

#[test]
fn what_is_read_stays_in_place_when_old_turns_leave_and_the_end_is_followed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = paint(root.path(), (1..12).map(long).collect())?;
    assert!(h.state().scroll.is_none() && seen(&h, "The terminal").is_some());
    let next = |h: &mut Window, number: u64| {
        let turns = Arc::make_mut(&mut h.state_mut().turns);
        turns.drain(..2);
        turns.push(long(number));
        h.state_mut().view.changed();
        h.run_steps(4);
    };
    next(&mut h, 12);
    assert!(h.state().scroll.is_none() && seen(&h, "The terminal").is_some());

    h.state_mut().scroll = Some(1000.);
    h.run_steps(3);
    let (prompt, before) = (3..12)
        .map(|number| format!("prompt {number}"))
        .find_map(|prompt| Some((seen(&h, &prompt)?, prompt)))
        .map(|(at, prompt)| (prompt, at))
        .expect("a turn begins in view");
    next(&mut h, 13);
    let after = seen(&h, &prompt).expect("the turn is still in view");
    assert!((after.top() - before.top()).abs() < 1., "{before} {after}");

    h.state_mut().view.latest();
    next(&mut h, 14);
    assert!(h.state().scroll.is_none() && seen(&h, "The terminal").is_some());
    Ok(())
}

#[test]
fn turns_out_of_view_are_not_laid_out() -> io::Result<()> {
    let mut texts = vec![];
    for turns in [5, 25] {
        let root = tempfile::tempdir()?;
        let mut pane = Pane::new(root.path(), (1..=turns).map(long).collect())?;
        // The harness stands in for a screen reader, for which every turn is drawn.
        let ctx = egui::Context::default();
        crate::configure_style(&ctx);
        for frame in 0..10 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(700., 500.),
                )),
                time: Some(f64::from(frame)),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| pane.draw(ui));
            });
        }
        texts.push(ctx.fonts(|fonts| fonts.num_galleys_in_cache()));
    }
    assert!(texts[1] < texts[0] + 10, "{texts:?}");
    Ok(())
}

#[test]
fn find_goes_through_the_prompts_and_answers_and_leads_to_a_match() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut turns: Vec<_> = (1..12).map(long).collect();
    turns[1].answer.push_str("the **needle** here");
    turns[8].prompt.push_str(" needle");
    let mut h = paint(root.path(), turns)?;
    h.state_mut().view.open_find();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("needle".into()));
    let until = Instant::now() + Duration::from_secs(30);
    while h.query_by_label("1/2").is_none() {
        assert!(Instant::now() < until, "nothing was found");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    h.run_steps(30);
    assert!(seen(&h, "here").is_some());
    h.key_press(egui::Key::Enter);
    h.run_steps(30);
    assert!(seen(&h, "prompt 9 needle").is_some());
    // It goes on in what comes while it is open.
    let turns = Arc::make_mut(&mut h.state_mut().turns);
    turns.push(turn(12, "a third needle", ""));
    h.state_mut().view.changed();
    while h.query_by_label("2/3").is_none() {
        assert!(Instant::now() < until, "the new turn was not looked at");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    Ok(())
}
