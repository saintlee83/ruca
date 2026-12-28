//! The same in a Codex chat, whose turns run as `codex exec` or in an app-server.
use super::*;
use serde_json::{Value, json};

fn rows(chat: &Chat, name: &str) -> io::Result<Vec<Value>> {
    let text = fs::read_to_string(chat.dir.join(name)).unwrap_or_default();
    text.lines()
        .map(|row| Ok(serde_json::from_str(row)?))
        .collect()
}

fn forks(chat: &Chat) -> io::Result<Vec<Value>> {
    let asked = rows(chat, "asked.jsonl")?.into_iter();
    Ok(asked
        .filter(|asked| asked[0] == "thread/fork")
        .map(|asked| asked[1].clone())
        .collect())
}

pub fn session(chat: &Chat, thread: &str) -> io::Result<PathBuf> {
    let mut folders = vec![chat.dir.join("codex-home/sessions")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.to_str().unwrap().contains(thread) {
                return Ok(path);
            }
        }
    }
    panic!("no session file of {thread}")
}

/// As the user does in Codex's own terminal.
fn in_terminal(chat: &Chat, thread: &str, prompt: &str) -> io::Result<()> {
    use std::io::Write;
    let mut codex = Command::new(chat.dir.join("codex"))
        .args(["exec", "resume", thread, "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()?;
    codex.stdin.take().unwrap().write_all(prompt.as_bytes())?;
    assert!(codex.wait()?.success());
    Ok(())
}

fn forget(chat: &Chat, turns: &[&Turn]) {
    let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
    for turn in turns {
        let sql = "DELETE FROM chat_turn_ends WHERE session=?";
        assert_eq!(db.execute(sql, [turn.session.to_string()]).unwrap(), 1);
    }
}

#[test]
fn both_ways_of_running_go_on_from_a_fork_that_ends_before_the_message() -> io::Result<()> {
    alone(
        "codex::both_ways_of_running_go_on_from_a_fork_that_ends_before_the_message",
        |chat| {
            let one = chat.send("one")?;
            // Now in an app-server.
            chat.chats()?.set_permission(chat.id, Some("ask"))?;
            let two = chat.send("two")?;
            let three = chat.send("three")?;
            assert_eq!(three.answer, "one two three");
            let first = chat.thread()?.unwrap();
            let kept = fs::read(session(chat, &first)?)?;
            let started = rows(chat, "argv.jsonl")?.len();
            let shown = chat.review(&three)?;
            assert!(!shown.starts_over());
            chat.chats()?.rewind(&shown)?;
            assert_eq!(rows(chat, "argv.jsonl")?.len(), started);
            assert_eq!((chat.thread()?, chat.said()?.len()), (None, 2));

            assert_eq!(chat.send("again")?.answer, "one two again");
            let fork = chat.thread()?.unwrap();
            assert_ne!(fork, first);
            let asked = forks(chat)?;
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0]["threadId"], first);
            assert_eq!(asked[0]["cwd"], chat.dir.to_str().unwrap());
            // A turn of the fork runs with what the thread had, and starts none by itself.
            assert_eq!(asked[0]["model"], "gpt-5.5");
            assert_eq!(asked[0]["modelProvider"], "openai");
            assert_eq!(asked[0]["config"], json!({"model_reasoning_effort":"high"}));
            assert_eq!(asked[0]["deferGoalContinuation"], true);
            let asked = rows(chat, "asked.jsonl")?;
            let opened = &asked[asked.len() - 2];
            assert_eq!(opened[0], "thread/resume");
            assert_eq!(opened[1]["threadId"], fork);
            assert_eq!(opened[1]["sandbox"], "read-only");

            // Back beyond the fork, and on with `exec`.
            chat.chats()?.set_permission(chat.id, None)?;
            chat.rewind(&two)?;
            assert_eq!(chat.send("other")?.answer, "one other");
            let ran = rows(chat, "argv.jsonl")?.pop().unwrap();
            let ran: Vec<_> = ran.as_array().unwrap().iter().collect();
            assert!(ran.contains(&&json!("exec")));
            assert_eq!(ran[ran.len() - 2], &json!(chat.thread()?.unwrap()));
            assert_eq!(forks(chat)?[1]["threadId"], first);
            // In Full access the app-server takes over.
            chat.chats()?.set_permission(chat.id, Some("full-access"))?;
            assert_eq!(chat.send("more")?.answer, "one other more");
            let asked = rows(chat, "asked.jsonl")?;
            let opened = &asked[asked.len() - 2][1];
            assert_eq!(opened["threadId"], chat.thread()?.unwrap());
            assert_eq!(opened["sandbox"], "danger-full-access");
            assert_eq!(forks(chat)?.len(), 2);
            assert_eq!(fs::read(session(chat, &first)?)?, kept);

            let shown = chat.review(&one)?;
            assert!(shown.starts_over());
            chat.chats()?.rewind(&shown)?;
            assert_eq!(chat.send("new")?.answer, "new");
            assert_eq!(forks(chat)?.len(), 2);
            Ok(())
        },
    )
}

#[test]
fn after_an_undo_codex_goes_on_in_its_own_thread() -> io::Result<()> {
    alone(
        "codex::after_an_undo_codex_goes_on_in_its_own_thread",
        |chat| {
            chat.send("one")?;
            let two = chat.send("two")?;
            let first = chat.thread()?.unwrap();
            chat.rewind(&two)?;
            chat.undo()?;
            assert_eq!(chat.thread()?.as_ref(), Some(&first));
            assert_eq!(chat.send("three")?.answer, "one two three");
            assert_eq!(chat.thread()?.as_ref(), Some(&first));
            assert!(forks(chat)?.is_empty());

            // The chat was a fork that had not begun yet.
            let id = chat.chats()?.fork(chat.id, chat.turns()?[0].number)?;
            let dir = chat.dir.clone();
            let fork = Chat { dir, id };
            fs::write(chat.dir.join("broken"), "")?;
            let failed = fork.send("again")?;
            assert_eq!(failed.state, "failed");
            let waits = fork.chats()?.pending_fork(id)?;
            assert!(waits.is_some());
            fork.rewind(&failed)?;
            fork.undo()?;
            assert_eq!(fork.chats()?.pending_fork(id)?, waits);
            assert_eq!(fork.said()?, ["one", "again"]);

            // A message that did not reach Codex leaves the undo as it is, also if it is taken back.
            chat.rewind(&two)?;
            assert_eq!(chat.send("again")?.state, "failed");
            fs::remove_file(chat.dir.join("broken"))?;
            fs::write(chat.dir.join("silent"), "")?;
            let failed = chat.send("silent")?;
            assert_eq!((&*failed.state, &*failed.answer), ("failed", ""));
            fs::remove_file(chat.dir.join("silent"))?;
            // Codex had made its fork by then.
            assert_ne!(chat.thread()?.as_ref(), Some(&first));
            assert!(chat.thread()?.is_some());
            chat.rewind(&failed)?;
            chat.undo()?;
            assert_eq!(chat.said()?, ["one", "two", "three", "again", "silent"]);
            assert_eq!(chat.thread()?.as_ref(), Some(&first));
            assert_eq!(chat.send("four")?.answer, "one two three four");
            chat.rewind(&two)?;
            assert_eq!(chat.send("then")?.answer, "one then");
            assert_eq!(chat.chats()?.rewind_undo(chat.id)?, None);
            Ok(())
        },
    )
}

#[test]
fn a_chat_forked_from_a_reply_goes_on_from_there() -> io::Result<()> {
    alone(
        "codex::a_chat_forked_from_a_reply_goes_on_from_there",
        |chat| {
            let one = chat.send("one")?;
            let two = chat.send("two")?;
            let first = chat.thread()?.unwrap();
            in_terminal(chat, &first, "cli")?;
            let fork = |turn: &Turn| -> io::Result<Chat> {
                let id = chat.chats()?.fork(chat.id, turn.number)?;
                let dir = chat.dir.clone();
                Ok(Chat { dir, id })
            };
            // Without what the user did in the terminal since.
            let last = fork(&two)?;
            let later = chat.send("compact")?;
            assert_eq!(last.send("on")?.answer, "one two on");
            assert_eq!(forks(chat)?[0]["threadId"], first);
            assert_eq!(chat.thread()?.unwrap(), first);
            let again = last.chats()?.fork(last.id, last.turns()?[0].number)?;
            let dir = chat.dir.clone();
            assert_eq!(Chat { dir, id: again }.send("off")?.answer, "one off");
            // Nor once Ruca looked where a rewind of the message after it would go back to.
            chat.review(&later)?;
            let next = fork(&two)?;
            let sent = next.send("next")?;
            assert_eq!(sent.answer, "one two next");
            next.rewind(&sent)?;
            assert_eq!(next.send("other")?.answer, "one two other");

            // Turns of an earlier Ruca: the one before another, and one that two can be.
            forget(chat, &[&one, &two]);
            assert_eq!(fork(&one)?.send("old")?.answer, "one old");
            let refused = chat.chats()?.fork(chat.id, two.number).unwrap_err();
            assert!(refused.to_string().contains("no record"), "{refused}");

            fs::write(chat.dir.join("version"), "0.179.9")?;
            let refused = chat.chats()?.fork(chat.id, one.number).unwrap_err();
            assert!(refused.to_string().contains("needs Codex 0.180.0"));
            Ok(())
        },
    )
}

#[test]
fn side_questions_are_asked_once_and_their_chat_learns_nothing() -> io::Result<()> {
    let name = "codex::side_questions_are_asked_once_and_their_chat_learns_nothing";
    alone(name, asked_beside)
}

#[test]
fn a_fork_that_fails_sends_nothing_and_is_made_by_the_next_turn() -> io::Result<()> {
    alone(
        "codex::a_fork_that_fails_sends_nothing_and_is_made_by_the_next_turn",
        |chat| {
            chat.send("one")?;
            let two = chat.send("two")?;
            fs::write(chat.dir.join("version"), "0.179.9")?;
            chat.refused(&two, "needs Codex 0.180.0 or later")?;
            fs::remove_file(chat.dir.join("version"))?;
            chat.rewind(&two)?;
            for (name, text, why) in [
                ("no-fork", "", "the disk is full"),
                ("version", "0.179.9", "needs Codex 0.180.0 or later"),
                ("broken", "", "nothing was sent"),
            ] {
                fs::write(chat.dir.join(name), text)?;
                let failed = chat.send("again")?;
                assert_eq!(failed.state, "failed");
                let error = failed.error.as_deref().unwrap();
                assert!(error.contains(why), "{error}");
                assert_eq!(chat.thread()?, None);
                fs::remove_file(chat.dir.join(name))?;
                let last = rows(chat, "argv.jsonl")?.pop().unwrap();
                assert_eq!(last, json!(["app-server"]));
                chat.rewind(&failed)?;
            }
            assert_eq!(chat.send("once more")?.answer, "one once more");
            Ok(())
        },
    )
}

#[test]
fn stopped_turns_summaries_and_the_terminal_leave_a_way_back() -> io::Result<()> {
    alone(
        "codex::stopped_turns_summaries_and_the_terminal_leave_a_way_back",
        |chat| {
            chat.send("one")?;
            let stop = || {
                chat.start("wait")?;
                chat.until(|turn| turn.answer.ends_with("wait"))?;
                chat.chats()?.cancel(chat.id)?;
                chat.until(|turn| turn.state != "running")
            };
            stop()?;
            // Codex forks no turn without an end by its name.
            let after = chat.send("after")?;
            chat.rewind(&after)?;
            assert_eq!(chat.send("then")?.answer, "one wait then");
            assert!(forks(chat)?[0]["beforeTurnId"].is_string());
            // Nor is there one after it if the next never came to Codex.
            stop()?;
            fs::write(chat.dir.join("broken"), "")?;
            let failed = chat.send("failed")?;
            fs::remove_file(chat.dir.join("broken"))?;
            chat.rewind(&failed)?;
            assert_eq!(chat.send("next")?.answer, "one wait then wait next");

            let summary = chat.send("compact")?;
            let last = chat.send("last")?;
            assert_eq!(last.answer, "[one wait then wait next compact] last");
            chat.rewind(&last)?;
            let last = chat.send("late")?;
            assert_eq!(last.answer, "[one wait then wait next compact] late");
            // A fork from before the summary has none.
            chat.rewind(&summary)?;
            assert_eq!(chat.send("full")?.answer, "one wait then wait next full");

            // What the user did in the terminal came before the next message.
            in_terminal(chat, &chat.thread()?.unwrap(), "cli")?;
            let ruca = chat.send("ruca")?;
            chat.rewind(&ruca)?;
            let end = chat.send("end")?;
            assert_eq!(end.answer, "one wait then wait next full cli end");

            fs::remove_dir_all(chat.dir.join("codex-home"))?;
            chat.refused(&end, "Codex's own record")?;
            Ok(())
        },
    )
}

#[test]
fn a_turn_of_an_earlier_ruca_is_found_where_no_other_can_be_meant() -> io::Result<()> {
    alone(
        "codex::a_turn_of_an_earlier_ruca_is_found_where_no_other_can_be_meant",
        |chat| {
            // The same words twice, with a goal once.
            let one = chat.send("go on")?;
            chat.chats()?
                .options(chat.id, None, Some(Some("Ship".into())))?;
            let two = chat.send("go on")?;
            let three = chat.send("three")?;
            let thread = chat.thread()?.unwrap();
            in_terminal(chat, &thread, "cli")?;
            let four = chat.send("four")?;
            forget(chat, &[&one, &two, &three, &four]);
            // Two turns of Codex's are in the time of the third.
            chat.refused(&four, "no record of where Codex was")?;
            chat.review(&three)?;
            chat.chats()?.options(chat.id, None, Some(None))?;
            chat.rewind(&three)?;
            let goal = "Conversation goal:\nShip\n\nMessage:\ngo on";
            assert_eq!(chat.send("then")?.answer, format!("go on {goal} then"));
            // The earlier file is still known after the fork.
            chat.rewind(&two)?;
            assert_eq!(chat.send("other")?.answer, "go on other");
            Ok(())
        },
    )
}
