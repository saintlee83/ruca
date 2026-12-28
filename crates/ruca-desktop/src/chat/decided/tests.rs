use super::*;
use crate::chat::{
    Provider,
    rewind::tests::{Fixture, Window, click, wait},
    steps,
};
use egui::accesskit::Live;
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::chat::steps::Steer;
use std::io;

const HELD: &str = "Blocked by hook: Frozen";

fn notice(kind: Notice, action: &str, target: &str) -> Step {
    Step {
        notice: Some(kind),
        ..step(action, target)
    }
}

fn step(action: &str, target: &str) -> Step {
    Step {
        action: action.into(),
        target: target.into(),
        ..Step::default()
    }
}

/// How the turn of the message ended, and whether it did so just now.
fn ended(
    f: &Fixture,
    prompt: &str,
    (answer, error): (&str, Option<&str>),
    steps: &[Step],
    now: bool,
) {
    let state = if error.is_some() {
        "failed"
    } else {
        "completed"
    };
    let at = if now { timing::now_ms() } else { 1 };
    let steps = serde_json::to_string(steps).unwrap();
    let sql = "UPDATE turns SET state=?,answer=?,error=?,steps=?,finished=? WHERE prompt=?";
    let row = rusqlite::params![state, answer, error, steps, at, prompt];
    assert_eq!(f.db.execute(sql, row).unwrap(), 1);
}

fn picture(f: &Fixture) -> io::Result<Uuid> {
    let path = f.root.path().join("a.png");
    image::RgbaImage::new(8, 8).save(&path).unwrap();
    let bytes = std::fs::read(path)?;
    let chats = f.sessions.chats()?;
    let image = chats.attachment_start(f.id, "a.png", bytes.len() as u64, None)?;
    chats.attachment_append(f.id, image.id, 0, &bytes)?;
    chats.attachment_commit(f.id, image.id)?;
    let sql = "UPDATE turns SET image_ids=? WHERE prompt='Third question'";
    let ids = serde_json::to_string(&[image.id])?;
    f.db.execute(sql, [ids]).unwrap();
    Ok(image.id)
}

/// The rows that say it, and the screen reader's announcements.
fn told(h: &Window, text: &str) -> (usize, usize) {
    let all: Vec<_> = h.query_all_by_label(text).collect();
    let live = all
        .iter()
        .filter(|n| n.accesskit_node().live() != Live::Off);
    let live = live.count();
    (all.len() - live, live)
}

#[test]
fn a_message_that_a_hook_kept_from_the_agent_returns_with_its_pictures() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let image = picture(&f)?;
    let steps = [
        notice(Notice::Warned, "Claude warning", "Old\u{202e}"),
        notice(Notice::Held, "Blocked by hook", "Frozen"),
    ];
    ended(&f, "Third question", ("", Some(HELD)), &steps, true);
    let mut h = f.window();
    h.state_mut().prompt = "A draft".to_owned();
    // Its steps are folded, and it is said once.
    wait(&mut h, |h| told(h, HELD) == (1, 1));
    assert!(h.query_by_label_contains("Failed").is_none());
    assert_eq!(told(&h, "Claude warning: Old⟨U+202E⟩").0, 1);

    // No room for its picture: nothing changes.
    let ctx = h.ctx.clone();
    let chats = f.sessions.chats()?;
    let kept = |_| pictures::Kept::read(&ctx, &chats, f.id, image, "");
    let full = (0..pictures::MAX).map(kept).collect::<io::Result<_>>()?;
    h.state_mut().pictures.give_back(Some(f.id), true, full);
    h.run_steps(2);
    click(&mut h, "Edit message");
    wait(&mut h, |h| h.state().error.is_some());
    assert_eq!(h.state().composer(), "A draft");
    assert_eq!(h.state().pictures.count(), pictures::MAX);

    let mut h = f.window();
    h.state_mut().prompt = "A draft".to_owned();
    h.run_steps(2);
    click(&mut h, "Edit message");
    wait(&mut h, |h| h.state().decided.returning.is_none());
    assert_eq!(h.state().composer(), "A draft\n\nThird question");
    assert_eq!(h.state().pictures.count(), 1);
    // Nothing was sent, and nothing went away.
    assert!(h.state().pending.is_none());
    assert_eq!(chats.history(f.id, None, 9)?.len(), 3);
    Ok(())
}

#[test]
fn a_notice_is_not_announced_again_when_a_thought_before_it_goes() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let warned = "Claude warning: Old";
    let steps = [
        step("Thought", ""),
        notice(Notice::Warned, "Claude warning", "Old"),
    ];
    let set = |steps: &[Step]| ended(&f, "Third question", ("Done", None), steps, true);
    set(&steps);
    let mut h = f.window();
    wait(&mut h, |h| told(h, warned) == (1, 1));
    let said = |h: &Window| {
        let mut all = h.query_all_by_label(warned);
        let said = all.find(|n| n.accesskit_node().live() != Live::Off);
        said.map(|n| n.accesskit_node().id())
    };
    let before = said(&h);
    set(&steps[1..]);
    h.state_mut().updated = None;
    wait(&mut h, |h| h.state().turns[2].steps.len() == 1);
    h.run_steps(2);
    assert_eq!(said(&h), before);
    Ok(())
}

#[test]
fn a_message_kept_from_a_running_turn_returns_and_old_notices_are_no_news() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let steer = Step {
        steer: Some(Steer {
            images: vec![],
            after: 5,
        }),
        ..step(steps::STEERED, "One more")
    };
    let held = notice(Notice::Held, "Blocked by hook", "Frozen");
    let steps = [step("Ran", "make"), steer, held];
    ended(&f, "Third question", ("First", None), &steps, false);
    let switched = notice(Notice::Decided, "Claude switched models", "a → b");
    let steps = [step("Ran", "one"), switched, step("Ran", "two")];
    ended(&f, "Second question", ("Done", None), &steps, false);
    let mut h = f.window();
    wait(&mut h, |h| told(h, HELD).0 == 1);
    // Longer than it takes to announce one.
    let start = std::time::Instant::now();
    while start.elapsed().as_millis() < 800 {
        h.run_steps(1);
    }
    assert_eq!(told(&h, HELD), (1, 0));
    // Folded, only what the agent decided is there; else it stands where it happened.
    let switched = "Claude switched models: a → b";
    assert_eq!(told(&h, switched), (1, 0));
    assert!(h.query_by_label("one").is_none());
    let worked = h.query_all_by_label_contains("Worked for");
    let counts: Vec<_> = worked
        .filter_map(|n| n.accesskit_node().description())
        .collect();
    assert!(counts.ends_with(&["2 steps".to_owned(), "1 step".to_owned()]));
    let turn = h.state().turns[1].number;
    h.state_mut().unfolded.insert(turn);
    h.run_steps(3);
    assert_eq!(told(&h, switched), (1, 0));
    let top = |label: &str| h.get_by_label(label).rect().top();
    assert!(top("one") < top(switched) && top(switched) < top("two"));

    click(&mut h, "Edit message");
    wait(&mut h, |h| h.state().decided.returning.is_none());
    assert_eq!(h.state().composer(), "One more");
    Ok(())
}

#[test]
fn find_goes_through_what_the_agent_decided_folded_and_open() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let steps = [
        step("Ran", "make"),
        notice(
            Notice::Decided,
            "Claude switched models",
            "needle a → needle b",
        ),
        step("Ran", "a needle that is not looked for"),
        notice(Notice::Warned, "Claude warning", "One more\u{202e}needle"),
    ];
    ended(
        &f,
        "Third question",
        ("The last needle", None),
        &steps,
        false,
    );
    let mut h = f.window();
    h.run_steps(2);
    h.state_mut().open_find();
    h.run_steps(2);
    let typed = egui::Event::Text("needle".into());
    h.input_mut().events.push(typed);
    let warning = crate::theme::palette(&h.ctx).status_warning;
    let mut rows = vec![];
    for open in [false, true] {
        if open {
            let turn = h.state().turns[2].number;
            h.state_mut().unfolded.insert(turn);
        }
        let mut at = vec![];
        for n in 1..=4 {
            let place = format!("{n}/4");
            wait(&mut h, |h| h.query_by_label(&place).is_some());
            h.run_steps(4);
            let shapes = h.output().shapes.iter();
            let marked = shapes.filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.stroke.color == warning => Some(rect.rect),
                _ => None,
            });
            let marked: Vec<_> = marked.collect();
            assert_eq!(marked.len(), 1, "{place}, open: {open}");
            at.push(marked[0].center());
            h.key_press(egui::Key::Enter);
        }
        assert!(at[0].x < at[1].x && at[0].y == at[1].y, "{at:?}");
        assert!(at[1].y < at[2].y && at[2].y < at[3].y, "{at:?}");
        rows.push(at);
    }
    assert!(rows[0] != rows[1], "the turn did not open");
    Ok(())
}
