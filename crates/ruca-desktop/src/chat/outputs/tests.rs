use super::*;
use crate::chat::{
    edit_cards::tests::{Window, click, drawn, window},
    walk::tests::painted,
};
use eframe::egui::Pos2;
use egui_kittest::{Harness, kittest::Queryable};
use rusqlite::{Connection, params};
use std::{io, path::Path, time::Duration};

type View = Harness<'static, Window>;

fn ran(output: &str, whole: bool) -> Step {
    Step {
        action: "Ran".into(),
        target: "make".into(),
        id: Some("a".into()),
        output: Some(output.into()),
        whole,
        ended_ms: Some(1),
        ..Step::default()
    }
}

/// The start of an output as the steps hold it.
fn start(text: &str) -> String {
    format!("{}…", text.chars().take(4096).collect::<String>())
}

fn numbered(lines: usize) -> String {
    let lines: Vec<_> = (1..=lines).map(|n| format!("line {n}.")).collect();
    lines.join("\n")
}

fn database(root: &Path) -> Connection {
    Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap()
}

fn keep(root: &Path, first: &str, last: &str, left_out: u64) {
    let sql = "INSERT INTO chat_tool_outputs(session,step,bytes,left_out,first,last)
               SELECT session,'a',1,?,?,? FROM turns";
    let row = params![left_out, first, last];
    database(root).execute(sql, row).unwrap();
}

/// Opens the only output, and waits for all of it.
fn open(h: &mut View) {
    if !drawn(h, "Output") {
        click(h, "Worked for 2s");
    }
    click(h, "Output");
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while drawn(h, "Loading all of the output…") {
        assert!(std::time::Instant::now() < until, "it never came");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(2);
    }
    h.run_steps(2);
}

fn press(h: &mut View, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

#[test]
fn an_open_output_is_read_whole_and_scrolls_within_itself() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let text = numbered(5000);
    let mut h = window(root.path(), &[vec![ran(&start(&text), true)]])?;
    keep(root.path(), &text, "", 0);
    open(&mut h);
    let line = |h: &View, n: usize| painted(h, &format!("line {n}."));
    assert!(line(&h, 1).is_some() && line(&h, 5000).is_none());
    // Only what is in sight is laid out.
    assert!(!drawn(&h, "line 100."));
    let place = h.get_by_label("Tool output").rect();
    assert!(place.height() <= HEIGHT + 2. * PAD);

    h.get_by_label("Tool output").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowDown);
    assert!(line(&h, 1).is_none() && line(&h, 2).is_some());
    press(&mut h, Key::PageDown);
    assert!(line(&h, 2).is_none());
    press(&mut h, Key::End);
    assert!(line(&h, 5000).is_some());
    assert_eq!(h.get_by_label("Tool output").rect(), place);
    press(&mut h, Key::Home);
    assert!(line(&h, 1).is_some());

    h.get_by_label("Copy output").click();
    h.run_steps(1);
    let copied =
        h.output().platform_output.commands.iter().any(
            |command| matches!(command, egui::OutputCommand::CopyText(copied) if *copied == text),
        );
    assert!(copied);
    // Folded again, it is let go of.
    click(&mut h, "Output");
    h.run_steps(20);
    assert!(h.state().chat.outputs.0.is_empty());
    Ok(())
}

#[test]
fn a_failed_command_opens_at_its_end_and_says_what_was_left_out() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut step = ran(&start(&numbered(5000)), true);
    (step.failed, step.exit) = (true, Some(2));
    let mut h = window(root.path(), &[vec![step]])?;
    let last = format!("{}\nerror: it broke", numbered(100));
    keep(root.path(), &numbered(5000), &last, 3 * 1024 * 1024);
    open(&mut h);
    assert!(painted(&h, "error: it broke").is_some());
    let first = size(numbered(5000).len() as u64);
    assert!(drawn(
        &h,
        &format!("Showing the first {first} and the last ")
    ));
    // Where the two ends meet, the text says so too.
    let text = &h.state().chat.outputs.0.values().next().unwrap().text;
    assert!(text.contains("line 5000.\n\n[… 3.0 MB left out …]\n\nline 1."));
    Ok(())
}

#[test]
fn what_was_not_kept_is_said() -> io::Result<()> {
    let lost = "The rest of this output was not kept.";
    let long = start(&numbered(5000));
    let root = tempfile::tempdir()?;
    // As an earlier Ruca kept it, with a terminal's own signs.
    let old = format!("\u{1b}[31mred\u{1b}[0m\r\n{long}");
    let old: String = old.chars().take(4096).chain(['…']).collect();
    let mut h = window(root.path(), &[vec![ran(&old, false)]])?;
    open(&mut h);
    assert!(drawn(&h, lost));
    assert!(painted(&h, "red").is_some() && painted(&h, "[31m").is_none());

    // One that still runs may bring the rest.
    let mut running = ran(&long, false);
    running.ended_ms = None;
    let turn = &mut h.state_mut().chat.turns[0];
    (turn.steps, turn.state) = (vec![running], "running".into());
    h.state_mut().chat.updated = Some(std::time::Instant::now() + Duration::from_secs(3600));
    h.run_steps(2);
    assert!(drawn(&h, "Tool output") && !drawn(&h, lost));

    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[vec![ran("all of it", false)]])?;
    open(&mut h);
    assert!(painted(&h, "all of it").is_some() && !drawn(&h, lost));
    // Nothing to scroll, so it is no stop for the keys.
    assert!(!drawn(&h, "Tool output"));

    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[vec![ran(&long, true)]])?;
    open(&mut h);
    assert!(drawn(
        &h,
        "The rest was removed to make room for newer output."
    ));
    assert!(painted(&h, "line 1.").is_some());
    Ok(())
}

#[test]
fn one_that_cannot_be_read_can_be_tried_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let text = numbered(5000);
    let mut h = window(root.path(), &[vec![ran(&start(&text), true)]])?;
    let db = database(root.path());
    db.execute_batch("ALTER TABLE chat_tool_outputs RENAME COLUMN first TO other")
        .unwrap();
    open(&mut h);
    assert!(drawn(&h, "Couldn't load all of the output: "));
    assert!(painted(&h, "line 1.").is_some());
    db.execute_batch("ALTER TABLE chat_tool_outputs RENAME COLUMN other TO first")
        .unwrap();
    keep(root.path(), &text, "", 0);
    click(&mut h, "Try again");
    std::thread::sleep(Duration::from_millis(50));
    h.run_steps(4);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while drawn(&h, "Loading all of the output…") {
        assert!(std::time::Instant::now() < until, "it never came");
        h.run_steps(2);
    }
    assert!(!drawn(&h, "Couldn't load") && !drawn(&h, "Try again"));
    Ok(())
}

#[test]
fn the_wheel_scrolls_the_box_under_the_pointer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[vec![ran(&numbered(200), false)]])?;
    open(&mut h);
    let place = h.get_by_label("Tool output").rect();
    let at: Pos2 = place.center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for _ in 0..4 {
        h.input_mut().events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., -100.),
            modifiers: Modifiers::NONE,
        });
        h.run_steps(6);
    }
    assert!(painted(&h, "line 1.").is_none());
    assert_eq!(h.get_by_label("Tool output").rect(), place);
    Ok(())
}

#[test]
fn long_lines_go_on_in_the_next_row_at_whole_characters() {
    let wide = |c| if c == '한' { 2. } else { 1. };
    let of = |text: &str| -> Vec<String> {
        let rows = rows(text, 4., wide);
        let ends = rows.iter().skip(1).copied().chain([text.len()]);
        let lines = rows.iter().zip(ends).map(|(from, to)| &text[*from..to]);
        lines
            .map(|line| line.trim_end_matches('\n').to_owned())
            .collect()
    };
    assert_eq!(of(""), [""]);
    assert_eq!(of("abcd\nef\n\ng"), ["abcd", "ef", "", "g"]);
    assert_eq!(of("abcdef한한한"), ["abcd", "ef한", "한한"]);
    // One wider than the room stands alone instead of going round for ever.
    assert_eq!(rows("한한", 1., wide), [0, 3]);
}
