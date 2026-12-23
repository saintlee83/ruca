use super::*;
use crate::chat::{
    Chat,
    edit_cards::tests::{PATCH, Window, click, drawn, edit, window},
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::edits::Kind;
use std::io;

fn text(text: &str) -> Text {
    Text {
        text: text.into(),
        cut: false,
    }
}

fn started(name: &str, state: State, steps: Vec<Step>, answer: &str) -> Step {
    Step {
        action: "Started agent".into(),
        target: name.into(),
        agent: Some(Box::new(Subagent {
            name: name.into(),
            role: "general-purpose".into(),
            prompt: text(&format!("Please: {name}")),
            state,
            calls: Some(steps.len()),
            steps,
            answer: text(answer),
            ..Subagent::default()
        })),
        ..Step::default()
    }
}

fn read(target: &str) -> Step {
    Step {
        action: "Read".into(),
        target: target.into(),
        ..Step::default()
    }
}

fn folds(h: &Harness<'static, Window>) -> usize {
    let chat: &Chat = &h.state().chat;
    chat.subagents.open.len()
}

#[test]
fn a_row_says_how_a_subagent_stands_and_unfolds_what_it_did() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let inner = started(
        "Inner",
        State::Failed,
        vec![read("inner.rs")],
        "Out of room",
    );
    let steps = vec![
        read("main.rs"),
        started(
            "Outer",
            State::Completed,
            vec![read("outer.rs"), inner],
            "All sorted",
        ),
        started("Cut off", State::Working, vec![], ""),
    ];
    let mut h = window(root.path(), &[steps])?;
    click(&mut h, "Worked for 2s");
    assert!(drawn(
        &h,
        "Outer, General purpose · Completed · 2 tool calls"
    ));
    // The turn is over, so nothing in it still works.
    let cut = "Cut off, General purpose · Status unavailable · 0 tool calls";
    for hidden in ["Please: Outer", "outer.rs", "Inner", "Result", "All sorted"] {
        assert!(!drawn(&h, hidden), "{hidden}");
    }
    click(&mut h, "Outer, General purpose · Completed · 2 tool calls");
    for shown in [
        "Prompt",
        "Please: Outer",
        "outer.rs",
        "Result",
        "All sorted",
    ] {
        assert!(drawn(&h, shown), "{shown}");
    }
    // One of its own stands under it, folded.
    assert!(!drawn(&h, "inner.rs"));
    click(&mut h, "Inner, General purpose · Failed · 1 tool call");
    assert!(drawn(&h, "inner.rs") && drawn(&h, "Out of room"));
    click(&mut h, cut);
    assert!(drawn(&h, "Ended without a reply"));
    assert_eq!(folds(&h), 3);
    click(&mut h, "Outer, General purpose · Completed · 2 tool calls");
    assert!(!drawn(&h, "outer.rs") && !drawn(&h, "inner.rs"));
    Ok(())
}

#[test]
fn a_row_says_how_long_a_subagent_took_and_what_it_used() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut done = started("Done", State::Completed, vec![], "Fine");
    (done.started_ms, done.ended_ms) = (Some(1_000), Some(8_400));
    done.agent.as_mut().unwrap().tokens = Some(41_200);
    // The turn is over and nothing says when this one ended.
    let mut cut = started("Cut off", State::Working, vec![], "");
    cut.started_ms = Some(1_000);
    let mut h = window(root.path(), &[vec![done, cut]])?;
    click(&mut h, "Worked for 2s");
    assert!(drawn(
        &h,
        "Done, General purpose · Completed · 7s · 0 tool calls · 41.2k tokens"
    ));
    assert!(drawn(
        &h,
        "Cut off, General purpose · Status unavailable · 0 tool calls"
    ));
    Ok(())
}

#[test]
fn what_was_left_out_or_never_told_is_said() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut busy = started("Busy", State::Completed, vec![read("a.rs")], "Fine");
    let agent = busy.agent.as_mut().unwrap();
    agent.prompt = Text {
        text: (1..=9).map(|n| format!("line {n}\n")).collect(),
        cut: true,
    };
    (agent.omitted, agent.answer.cut) = (true, true);
    agent.calls = Some(300);
    let mut codex = started("Silent", State::Completed, vec![], "Fine");
    codex.agent.as_mut().unwrap().calls = None;
    let mut h = window(root.path(), &[vec![busy, codex]])?;
    click(&mut h, "Worked for 2s");
    click(&mut h, "Silent, General purpose · Completed");
    assert!(drawn(&h, "does not report what its subagents do"));
    click(&mut h, "Silent, General purpose · Completed");
    click(&mut h, "Busy, General purpose · Completed · 300 tool calls");
    assert!(drawn(&h, "Later steps are not shown."));
    assert!(drawn(&h, "The rest of the result was not kept."));
    assert!(drawn(&h, "line 3") && !drawn(&h, "line 4"));
    click(&mut h, "Show more");
    assert!(drawn(&h, "line 9") && drawn(&h, "The rest of the prompt was not kept."));
    Ok(())
}

#[test]
fn a_subagents_edits_count_in_the_turns_files() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let edited = || edit("a.rs", Kind::Edited, PATCH);
    let agent = started(
        "Fix",
        State::Completed,
        vec![read("b.rs"), edited()],
        "Fixed",
    );
    let mut h = window(root.path(), &[vec![edited(), agent]])?;
    // The one file, changed by both.
    assert!(drawn(&h, "+4") && drawn(&h, "-2"));
    click(&mut h, "Show diff: a.rs");
    assert_eq!(
        h.query_all_by(|n| n.label().as_deref() == Some("Copy diff"))
            .count(),
        2
    );
    Ok(())
}
