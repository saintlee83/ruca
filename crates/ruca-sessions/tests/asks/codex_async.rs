//! Notifications from the same offline app-server as the synchronous
//! approvals. Neither reviewing nor dismissing one sends it anything.
use super::*;

#[test]
fn completed_root_items_have_a_durable_card_and_no_reply() -> io::Result<()> {
    alone_with(
        "asynchronous::completed_root_items_have_a_durable_card_and_no_reply",
        &[("CODEX_API_KEY", "")],
        |f| {
            f.send("async-no-question")?;
            assert_eq!(f.settled()?.state, "completed");
            assert!(f.chats()?.async_questions(f.id)?.is_none());
            f.send("async-card")?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "completed");
            let card = f.chats()?.async_questions(f.id)?.unwrap();
            assert_eq!((card.session_id, card.turn), (f.id, turn.number));
            assert_eq!(card.questions.len(), 2);
            assert_eq!(card.questions[0].title, "Which one?");
            assert_eq!(card.questions[0].options, ["A", "B"]);
            assert_eq!(card.questions[1].title, "Why?");
            assert!(card.questions[1].options.is_empty());
            assert!(f.said()?.is_empty());
            let cli = |name: &str, key: Option<&str>| -> io::Result<Value> {
                let mut process = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
                process.args(["chat", name, &f.id.to_string()]);
                if let Some(key) = key {
                    process.args(["--item-id", key]);
                }
                let result = process.output()?;
                assert!(
                    result.status.success(),
                    "{}",
                    String::from_utf8_lossy(&result.stderr)
                );
                Ok(serde_json::from_slice(&result.stdout)?)
            };
            assert_eq!(cli("async-questions", None)?["card"], json!(card));
            for expected in [true, false] {
                assert_eq!(
                    cli("skip-async-questions", Some(&card.item_id))?["changed"],
                    expected
                );
            }
            assert!(cli("async-questions", None)?["card"].is_null());
            assert!(f.chats()?.queue_list(f.id)?.is_empty());
            assert!(f.lines("replies").is_empty() && !f.dir.join("late").exists());
            assert_eq!(f.lines("ran").len(), 2);

            f.send("async-change")?;
            f.settled()?;
            let latest = f.chats()?.async_questions(f.id)?.unwrap();
            assert_eq!(latest.questions[0].title, "New?");
            assert!(
                f.chats()?
                    .skip_async_questions(f.id, &card.item_id)
                    .is_err()
            );
            assert!(f.chats()?.skip_async_questions(f.id, &latest.item_id)?);
            assert!(f.chats()?.async_questions(f.id)?.is_none());
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            f.send("more")?;
            assert_eq!(f.settled()?.state, "completed");
            assert!(f.chats()?.async_questions(f.id)?.is_none());
            Ok(())
        },
    )
}

#[test]
fn a_failed_or_queued_send_is_not_an_answer_but_a_confirmed_steer_is() -> io::Result<()> {
    alone_with(
        "asynchronous::a_failed_or_queued_send_is_not_an_answer_but_a_confirmed_steer_is",
        &[("CODEX_API_KEY", "")],
        |f| {
            f.send("async-card")?;
            f.settled()?;
            let card = f.chats()?.async_questions(f.id)?.unwrap();
            let chats = f.chats()?;
            let waiting = chats.queue_add(f.id, "still a draft".into())?;
            assert_eq!(chats.async_questions(f.id)?.as_ref(), Some(&card));
            chats.queue_edit(f.id, waiting.id, waiting.revision, None)?;
            f.send("refused start")?;
            assert_eq!(f.settled()?.state, "failed");
            assert_eq!(chats.async_questions(f.id)?.as_ref(), Some(&card));
            f.send("async-no-question")?;
            assert_eq!(f.settled()?.state, "completed");
            assert!(chats.async_questions(f.id)?.is_none());

            f.send("async-steer")?;
            let before = f.until(|chats| chats.async_questions(f.id))?;
            f.steer("accepted steering message", &[])?;
            assert_eq!(f.settled()?.state, "completed");
            assert!(chats.async_questions(f.id)?.is_none());
            assert!(chats.skip_async_questions(f.id, &before.item_id).is_err());
            assert_eq!(f.lines("steered"), [json!(["accepted steering message"])]);
            Ok(())
        },
    )
}
