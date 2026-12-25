//! Queues that go on without a window showing their chat.
use super::*;
use ruca_sessions::chat::queued::BatchItem;
use std::collections::HashSet;

impl Chat {
    fn look(&self) -> io::Result<()> {
        let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let chats = self.chats()?.attended();
        let pass = chats.continue_queues(worker, 1, &HashSet::new(), || Ok(Default::default()))?;
        assert!(pass.refused.is_empty(), "{pass:?}");
        Ok(())
    }
}

#[test]
fn every_message_goes_once_with_two_windows_and_its_request_reaches_the_user() -> io::Result<()> {
    alone(
        "queues::every_message_goes_once_with_two_windows_and_its_request_reaches_the_user",
        |f| {
            f.send("tool")?;
            let ask = f.waiting()?;
            let chats = f.chats()?.attended();
            for text in ["one", "tool", "two"] {
                chats.queue_add(f.id, text.into())?;
            }
            // The turn waits for its answer, and so does the queue.
            f.look()?;
            assert_eq!(chats.queue_list(f.id)?.len(), 3);
            assert!(chats.answer_ask(f.id, ask.item, &Answer::Once)?);
            let end = Instant::now() + Duration::from_secs(90);
            thread::scope(|scope| {
                let windows: Vec<_> = (0..2)
                    .map(|_| {
                        scope.spawn(|| -> io::Result<()> {
                            let chats = f.chats()?;
                            while chats.history(f.id, None, 5)?.len() < 4 {
                                assert!(Instant::now() < end);
                                f.look()?;
                                for ask in chats.asks(f.id, None)? {
                                    chats.answer_ask(f.id, ask.item, &Answer::Once)?;
                                }
                            }
                            Ok(())
                        })
                    })
                    .collect();
                windows.into_iter().try_for_each(|w| w.join().unwrap())
            })?;
            f.settled()?;
            let turns = chats.history(f.id, None, 9)?;
            let said: Vec<_> = turns.iter().map(|t| (&*t.prompt, &*t.state)).collect();
            let done = "completed";
            assert_eq!(
                said,
                [("tool", done), ("one", done), ("tool", done), ("two", done)]
            );
            assert_eq!(f.replies()?.len(), 2);
            Ok(())
        },
    )
}

#[test]
fn a_stop_keeps_the_queue_and_send_now_does_not() -> io::Result<()> {
    alone(
        "queues::a_stop_keeps_the_queue_and_send_now_does_not",
        |f| {
            f.send("tool")?;
            f.waiting()?;
            let chats = f.chats()?.attended();
            let first = chats.queue_add(f.id, "tool".into())?;
            let second = chats.queue_add(f.id, "second".into())?;
            chats.cancel(f.id)?;
            assert_eq!(f.settled()?.state, "interrupted");
            f.look()?;
            assert_eq!(chats.queue_list(f.id)?.len(), 2);

            // Nor does a window that shows the chat, and has not read about the stop yet.
            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            let item = BatchItem {
                id: first.id,
                revision: first.revision,
            };
            assert_eq!(chats.queue_send_upcoming(f.id, &item, 1, worker)?, None);
            assert_eq!(chats.history(f.id, None, 5)?.len(), 1);
            chats.queue_send(f.id, first.id, first.revision, worker)?;
            f.waiting()?;
            let active = chats.history(f.id, None, 1)?[0].session;
            let version = chats.queue_review(f.id)?.delivery.version;
            chats.queue_send_next(f.id, &version, second.id, active)?;
            f.until(|chats| {
                f.look()?;
                Ok(chats.queue_list(f.id)?.is_empty().then_some(()))
            })?;
            assert_eq!(f.settled()?.prompt, "second");
            Ok(())
        },
    )
}

#[test]
fn what_is_written_while_a_turn_stops_goes_before_what_the_stop_left() -> io::Result<()> {
    alone(
        "queues::what_is_written_while_a_turn_stops_goes_before_what_the_stop_left",
        |f| {
            f.send("tool")?;
            f.waiting()?;
            let chats = f.chats()?.attended();
            chats.queue_add(f.id, "left".into())?;
            thread::sleep(Duration::from_millis(5));
            chats.cancel(f.id)?;
            thread::sleep(Duration::from_millis(5));
            chats.queue_add(f.id, "instead".into())?;
            f.until(|chats| {
                f.look()?;
                Ok(chats.queue_list(f.id)?.is_empty().then_some(()))
            })?;
            f.settled()?;
            let turns = chats.history(f.id, None, 9)?;
            let said: Vec<_> = turns.iter().map(|t| &*t.prompt).collect();
            assert_eq!(said, ["tool", "instead", "left"]);
            Ok(())
        },
    )
}

#[test]
fn a_new_message_stops_the_turn_and_goes_before_all_that_waits() -> io::Result<()> {
    alone(
        "queues::a_new_message_stops_the_turn_and_goes_before_all_that_waits",
        |f| {
            let chats = f.chats()?.attended();
            // As the composer does it with other agents, and then the windows until the queue is
            // empty.
            let interrupt = |text: &str| -> io::Result<()> {
                let turn = chats.history(f.id, None, 1)?[0].session;
                let mine = chats.queue_add(f.id, text.into())?;
                assert!(chats.queue_interrupt(f.id, mine.id, turn)?);
                f.until(|chats| {
                    f.look()?;
                    Ok(chats.queue_list(f.id)?.is_empty().then_some(()))
                })?;
                f.settled()?;
                Ok(())
            };
            // A request that nobody answered goes with its turn.
            f.send("tool")?;
            f.waiting()?;
            chats.queue_add(f.id, "last".into())?;
            interrupt("mine")?;
            assert!(chats.asks(f.id, None)?.is_empty());
            let turns = chats.history(f.id, None, 9)?;
            let said: Vec<_> = turns.iter().map(|t| (&*t.prompt, &*t.state)).collect();
            let done = "completed";
            assert_eq!(
                said,
                [("tool", "interrupted"), ("mine", done), ("last", done)]
            );

            f.send("steer-stop")?;
            f.steer("unread")?;
            f.until(|_| Ok(f.dir.join("steered.jsonl").exists().then_some(())))?;
            f.steer("back")?;
            chats.queue_add(f.id, "later".into())?;
            interrupt("again")?;
            let turns = chats.history(f.id, None, 9)?;
            let (stopped, after) = (&turns[3], &turns[4..]);
            assert_eq!(stopped.state, "interrupted");
            // One that nobody can tell about stands in the stopped turn; the others come back.
            let shown = |text: &str| stopped.steps.iter().any(|step| step.target == text);
            let mut expected = vec!["again", "unread", "back", "later"];
            expected.retain(|text| !shown(text));
            let said: Vec<_> = after.iter().map(|turn| &*turn.prompt).collect();
            assert_eq!(said, expected);
            assert!(after.iter().all(|turn| turn.state == done));
            Ok(())
        },
    )
}
