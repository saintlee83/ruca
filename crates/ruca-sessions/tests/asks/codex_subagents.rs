//! What the subagents of a Codex turn do, and the end of one of them.
use super::{subagent_tree::tree, *};

#[test]
fn subagents_show_what_they_do_and_one_is_stopped_alone() -> io::Result<()> {
    alone(
        "subagents::subagents_show_what_they_do_and_one_is_stopped_alone",
        |f| {
            f.send("agents")?;
            let ask = f.waiting()?;
            assert!(ask.subagent);
            let turn = f.until(|chats| {
                let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                Ok((tree(&turn.steps).len() == 8).then_some(turn))
            })?;
            assert_eq!(
                tree(&turn.steps),
                [
                    "Look well: Working, 2 calls, 220 tokens",
                    "  helper first",
                    "  Ran make helper",
                    "  dig: Completed, 1 calls, 110 tokens = Dug",
                    "    inner first",
                    "    Ran make inner",
                    "Fetch: Working, 1 calls, no tokens",
                    "  Ran curl a.test",
                ]
            );
            let chats = f.chats()?;
            assert!(chats.stop_subagent(f.id, turn.session, "s2")?);
            let refused = f.until(|chats| {
                let stops = chats.subagent_stops(f.id)?.unwrap();
                Ok(stops.asked.get("s2").cloned().flatten())
            })?;
            assert!(refused.ends_with("Codex said: busy"), "{refused}");
            assert!(chats.stop_subagent(f.id, turn.session, "s2")?);
            let turn = f.until(|chats| {
                let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                Ok((!tree(&turn.steps)[6].contains("Working")).then_some(turn))
            })?;
            assert_eq!(turn.state, "running");
            assert_eq!(tree(&turn.steps)[6], "Fetch: Stopped, 1 calls, no tokens");
            assert!(tree(&turn.steps)[0].starts_with("Look well: Working"));
            f.until(|chats| Ok(chats.asks(f.id, None)?.is_empty().then_some(())))?;
            assert!(!chats.answer_ask(f.id, ask.item, &Answer::Once)?);
            fs::write(f.dir.join("go"), "")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            // The reply is told once.
            assert_eq!(
                tree(&turn.steps)[..3],
                [
                    "Look well: Completed, 2 calls, 220 tokens = Seen",
                    "  helper first",
                    "  Ran make helper",
                ]
            );
            assert_eq!(turn.steps.len(), 2);
            Ok(())
        },
    )
}
