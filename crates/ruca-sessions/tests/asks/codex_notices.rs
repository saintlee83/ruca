//! What Codex decides by itself.
use super::*;
use ruca_sessions::chat::{decided, steps::Step};

fn told(turn: &Turn) -> Vec<String> {
    let said = |step: &Step| match step.notice {
        Some(_) => decided::words(step),
        None => format!("{} {}", step.action, step.target),
    };
    turn.steps.iter().map(said).collect()
}

#[test]
fn what_codex_decides_stands_where_it_happened_and_a_warning_is_said_once() -> io::Result<()> {
    alone(
        "notices::what_codex_decides_stands_where_it_happened_and_a_warning_is_said_once",
        |f| {
            fs::write(f.dir.join("warns"), "")?;
            f.send("notices")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            let warned = [
                "Codex warning: Codex is ignoring 1 unrecognized configuration setting. user (/x/config.toml): `y` is ignored.",
                "Codex warning: `old` is deprecated. (Use `new`.)",
                "Codex UserPromptSubmit hook failed: hook exited with code 1",
            ];
            let rest = [
                "Searched one",
                "Codex switched models: gpt-5.6 → gpt-5.2",
                "Searched two",
            ];
            assert_eq!(told(&turn), [&warned[..], &rest[..]].concat());
            f.send("notices")?;
            assert_eq!(told(&f.settled()?), rest);
            // Told before Codex says which turn has the message.
            f.send("early-end")?;
            let turn = f.settled()?;
            assert_eq!(told(&turn), ["Codex switched models: a → b"]);
            assert_eq!(turn.steps[0].after(), Some(0));
            Ok(())
        },
    )
}

#[test]
fn a_message_that_a_hook_kept_from_codex_is_not_answered() -> io::Result<()> {
    alone(
        "notices::a_message_that_a_hook_kept_from_codex_is_not_answered",
        |f| {
            f.send("held")?;
            let turn = f.settled()?;
            let said = "Blocked by hook: You've hit your usage limit of deploys. Try again at 3pm.";
            assert_eq!(
                (&*turn.state, &*turn.answer, turn.error.as_deref()),
                ("failed", "", Some(said))
            );
            assert_eq!(told(&turn), [said]);
            // The hook's words are not Codex's.
            assert!(f.chats()?.usage_limit(f.id)?.is_none());
            f.send("refused")?;
            assert_eq!(f.settled()?.answer, "done");
            let opened = f.lines("opened");
            assert_eq!(opened[1]["params"]["threadId"], THREAD);
            // What it warns of at its start stands before its words.
            fs::write(f.dir.join("warns"), "")?;
            f.send("plain")?;
            let turn = f.settled()?;
            let places: Vec<_> = turn.steps.iter().map(Step::after).collect();
            assert_eq!((&*turn.answer, &*places), ("done", &[Some(0); 2][..]));
            Ok(())
        },
    )
}
