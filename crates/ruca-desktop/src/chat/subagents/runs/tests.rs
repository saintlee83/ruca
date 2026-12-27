use super::*;
use crate::chat::edit_cards::tests::{click, drawn, window};
use std::io;

fn step(action: &str, target: &str) -> Step {
    Step {
        action: action.into(),
        target: target.into(),
        after: Some(0),
        ..Step::default()
    }
}

fn timed(action: &str, target: &str, ended_ms: Option<u64>) -> Step {
    Step {
        started_ms: Some(1000),
        ended_ms,
        ..step(action, target)
    }
}

#[test]
fn a_line_says_what_a_run_of_tools_did() {
    let line = |steps: &[Step], live, last| {
        let (name, facts, _) = said(steps, live, last, Path::new("/w"));
        format!("{name} | {facts}")
    };
    let read = |file| step("Read", file);
    let ran = |command| step("Ran", command);
    let failed = |step| Step {
        failed: true,
        ..step
    };
    for (steps, words) in [
        (vec![read("a.rs")], "Read a.rs | "),
        // However often a file is read, it is one.
        (
            vec![read("a.rs"), read("b.rs"), read("a.rs")],
            "Read 2 files | ",
        ),
        (
            vec![
                ran("make"),
                read("a.rs"),
                ran("make test"),
                step("Searched", "x"),
            ],
            "Ran 2 commands, read 1 file, and searched once | ",
        ),
        (
            vec![
                step("Edited", "a.rs"),
                step("Wrote", "b.rs"),
                failed(ran("make")),
            ],
            "Edited 2 files and ran 1 command | 1 failed",
        ),
        (vec![failed(ran("make"))], "Ran make | failed"),
        (
            vec![
                step("Updated todos", ""),
                step("Called", "x"),
                step("Updated todos", ""),
            ],
            "Updated the tasks 2 times and used 1 tool | ",
        ),
        (
            vec![
                Step {
                    action: String::new(),
                    ..read("")
                },
                read("a.rs"),
                read("b.rs"),
            ],
            "Read 2 files | 1 earlier not kept",
        ),
    ] {
        assert_eq!(line(&steps, false, false), words);
    }
    let mut steps = vec![
        timed("Read", "a.rs", Some(2000)),
        timed("Ran", "make", None),
    ];
    let now = "Reading 1 file and running 1 command | Running make";
    assert_eq!(line(&steps, true, true), now);
    // It still works, whatever the agent says in the meantime.
    assert_eq!(line(&steps, true, false), now);
    let cut = "Read 1 file and ran 1 command | 1 interrupted";
    assert_eq!(line(&steps, false, true), cut);
    steps[1].ended_ms = Some(3000);
    assert_eq!(
        line(&steps, true, false),
        "Read 1 file and ran 1 command | "
    );
    let thought = timed(THOUGHT, "", None);
    steps.push(thought);
    let now = "Reading 1 file and running 1 command | Thinking";
    assert_eq!(line(&steps, true, true), now);
}

#[test]
fn a_run_unfolds_and_what_waits_for_the_user_stands_by_itself() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut background = step("Ran", "serve");
    background.background = Some(ruca_sessions::chat::subagents::Background {
        state: State::Completed,
        task: "t".into(),
        why: None,
    });
    let gone = Step {
        after: Some(0),
        ..Step::default()
    };
    let steps = vec![
        gone.clone(),
        gone,
        step("ExitPlanMode", "The plan"),
        step("Read", "a.rs"),
        step("Ran", "make"),
        background,
        step("Read", "b.rs"),
        Step {
            notice: Some(ruca_sessions::chat::decided::Notice::Warned),
            ..step("Codex warning", "Old")
        },
        step("Read", "c.rs"),
    ];
    let mut h = window(root.path(), &[steps])?;
    click(&mut h, "Worked for 2s");
    for shown in [
        "2 earlier steps were not kept.",
        "The plan",
        "Read 1 file and ran 1 command",
        "serve",
        "Read b.rs",
        "Codex warning: Old",
        "Read c.rs",
    ] {
        assert!(drawn(&h, shown), "{shown}");
    }
    assert!(!drawn(&h, "a.rs"));
    click(&mut h, "Read 1 file and ran 1 command");
    assert!(drawn(&h, "a.rs") && drawn(&h, "make"));
    click(&mut h, "Read 1 file and ran 1 command");
    assert!(!drawn(&h, "a.rs"));
    // What leads to one of its steps opens it.
    let chat = &mut h.state_mut().chat;
    let turn = chat.turns[0].number;
    chat.subagents.reveal = Some((turn, vec![4]));
    h.run_steps(4);
    assert!(drawn(&h, "a.rs"));
    Ok(())
}
