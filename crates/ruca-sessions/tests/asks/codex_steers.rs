//! Messages the user puts into a running Codex turn.
use super::*;
use ruca_sessions::chat::{queued::Queued, steps::STEERED};

impl Chat {
    /// Queues `text` and puts it into the running turn, as Cmd+Enter in the composer does.
    pub fn steer(&self, text: &str, images: &[Uuid]) -> io::Result<Queued> {
        let turn = self.until(|chats| chats.steerable(self.id))?;
        let chats = self.chats()?;
        let message = chats.queue_add_with_images(self.id, text.into(), images)?;
        assert!(chats.steer(self.id, message.id, message.revision, turn.session)?);
        Ok(message)
    }

    fn queue(&self) -> io::Result<Vec<Queued>> {
        self.chats()?.queue_list(self.id)
    }

    fn picture(&self) -> io::Result<(Uuid, usize)> {
        let mut png = io::Cursor::new(vec![]);
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let chats = self.chats()?;
        let item = chats.attachment_start(self.id, "a.png", png.len() as u64, None)?;
        chats.attachment_append(self.id, item.id, 0, &png)?;
        chats.attachment_commit(self.id, item.id)?;
        Ok((item.id, png.len()))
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
fn messages_and_their_pictures_are_read_after_the_tool_and_stand_there() -> io::Result<()> {
    alone(
        "steers::messages_and_their_pictures_are_read_after_the_tool_and_stand_there",
        |f| {
            let (image, size) = f.picture()?;
            // The turn's own pictures lie beside those sent into it.
            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            f.chats()?
                .send_with_images(f.id, "steer-tool", worker, &[image])?;
            f.steer("look at 한글 too", &[image])?;
            assert!(f.queue()?.is_empty());
            // To Codex it is no command.
            f.steer("/src is wrong too", &[])?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            assert_eq!(
                placed(&turn),
                [
                    ("look at 한글 too", 0, false),
                    ("/src is wrong too", 0, false)
                ]
            );
            assert_eq!((&*turn.steps[0].action, turn.steps.len()), ("Ran", 3));
            assert_eq!(
                turn.steps[1].steer.as_ref().unwrap().images,
                [image],
                "{turn:?}"
            );
            assert_eq!(
                f.lines("steered"),
                [
                    json!([size, "look at 한글 too"]),
                    json!(["/src is wrong too"])
                ]
            );
            assert!(f.queue()?.is_empty());
            let chats = f.chats()?;
            assert!(chats.steers(f.id)?.is_empty() && chats.steerable(f.id)?.is_none());
            let left = f
                .dir
                .join("profile/sessions")
                .join(turn.session.to_string());
            assert!(!left.join("provider-images").exists());
            Ok(())
        },
    )
}

#[test]
fn a_message_waits_beside_a_request_and_stands_after_the_reply_before_it() -> io::Result<()> {
    alone(
        "steers::a_message_waits_beside_a_request_and_stands_after_the_reply_before_it",
        |f| {
            f.send("steer-late")?;
            f.steer("one more", &[])?;
            let ask = f.waiting()?;
            assert_eq!(f.chats()?.steers(f.id)?.len(), 1);
            assert!(f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);
            let turn = f.settled()?;
            assert_eq!(
                (&*turn.state, &*turn.answer),
                ("completed", "first\n\ndone")
            );
            assert_eq!(placed(&turn), [("one more", 5, false)]);
            Ok(())
        },
    )
}

#[test]
fn what_is_said_with_a_no_reaches_codex_before_the_no() -> io::Result<()> {
    alone(
        "steers::what_is_said_with_a_no_reaches_codex_before_the_no",
        |f| {
            f.send("instead")?;
            f.waiting()?;
            f.chats()?.queue_add(f.id, "later".into())?;
            // The stand-in takes nothing else first than the words.
            f.answer(&Answer::Deny(Some("Use printf".into())))?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            assert_eq!(placed(&turn), [("Use printf", 0, false)]);
            assert_eq!(f.lines("steered"), [json!(["Use printf"])]);
            assert_eq!(
                f.lines("replies"),
                [json!({"id":0,"result":{"decision":"decline"}})]
            );
            assert_eq!(f.said()?, ["You denied this command"]);
            let queue = f.queue()?;
            assert_eq!((queue.len(), &*queue[0].prompt), (1, "later"));
            Ok(())
        },
    )
}

#[test]
fn what_is_said_with_a_no_reaches_codex_before_it_behind_other_messages() -> io::Result<()> {
    alone(
        "steers::what_is_said_with_a_no_reaches_codex_before_it_behind_other_messages",
        |f| {
            f.send("instead-last")?;
            f.waiting()?;
            // More than the worker writes in one look, and faster than it looks.
            for text in ["one", "two", "three"] {
                f.steer(text, &[])?;
            }
            f.answer(&Answer::Deny(Some("Use printf".into())))?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            let said = ["one", "two", "three", "Use printf"];
            assert_eq!(placed(&turn), said.map(|text| (text, 0, false)));
            Ok(())
        },
    )
}

#[test]
fn what_codex_refused_or_never_read_is_queued_again() -> io::Result<()> {
    alone(
        "steers::what_codex_refused_or_never_read_is_queued_again",
        |f| {
            let (image, _) = f.picture()?;
            f.send("steer-refused")?;
            let refused = f.steer("again", &[image])?;
            // At once, not only with the end of the turn, and it can be sent into it again.
            let back = f.until(|chats| Ok(chats.queue_list(f.id)?.pop()))?;
            assert_eq!(
                (back.id, &back.image_attachments[..]),
                (refused.id, &[image][..])
            );
            let turn = f.until(|chats| chats.steerable(f.id))?;
            assert!(
                f.chats()?
                    .steer(f.id, back.id, back.revision, turn.session)?
            );
            assert_eq!(placed(&f.settled()?), [("again", 0, false)]);

            let modes = [("steer-unread", "completed"), ("steer-failed", "failed")];
            for (mode, state) in modes {
                let chats = f.chats()?;
                f.send(mode)?;
                let message = f.steer(mode, &[image])?;
                let later = chats.queue_add(f.id, "later".into())?;
                let turn = f.settled()?;
                assert_eq!(turn.state, state, "{mode}: {:?}", turn.error);
                assert!(placed(&turn).is_empty() && chats.steers(f.id)?.is_empty());
                let queue = f.queue()?;
                let order: Vec<_> = queue.iter().map(|message| message.id).collect();
                assert_eq!(order, [message.id, later.id], "{mode}");
                assert_eq!(queue[0].image_attachments, [image]);
                for message in queue {
                    chats.queue_edit(f.id, message.id, message.revision, None)?;
                }
            }
            Ok(())
        },
    )
}

#[test]
fn a_codex_that_dies_after_it_took_a_message_does_not_get_it_twice() -> io::Result<()> {
    alone(
        "steers::a_codex_that_dies_after_it_took_a_message_does_not_get_it_twice",
        |f| {
            f.send("steer-crash")?;
            f.steer("maybe", &[])?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "interrupted", "{:?}", turn.error);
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
        f.steer("written", &[])?;
        f.until(|_| Ok(f.dir.join("steered").exists().then_some(())))?;
        // One more at the very moment of Stop.
        f.steer("at stop", &[])?;
        f.chats()?.cancel(f.id)?;
        let turn = f.settled()?;
        assert_eq!(turn.state, "interrupted");
        let mut all: Vec<_> = f.queue()?.into_iter().map(|q| q.prompt).collect();
        all.extend(placed(&turn).iter().map(|(text, ..)| (*text).to_owned()));
        all.sort();
        assert_eq!(all, ["at stop", "written"]);
        assert!(f.chats()?.steers(f.id)?.is_empty());
        Ok(())
    })
}

#[test]
fn a_turn_over_exec_takes_no_messages() -> io::Result<()> {
    alone("steers::a_turn_over_exec_takes_no_messages", |f| {
        f.chats()?.set_permission(f.id, None)?;
        f.send("steer-exec")?;
        f.until(|_| Ok((!f.lines("ran").is_empty()).then_some(())))?;
        assert!(f.chats()?.steerable(f.id)?.is_none());
        fs::write(f.dir.join("queued"), "")?;
        assert_eq!(f.settled()?.answer, "nobody to ask");
        Ok(())
    })
}
