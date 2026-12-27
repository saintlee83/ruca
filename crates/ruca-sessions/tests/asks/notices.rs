//! What Claude decides by itself.
use super::*;
use ruca_sessions::chat::{
    decided::{self, Notice},
    steps::{STEERED, Step},
};

fn told(turn: &Turn) -> Vec<(Option<Notice>, String)> {
    let steps = turn.steps.iter().map(|step| match step.notice {
        Some(_) => (step.notice, decided::words(step)),
        None => (None, step.action.clone()),
    });
    steps.collect()
}

#[test]
fn a_message_that_a_hook_kept_from_claude_is_not_answered() -> io::Result<()> {
    alone(
        "notices::a_message_that_a_hook_kept_from_claude_is_not_answered",
        |f| {
            let held = (Some(Notice::Held), "Blocked by hook: Frozen".to_owned());
            f.send("held")?;
            let turn = f.settled()?;
            assert_eq!(
                (&*turn.state, &*turn.answer, turn.error.as_deref()),
                ("failed", "", Some(&*held.1))
            );
            assert_eq!(told(&turn), std::slice::from_ref(&held));
            // The turn did answer what came before.
            f.send("steer-held")?;
            f.steer("one more")?;
            let turn = f.settled()?;
            assert_eq!(
                (&*turn.state, &*turn.answer, turn.error.as_deref()),
                ("completed", "first", None)
            );
            assert_eq!(told(&turn), [(None, STEERED.to_owned()), held]);
            Ok(())
        },
    )
}

#[test]
fn another_model_is_told_where_it_took_over_and_its_reply_is_said_once() -> io::Result<()> {
    alone(
        "notices::another_model_is_told_where_it_took_over_and_its_reply_is_said_once",
        |f| {
            let failed = "Claude SessionStart:startup hook failed (exit code 1): broken";
            let failed = (Some(Notice::Warned), failed.to_owned());
            let switched = "Claude switched models: claude-opus-5-6 → claude-sonnet-5-6";
            let rest = [
                (Some(Notice::Decided), switched.to_owned()),
                (None, "Ran".to_owned()),
            ];
            f.send("models")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "One\n\nTwo"));
            assert_eq!(told(&turn), [&[failed][..], &rest].concat());
            let places: Vec<_> = turn.steps.iter().map(Step::after).collect();
            assert_eq!(places, [Some(0), Some(3), Some(3)]);
            f.send("models")?;
            assert_eq!(told(&f.settled()?), rest);
            Ok(())
        },
    )
}
