//! An agent that says it waits before it asks its model again.
use super::*;
use ruca_sessions::chat::retries::{Cause, Retry};

/// Runs a turn that waits, and gives what was told of that.
pub fn wait_and_go_on(f: &Chat) -> io::Result<Retry> {
    f.send("retry")?;
    let waits = |chats: &Chats| {
        let turn = chats.history(f.id, None, 1)?.pop().unwrap();
        assert!(["queued", "running"].contains(&&*turn.state), "{turn:?}");
        chats.turn_retry(turn.session)
    };
    let told = f.until(waits)?;
    assert_eq!(told.cause, Cause::RateLimited);
    fs::write(f.dir.join("again"), "")?;
    f.until(|chats| Ok(waits(chats)?.is_none().then_some(())))?;
    fs::write(f.dir.join("go"), "")?;
    let turn = f.settled()?;
    assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
    Ok(told)
}
