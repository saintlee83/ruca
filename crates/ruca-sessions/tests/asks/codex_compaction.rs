//! A compaction Codex reports while its turn runs over the app-server.
use super::*;

#[test]
fn a_compaction_shows_while_it_runs_and_then_with_the_size_it_left() -> io::Result<()> {
    alone(
        "compaction::a_compaction_shows_while_it_runs_and_then_with_the_size_it_left",
        |f| {
            f.send("compact")?;
            let steps = |action: &'static str| {
                f.until(|chats| {
                    let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                    assert!(["queued", "running"].contains(&&*turn.state), "{turn:?}");
                    let told = turn.steps.iter().any(|step| step.action == action);
                    Ok(told.then_some(turn.steps))
                })
            };
            // The one of a subagent's thread is not the chat's.
            assert_eq!(steps(COMPACTING)?.len(), 1);
            fs::write(f.dir.join("summed"), "")?;
            let done = steps(COMPACTED)?;
            assert_eq!(done.len(), 1, "{done:?}");
            assert_eq!(done[0].target, "now 9.8k tokens");
            fs::write(f.dir.join("go"), "")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, turn.steps.len()), ("completed", 1));
            Ok(())
        },
    )
}
