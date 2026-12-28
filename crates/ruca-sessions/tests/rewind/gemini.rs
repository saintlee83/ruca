//! The same in a Gemini chat, which gets a new session and is told what was said before.
use super::*;

/// What the messages that came to the model were made of.
fn reached(chat: &Chat) -> io::Result<Vec<Vec<String>>> {
    let text = fs::read_to_string(chat.dir.join("reached.jsonl"))?;
    text.lines()
        .map(|row| Ok(serde_json::from_str(row)?))
        .collect()
}

#[test]
fn it_is_told_once_what_was_said_before_the_message() -> io::Result<()> {
    alone(
        "gemini::it_is_told_once_what_was_said_before_the_message",
        |chat| {
            let one = chat.send("one")?;
            let two = chat.send("two")?;
            let three = chat.send("three")?;
            assert_eq!(three.answer, "one two three", "{three:?}");
            let first = chat.thread()?;
            let shown = chat.review(&three)?;
            assert!(shown.retells() && !shown.starts_over());
            chat.chats()?.rewind(&shown)?;
            assert_eq!(chat.thread()?, None);

            assert_eq!(chat.send("again")?.answer, "again");
            assert_ne!(chat.thread()?, first);
            let all = reached(chat)?;
            let [told, last] = all.last().unwrap().as_slice() else {
                panic!("{all:?}");
            };
            assert_eq!(last, "again");
            assert!(told.contains("User:\none\n\nYou:\none\n\nUser:\ntwo\n\nYou:\none two\n\n"));
            assert!(!told.contains("three"), "{told}");
            assert_eq!(chat.send("more")?.answer, "again more");
            assert_eq!(reached(chat)?.last().unwrap(), &["more"]);

            chat.rewind(&two)?;
            chat.undo()?;
            assert_eq!(chat.send("on")?.answer, "again more on");

            // A message that Gemini gave no reply to leaves it all to the next one, and is not told.
            chat.rewind(&two)?;
            let failed = chat.send("fail")?;
            assert_eq!(failed.state, "failed");
            assert_eq!(chat.thread()?, None);
            assert!(chat.chats()?.rewind_undo(chat.id)?.is_some());
            // One that was stopped is, as the chat shows it and Gemini would know it otherwise.
            chat.hold("hold")?;
            assert_eq!(chat.thread()?, None);
            assert_eq!(chat.send("other")?.answer, "other");
            let told = &reached(chat)?.pop().unwrap()[0];
            assert!(told.contains("User:\none\n"), "{told}");
            assert!(told.contains("User:\nhold\n\nYou:\n[no reply]"), "{told}");
            assert!(
                !told.contains("User:\ntwo") && !told.contains("fail"),
                "{told}"
            );
            assert_eq!(chat.chats()?.rewind_undo(chat.id)?, None);

            let shown = chat.review(&one)?;
            assert!(shown.starts_over());
            chat.chats()?.rewind(&shown)?;
            assert_eq!(chat.send("new")?.answer, "new");
            assert_eq!(reached(chat)?.last().unwrap(), &["new"]);
            Ok(())
        },
    )
}

#[test]
fn it_is_told_without_its_protocol_too_and_not_after_a_clear() -> io::Result<()> {
    alone(
        "gemini::it_is_told_without_its_protocol_too_and_not_after_a_clear",
        |chat| {
            fs::write(chat.dir.join("plain"), "")?;
            // It could not go on with a session in which nothing was said.
            assert_eq!(chat.send("fail")?.state, "failed");
            assert_eq!(chat.thread()?, None);
            // It knows of one that was stopped before it said anything.
            chat.hold("hold")?;
            let one = chat.send("look at @one")?;
            assert_eq!(one.answer, "hold look at @one", "{one:?}");
            let two = chat.send("two")?;
            assert_eq!(two.answer, "hold look at @one two");
            chat.rewind(&two)?;
            assert_eq!(chat.send("fail")?.state, "failed");
            assert_eq!(chat.thread()?, None);

            // As a command it would leave out what stands before it.
            let command = chat.send("/help")?;
            assert_eq!(command.state, "failed");
            let error = command.error.as_deref().unwrap();
            assert!(error.contains("Send another message first"), "{error}");
            chat.rewind(&command)?;

            let again = chat.send("see @again")?;
            assert_eq!(again.answer, "see @again");
            let parts = reached(chat)?.pop().unwrap();
            assert!(parts[0].contains("look at \\@one"), "{}", parts[0]);
            assert_eq!(parts[1], "see @again");
            assert_eq!(chat.send("/help")?.answer, "see @again /help");

            chat.rewind(&again)?;
            let chats = chat.chats()?;
            let context = chats.chat_context(chat.id)?;
            assert!(context.can_clear);
            chats.clear_chat_context(chat.id, &context.version.unwrap(), Uuid::new_v4())?;
            assert_eq!(chat.send("clean")?.answer, "clean");
            assert_eq!(reached(chat)?.last().unwrap(), &["clean"]);
            // It knows of nothing from before that since.
            let last = chat.send("last")?;
            chat.rewind(&last)?;
            chat.send("end")?;
            let told = &reached(chat)?.pop().unwrap()[0];
            assert!(told.contains("clean") && !told.contains("one"), "{told}");
            Ok(())
        },
    )
}
