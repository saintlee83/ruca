//! What Claude says in a turn, through the detached worker.
use super::*;

#[test]
fn what_claude_says_between_its_steps_is_kept() -> io::Result<()> {
    alone("words::what_claude_says_between_its_steps_is_kept", |f| {
        f.send("words")?;
        let turn = f.settled()?;
        assert_eq!(turn.state, "completed", "{:?}", turn.error);
        assert_eq!(turn.answer, "I'll look first.\n\ndone");

        f.send("words-stop")?;
        f.waiting()?;
        f.chats()?.cancel(f.id)?;
        let turn = f.settled()?;
        assert!(turn.was_interrupted(), "{turn:?}");
        assert_eq!(turn.answer, "I'll look first.");
        Ok(())
    })
}

#[test]
fn a_line_that_is_not_quite_json_does_not_end_the_turn() -> io::Result<()> {
    alone(
        "words::a_line_that_is_not_quite_json_does_not_end_the_turn",
        |f| {
            f.send("odd-lines")?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "completed", "{:?}", turn.error);
            assert_eq!(turn.answer, "half \u{fffd}\n\nbyte \u{fffd}\n\ndone");
            Ok(())
        },
    )
}
