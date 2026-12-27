use super::*;
use crate::chat::{
    edit_cards::tests::{click, window},
    steps::{self, Step},
    transcript::tests::{Fixture, Quiet, top_of},
};
use egui::{Event, Modifiers, PointerButton};
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::chat::{decided::Notice, steps::Steer};
use std::{
    io,
    time::{Duration, Instant},
};

/// What a turn said and did: after each passage it read these files.
fn told(passages: &[(&str, &[&str])]) -> (String, Vec<Step>) {
    let (mut answer, mut steps) = (String::new(), vec![]);
    for (words, files) in passages {
        if !answer.is_empty() {
            answer += "\n\n";
        }
        answer += words;
        steps.extend(files.iter().map(|file| Step {
            action: "Read".into(),
            target: (*file).into(),
            after: Some(answer.len()),
            ..Step::default()
        }));
    }
    (answer, steps)
}

/// So many passages with a file after each, and then the last words.
fn long(count: usize, last: &str) -> (String, Vec<Step>) {
    let (mut answer, mut steps) = (String::new(), vec![]);
    for n in 0..count {
        let passage = format!("Passage {n}");
        let (words, step) = told(&[(&passage, &[&format!("{n}.rs")])]);
        answer += &format!("{}{words}", if n == 0 { "" } else { "\n\n" });
        let place = Some(answer.len());
        steps.extend(step.into_iter().map(|step| Step {
            after: place,
            ..step
        }));
    }
    (format!("{answer}\n\n{last}"), steps)
}

/// The turns stay as they are set, without a new read.
fn set(h: &mut Quiet<'_>, change: impl FnOnce(&mut Vec<Turn>)) {
    change(&mut h.chat.turns);
    h.chat.updated = Some(Instant::now() + Duration::from_secs(3600));
}

fn runs(h: &mut Quiet<'_>, (answer, steps): (String, Vec<Step>)) {
    set(h, |turns| {
        let turn = turns.last_mut().unwrap();
        (turn.state, turn.finished_ms) = ("running".into(), None);
        (turn.answer, turn.steps) = (answer, steps);
    });
    h.run(6, vec![]);
}

fn ends(h: &mut Quiet<'_>) {
    set(h, |turns| {
        let turn = turns.last_mut().unwrap();
        turn.state = "completed".into();
        turn.finished_ms = Some(turn.created_ms + 2000);
    });
}

fn painted(texts: &[(String, f32)], wanted: &str) -> bool {
    texts.iter().any(|(text, _)| text == wanted)
}

fn press(h: &mut Quiet<'_>, pos: egui::Pos2, pressed: bool) -> Vec<(String, f32)> {
    let button = Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    h.run(1, vec![Event::PointerMoved(pos), button])
}

#[test]
fn words_and_tools_stand_in_the_order_in_which_they_came() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 2)?;
    let mut h = Quiet::new(&fixture, root.path());
    h.run(4, vec![]);
    let (answer, mut steps) = told(&[
        ("First words", &["a.rs"]),
        ("Then these", &["b.rs", "c.rs"]),
        ("Last words", &["d.rs", "e.rs"]),
    ]);
    runs(&mut h, (answer.clone(), steps.clone()));
    let texts = h.run(1, vec![]);
    let order = [
        "Working",
        "First words",
        "Read a.rs",
        "Then these",
        "Read 2 files",
        "Last words",
        "Reading 2 files",
    ];
    let tops: Vec<_> = order.iter().map(|text| top_of(&texts, text)).collect();
    assert!(tops.is_sorted(), "{tops:?}");

    // One that a message of the user's went into keeps the words before that when it folds.
    steps.insert(
        1,
        Step {
            action: steps::STEERED.into(),
            target: "And quickly".into(),
            steer: Some(Steer {
                after: "First words".len(),
                ..Steer::default()
            }),
            ..Step::default()
        },
    );
    set(&mut h, |turns| {
        turns.truncate(1);
        let turn = &mut turns[0];
        (turn.answer, turn.steps, turn.finished_ms) = (answer, steps, Some(3000));
    });
    let texts = h.run(6, vec![]);
    let order = ["First words", "And quickly", "Last words"];
    let tops: Vec<_> = order.iter().map(|text| top_of(&texts, text)).collect();
    assert!(
        tops.is_sorted() && !painted(&texts, "Then these"),
        "{tops:?}"
    );

    // Nobody knows where the steps of an earlier Ruca stood.
    let (answer, mut steps) = told(&[("First words", &["a.rs"]), ("Last words", &["b.rs"])]);
    steps.iter_mut().for_each(|step| step.after = None);
    runs(&mut h, (answer, steps));
    let texts = h.run(1, vec![]);
    let order = ["a.rs", "b.rs", "First words", "Last words"];
    let tops: Vec<_> = order.iter().map(|text| top_of(&texts, text)).collect();
    assert!(tops.is_sorted(), "{tops:?}");
    Ok(())
}

fn notice(action: &str, after: usize) -> Step {
    Step {
        action: action.into(),
        target: "why".into(),
        notice: Some(Notice::Decided),
        after: Some(after),
        ..Step::default()
    }
}

#[test]
fn what_the_agent_decided_stands_between_its_words_and_stays_when_they_fold() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 2)?;
    let mut h = Quiet::new(&fixture, root.path());
    h.run(4, vec![]);
    set(&mut h, |turns| turns.truncate(1));
    let (answer, mut steps) = told(&[
        ("First words", &["a.rs"]),
        ("Its answer", &[]),
        ("Then these", &["b.rs"]),
        ("Last words", &[]),
    ]);
    let end = |words: &str| answer.find(words).unwrap() + words.len();
    let answered = end("Its answer");
    steps.insert(1, notice("Stop hook feedback", answered));
    steps.insert(1, notice("Codex Stop hook failed", answered));
    steps.insert(1, notice("Codex switched models", end("First words")));
    runs(&mut h, (answer, steps));
    let order = [
        "First words",
        "Read a.rs",
        "Codex switched models: why",
        "Its answer",
        "Codex Stop hook failed: why",
        "Stop hook feedback: why",
        "Then these",
        "Read b.rs",
        "Last words",
    ];
    let tops = |texts: &[(String, f32)], order: &[&str]| -> Vec<_> {
        order.iter().map(|text| top_of(texts, text)).collect()
    };
    let all = tops(&h.run(1, vec![]), &order);
    assert!(all.is_sorted(), "{all:?}");
    ends(&mut h);
    h.run(4, vec![]);
    h.click("Worked for 2s");
    let texts = h.run(4, vec![]);
    for gone in ["First words", "Read a.rs", "Then these", "Read b.rs"] {
        assert!(!painted(&texts, gone), "{gone}");
    }
    // What it said before a hook sent it back to work was its answer.
    let left = tops(&texts, &[order[2], order[3], order[4], order[5], order[8]]);
    assert!(left.is_sorted(), "{left:?}");
    Ok(())
}

#[test]
fn a_turn_that_is_over_folds_and_what_is_read_stays_where_it_is() -> io::Result<()> {
    let words: String = (0..60).map(|n| format!("line {n}\n\n")).collect();
    // Read at its end, and further up in its last words.
    for (last, read, away) in [
        ("The last words", "The last words", false),
        (&*words, "line 30", true),
    ] {
        let root = tempfile::tempdir()?;
        let fixture = Fixture::new(root.path(), 3)?;
        let mut h = Quiet::new(&fixture, root.path());
        h.run(4, vec![]);
        let (answer, mut steps) = long(30, last);
        steps.insert(10, notice("Codex switched models", steps[9].after.unwrap()));
        runs(&mut h, (answer, steps));
        let read = if away {
            h.detach();
            let texts = h.run(1, vec![]);
            let middle = |y: &f32| (200. ..400.).contains(y);
            let line = texts
                .iter()
                .find(|(text, y)| text.starts_with("line ") && middle(y));
            line.unwrap().0.clone()
        } else {
            read.to_owned()
        };
        let folds = |h: &Quiet<'_>| h.chat.transcript.measured_height(2);
        let open = folds(&h);
        // Nothing folds under a pressed pointer.
        let aside = egui::pos2(4., 300.);
        press(&mut h, aside, true);
        ends(&mut h);
        let y = top_of(&h.run(8, vec![]), &read);
        assert!(folds(&h) > open - 100.);
        press(&mut h, aside, false);
        for _ in 0..8 {
            let texts = h.run(1, vec![]);
            assert!((top_of(&texts, &read) - y).abs() < 1.5, "{read}");
        }
        assert!(folds(&h) < open - 1000., "{} of {open}", folds(&h));
        assert_eq!(h.chat.transcript.follows(), !away);
        if !away {
            // Its line opens it, and closes it again.
            h.offset(Some(0.));
            h.run(3, vec![]);
            assert!(painted(&h.run(1, vec![]), "Worked for 2s"));
            h.click("Worked for 2s");
            assert!(painted(&h.run(1, vec![]), "Passage 0"));
            h.click("Worked for 2s");
            assert!(!painted(&h.run(1, vec![]), "Passage 0"));
        }
    }
    Ok(())
}

#[test]
fn a_turn_stays_open_while_text_in_it_is_selected() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 3)?;
    let mut h = Quiet::new(&fixture, root.path());
    h.run(4, vec![]);
    let (answer, steps) = long(30, "The last words");
    runs(&mut h, (answer.clone(), steps.clone()));
    let has =
        |h: &Quiet<'_>| egui::text_selection::LabelSelectionState::load(&h.ctx).has_selection();
    let at = |h: &Quiet<'_>, text: &str| h.places.iter().find(|(is, _)| is == text).unwrap().1;
    let middle = at(&h, "The last words");
    press(&mut h, middle - vec2(30., 0.), true);
    h.run(2, vec![Event::PointerMoved(middle + vec2(30., 0.))]);
    press(&mut h, middle + vec2(30., 0.), false);
    h.run(3, vec![]);
    assert!(has(&h));
    // They are not the last ones any more, and stay what is selected.
    let mut more = steps.clone();
    more.push(Step {
        after: Some(answer.len()),
        ..steps[0].clone()
    });
    runs(&mut h, (format!("{answer}\n\nMore words"), more));
    assert!(has(&h));
    ends(&mut h);
    assert!(painted(&h.run(8, vec![]), "Passage 29") && has(&h));
    let escape = Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.run(1, vec![escape]);
    assert!(!painted(&h.run(8, vec![]), "Passage 29") && !has(&h));
    Ok(())
}

#[test]
fn a_short_turn_folds_once_the_next_one_begins() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 2)?;
    let mut h = Quiet::new(&fixture, root.path());
    h.run(4, vec![]);
    set(&mut h, |turns| drop(turns.remove(0)));
    runs(&mut h, long(2, "The last words"));
    ends(&mut h);
    // Its last words would have to move.
    assert!(painted(&h.run(8, vec![]), "Passage 1"));
    set(&mut h, |turns| {
        let mut next = turns[0].clone();
        (next.number, next.session) = (3, crate::chat::Uuid::new_v4());
        (next.answer, next.steps) = (String::new(), vec![]);
        (next.state, next.finished_ms) = ("running".into(), None);
        turns.push(next);
    });
    let texts = h.run(8, vec![]);
    assert!(!painted(&texts, "Passage 1") && painted(&texts, "The last words"));
    Ok(())
}

#[test]
fn a_long_turn_costs_what_is_in_sight_of_it() -> io::Result<()> {
    let mut seen = vec![];
    for (passages, tools) in [(20, 10), (200, 10), (2, 20), (2, 1000)] {
        let root = tempfile::tempdir()?;
        let fixture = Fixture::new(root.path(), 2)?;
        let mut h = Quiet::new(&fixture, root.path());
        h.run(4, vec![]);
        let files: Vec<_> = (0..tools).map(|n| format!("{n}.rs")).collect();
        let files: Vec<_> = files.iter().map(String::as_str).collect();
        let words: Vec<_> = (0..passages).map(|n| format!("Passage {n}")).collect();
        let all: Vec<_> = words.iter().map(|words| (&**words, &*files)).collect();
        runs(&mut h, told(&all));
        if passages == 2 {
            // Nor do the steps of an open run.
            h.click(&format!("Reading {tools} files"));
        }
        h.run(10, vec![]);
        let end = h.offset(None);
        seen.push((passages, h.laid_out()));
        let start = Instant::now();
        h.run(50, vec![]);
        eprintln!(
            "{passages} passages, {tools} tools after each: {:?} a frame",
            start.elapsed() / 50
        );
        // All of its parts keep their room.
        h.detach();
        h.offset(Some(0.));
        h.run(10, vec![]);
        h.offset(Some(1e6));
        h.run(4, vec![]);
        assert!((h.offset(None) - end).abs() < 2.);
    }
    assert!(seen[1].1 < seen[0].1 + 20, "{seen:?}");
    assert!(seen[3].1 < seen[2].1 + 40, "{seen:?}");
    Ok(())
}

#[test]
fn find_opens_the_turn_that_folds_what_it_finds() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::new(root.path(), 2)?;
    let (answer, steps) = long(40, "The last words");
    let answer = answer.replace("Passage 20", "A needle 9");
    let sql = "UPDATE turns SET answer=?,steps=?,finished=created WHERE number=1";
    let row = rusqlite::params![answer, serde_json::to_string(&steps)?];
    fixture.db.execute(sql, row).unwrap();
    let mut h = Quiet::new(&fixture, root.path());
    let texts = h.run(4, vec![]);
    assert!(painted(&texts, "The last words") && !painted(&texts, "A needle 9"));
    h.chat.open_find();
    h.run(2, vec![]);
    h.run(1, vec![Event::Text("needle".into())]);
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let texts = h.run(1, vec![]);
        let found = texts.iter().find(|(text, _)| text == "A needle 9");
        if found.is_some_and(|(_, y)| (0. ..650.).contains(y)) {
            break;
        }
        assert!(Instant::now() < until, "Find shows nothing");
        std::thread::sleep(Duration::from_millis(8));
    }
    // It stays open where the reader was led.
    h.chat.find.close();
    assert!(painted(&h.run(8, vec![]), "A needle 9"));
    Ok(())
}

#[test]
fn the_last_words_and_the_whole_reply_are_copied_apart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[vec![]])?;
    assert!(h.query_by_label("Copy whole reply").is_none());
    let (answer, mut steps) = told(&[("First words", &["a.rs", "b.rs"]), ("Last words", &[])]);
    steps[0].failed = true;
    let chat = &mut h.state_mut().chat;
    let turn = &mut chat.turns[0];
    (turn.answer, turn.steps) = (answer.clone(), steps);
    chat.updated = Some(Instant::now() + Duration::from_secs(3600));
    h.run_steps(4);
    for (label, copied) in [
        ("Copy message", "Last words"),
        ("Copy whole reply", &*answer),
    ] {
        h.get_by_label(label).click();
        h.step();
        let wanted = egui::OutputCommand::CopyText(copied.into());
        assert!(h.output().platform_output.commands.contains(&wanted));
    }
    // A fold says whether it is open, and how much is in it.
    let line = |h: &egui_kittest::Harness<'static, _>, label: &str| {
        let node = h.get_by_label(label);
        let node = node.accesskit_node();
        let open = node.toggled() == Some(egui::accesskit::Toggled::True);
        (open, node.description())
    };
    let what = Some("2 steps, 1 failed".to_owned());
    assert_eq!(line(&h, "Worked for 2s"), (false, what.clone()));
    click(&mut h, "Worked for 2s");
    assert_eq!(line(&h, "Worked for 2s"), (true, what));
    let run = "Read 2 files, 1 failed";
    assert!(!line(&h, run).0);
    click(&mut h, run);
    assert!(line(&h, run).0);
    h.get_by_label("a.rs");
    Ok(())
}
