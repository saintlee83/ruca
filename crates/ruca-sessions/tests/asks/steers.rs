//! Messages the user puts into the running turn.
use super::*;
use ruca_sessions::chat::{queued::Queued, steps::STEERED};

impl Chat {
    /// Queues `text` and puts it into the running turn, as Cmd+Enter in the composer does.
    pub(super) fn steer(&self, text: &str) -> io::Result<Queued> {
        let turn = self.until(|chats| chats.steerable(self.id))?;
        let chats = self.chats()?.attended();
        let message = chats.queue_add(self.id, text.into())?;
        assert!(chats.steer(self.id, message.id, message.revision, turn.session)?);
        Ok(message)
    }

    pub(super) fn steered(&self) -> io::Result<Vec<Value>> {
        fs::read_to_string(self.dir.join("steered.jsonl"))?
            .lines()
            .map(|line| Ok(serde_json::from_str(line)?))
            .collect()
    }

    fn queue(&self) -> io::Result<Vec<String>> {
        let queue = self.chats()?.queue_list(self.id)?;
        Ok(queue.into_iter().map(|message| message.prompt).collect())
    }
}

/// The messages that went into a turn: the text, how much of the answer came before, and
/// whether nobody can tell if it was read.
fn placed(turn: &Turn) -> Vec<(&str, usize, bool)> {
    let steps = turn.steps.iter().filter(|step| step.action == STEERED);
    steps
        .map(|step| {
            let after = step.steer.as_ref().unwrap().after;
            (step.target.as_str(), after, step.failed)
        })
        .collect()
}

#[test]
fn messages_are_read_after_the_tool_and_stand_there() -> io::Result<()> {
    alone(
        "steers::messages_are_read_after_the_tool_and_stand_there",
        |f| {
            f.send("steer-tool")?;
            let first = f.steer("look at 한글 too")?;
            // Still in one place only: neither queued nor sent as a turn of its own.
            assert!(f.queue()?.is_empty());
            f.steer("and the tests")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            assert_eq!(
                placed(&turn),
                [("look at 한글 too", 0, false), ("and the tests", 0, false)]
            );
            assert_eq!(turn.steps[0].action, "Ran");
            let written = f.steered()?;
            assert_eq!(written.len(), 2);
            assert_eq!(written[0]["uuid"], first.id.to_string());
            assert_eq!(
                written[0]["message"]["content"],
                json!([{"type":"text","text":"look at 한글 too"}])
            );
            assert!(f.queue()?.is_empty());
            assert!(f.chats()?.steers(f.id)?.is_empty());
            assert!(f.chats()?.steerable(f.id)?.is_none());
            Ok(())
        },
    )
}

#[test]
fn a_message_read_after_the_reply_gets_one_of_its_own_that_can_ask() -> io::Result<()> {
    alone(
        "steers::a_message_read_after_the_reply_gets_one_of_its_own_that_can_ask",
        |f| {
            for (mode, before) in [
                ("steer-late", "first"),
                ("steer-failed", "API Error: overloaded"),
            ] {
                f.send(mode)?;
                f.steer("one more")?;
                let ask = f.waiting()?;
                assert!(f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);
                let turn = f.settled()?;
                assert_eq!(turn.state, "completed", "{:?}", turn.error);
                assert_eq!(turn.answer, format!("{before}\n\ndone"));
                assert_eq!(placed(&turn), [("one more", before.len(), false)]);
            }
            Ok(())
        },
    )
}

#[test]
fn a_message_that_got_no_reply_does_not_pass_for_answered() -> io::Result<()> {
    alone(
        "steers::a_message_that_got_no_reply_does_not_pass_for_answered",
        |f| {
            f.send("steer-cut")?;
            f.steer("one more")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("failed", "first"));
            assert_eq!(placed(&turn), [("one more", 5, false)]);
            assert!(f.queue()?.is_empty());
            Ok(())
        },
    )
}

#[test]
fn what_claude_never_read_is_queued_again() -> io::Result<()> {
    alone("steers::what_claude_never_read_is_queued_again", |f| {
        f.send("steer-unread")?;
        f.steer("later")?;
        let turn = f.settled()?;
        assert_eq!(turn.state, "completed", "{:?}", turn.error);
        assert!(placed(&turn).is_empty());
        assert_eq!(f.queue()?, ["later"]);
        Ok(())
    })
}

#[test]
fn a_claude_that_ends_early_ends_the_turn_and_leaves_the_message_queued() -> io::Result<()> {
    alone(
        "steers::a_claude_that_ends_early_ends_the_turn_and_leaves_the_message_queued",
        |f| {
            // It took the message and said nothing more, or it ended with the message in its input.
            let modes = ["steer-taken", "steer-untaken"];
            for (index, mode) in modes.into_iter().enumerate() {
                f.send(mode)?;
                f.steer(mode)?;
                let turn = f.settled()?;
                assert_eq!(turn.state, "failed", "{:?}", turn.error);
                assert!(placed(&turn).is_empty());
                assert!(f.chats()?.steers(f.id)?.is_empty());
                assert_eq!(f.queue()?, modes[..=index]);
            }
            Ok(())
        },
    )
}

#[test]
fn a_message_nobody_can_tell_about_is_shown_and_not_sent_again() -> io::Result<()> {
    alone(
        "steers::a_message_nobody_can_tell_about_is_shown_and_not_sent_again",
        |f| {
            f.send("steer-worker")?;
            f.steer("maybe")?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "interrupted");
            assert_eq!(placed(&turn), [("maybe", 0, true)]);
            assert!(f.queue()?.is_empty());
            Ok(())
        },
    )
}

#[test]
fn a_stop_neither_loses_nor_repeats_a_message() -> io::Result<()> {
    alone("steers::a_stop_neither_loses_nor_repeats_a_message", |f| {
        f.send("steer-stop")?;
        f.steer("written")?;
        f.until(|_| Ok(f.dir.join("steered.jsonl").exists().then_some(())))?;
        // One more at the very moment of Stop.
        f.steer("at stop")?;
        f.chats()?.cancel(f.id)?;
        let turn = f.settled()?;
        assert_eq!(turn.state, "interrupted");
        let mut all = f.queue()?;
        all.extend(placed(&turn).iter().map(|(text, ..)| (*text).to_owned()));
        all.sort();
        assert_eq!(all, ["at stop", "written"]);
        assert!(f.chats()?.steers(f.id)?.is_empty());
        Ok(())
    })
}

#[test]
fn a_message_never_approves_a_plan_nor_outlives_plan_mode() -> io::Result<()> {
    alone(
        "steers::a_message_never_approves_a_plan_nor_outlives_plan_mode",
        |f| {
            f.chats()?.set_plan_mode(f.id, true)?;
            f.send("steer-plan")?;
            let ask = f.waiting()?;
            f.steer("Approved, go ahead")?;
            f.until(|_| Ok(f.dir.join("steered.jsonl").exists().then_some(())))?;
            thread::sleep(Duration::from_millis(500));
            assert_eq!(f.waiting()?.item, ask.item);
            assert!(f.chats()?.answer_ask(f.id, ask.item, &Answer::Deny(None))?);
            let next = f.until(|chats| {
                Ok(chats
                    .asks(f.id, None)?
                    .pop()
                    .filter(|next| next.item != ask.item))
            })?;
            assert!(f.chats()?.answer_ask(f.id, next.item, &Answer::Once)?);
            let turn = f.settled()?;
            assert_eq!(turn.state, "completed", "{:?}", turn.error);
            // Taken back as the turn stopped planning, it still waits in Plan mode.
            assert!(placed(&turn).is_empty());
            let queue = f.chats()?.queue_list(f.id)?;
            assert_eq!((queue.len(), queue[0].plan), (1, true));
            Ok(())
        },
    )
}

#[test]
fn a_claude_that_does_not_say_what_it_reads_gets_nothing() -> io::Result<()> {
    alone(
        "steers::a_claude_that_does_not_say_what_it_reads_gets_nothing",
        |f| {
            f.send("steer-old")?;
            let running = f.until(|chats| {
                let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                Ok((!turn.steps.is_empty()).then_some(turn))
            })?;
            assert!(f.chats()?.steerable(f.id)?.is_none());
            let message = f.chats()?.queue_add(f.id, "wait".into())?;
            assert!(!f.chats()?.steer(f.id, message.id, 1, running.session)?);
            fs::write("queued", "")?;
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.queue()?, ["wait"]);
            Ok(())
        },
    )
}
