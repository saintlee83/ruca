//! The same in OpenCode and Copilot chats, whose programs fork a session before the turn.
use super::*;
use serde_json::Value;
use std::io::Write;

/// Each of these is run with both.
macro_rules! with_both {
    ($($test:ident: $opencode:ident, $copilot:ident;)*) => {$(
        #[test]
        fn $opencode() -> io::Result<()> {
            alone(concat!("sessions::", stringify!($opencode)), $test)
        }
        #[test]
        fn $copilot() -> io::Result<()> {
            alone(concat!("sessions::", stringify!($copilot)), $test)
        }
    )*};
}

with_both! {
    goes_on_from_a_fork: opencode_goes_on_from_a_fork, copilot_goes_on_from_a_fork;
    counts_all_that_was_before: opencode_counts_all_that_was_before, copilot_counts_all_that_was_before;
    is_undone: opencode_is_undone, copilot_is_undone;
    sends_nothing_without_its_fork: opencode_sends_nothing_without_its_fork, copilot_sends_nothing_without_its_fork;
}

#[test]
fn opencode_two_continues_only_an_exact_fork_with_either_api() -> io::Result<()> {
    alone(
        "sessions::opencode_two_continues_only_an_exact_fork_with_either_api",
        |chat| {
            let version = chat.dir.join("version");
            fs::write(&version, "2.0.3")?;
            let first = chat.send("one")?;
            assert_eq!(first.answer, "one", "{first:?}");
            let two = chat.send("two")?;
            assert_eq!(two.answer, "one two", "{two:?}");
            let session = chat.thread()?.unwrap();
            let kept = || {
                database(chat).query_row(
            "SELECT group_concat(id||time_created||data) FROM session_message WHERE session_id=?",
            [&session], |r| r.get::<_,String>(0)
        ).unwrap()
            };
            let original = kept();
            chat.rewind(&two)?;
            let again = chat.send("again")?;
            assert_eq!(again.answer, "one again", "{again:?}");
            let fork = chat.thread()?.unwrap();
            assert_ne!(fork, session);
            assert_eq!(kept(), original);
            assert_eq!(
                rows(chat, "forks.jsonl")?[0][1]["boundary"]["type"],
                "before"
            );
            fs::write(&version, "2.4.0")?;
            chat.rewind(&again)?;
            chat.undo()?;
            assert_eq!(chat.thread()?.unwrap(), fork);
            chat.rewind(&again)?;
            for marker in ["wrong", "changed", "lost"] {
                let path = chat.dir.join(marker);
                fs::write(&path, "")?;
                let failed = chat.send("not sent")?;
                assert_eq!(failed.state, "failed", "{failed:?}");
                assert!(
                    failed
                        .error
                        .as_deref()
                        .unwrap()
                        .contains("nothing was sent")
                );
                assert_eq!(chat.thread()?, None);
                fs::remove_file(path)?;
                chat.rewind(&failed)?;
            }
            assert_eq!(chat.send("next")?.answer, "one next");
            assert!(rows(chat, "forks.jsonl")?[1][1]["before"].is_string());
            let never_sent: usize = database(chat)
                .query_row(
                    "SELECT count(*) FROM session_message WHERE data LIKE '%not sent%'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(never_sent, 0);
            assert_eq!(kept(), original);
            Ok(())
        },
    )
}

fn is_opencode(chat: &Chat) -> io::Result<bool> {
    Ok(chat.chats()?.info(chat.id)?.provider == Provider::OpenCode)
}

fn rows(chat: &Chat, name: &str) -> io::Result<Vec<Value>> {
    let text = fs::read_to_string(chat.dir.join(name)).unwrap_or_default();
    text.lines()
        .map(|row| Ok(serde_json::from_str(row)?))
        .collect()
}

/// The sessions that were forked.
fn forked(chat: &Chat) -> io::Result<Vec<String>> {
    let of = |asked: &Value| {
        asked[0]
            .as_str()
            .or(asked["sessionId"].as_str())
            .unwrap()
            .into()
    };
    Ok(rows(chat, "forks.jsonl")?.iter().map(of).collect())
}

fn events(chat: &Chat, session: &str) -> PathBuf {
    let state = chat.dir.join("copilot-home/session-state");
    state.join(session).join("events.jsonl")
}

fn database(chat: &Chat) -> Connection {
    Connection::open(chat.dir.join("data/opencode/opencode.db")).unwrap()
}

/// All that the agent keeps of a session.
fn kept(chat: &Chat, session: &str) -> io::Result<String> {
    if !is_opencode(chat)? {
        return fs::read_to_string(events(chat, session));
    }
    let sql = "SELECT group_concat(id||time_created||data) FROM message WHERE session_id=?";
    Ok(database(chat)
        .query_row(sql, [session], |r| r.get(0))
        .unwrap())
}

/// As if the user had taken a message back in the program itself.
fn take_out(chat: &Chat, session: &str, said: &str) -> io::Result<()> {
    if is_opencode(chat)? {
        // With its reply, which ends in the same words here.
        let sql = "DELETE FROM message WHERE session_id=? AND data LIKE ?";
        let gone = database(chat).execute(sql, [session, &format!("%{said}\"%")]);
        assert_eq!(gone.unwrap(), 2);
        return Ok(());
    }
    let all = kept(chat, session)?;
    let left = all.lines().filter(|line| {
        let row: Value = serde_json::from_str(line).unwrap();
        row["type"] != "user.message" || row["data"]["content"] != said
    });
    let left: Vec<_> = left.map(|line| format!("{line}\n")).collect();
    assert_eq!(left.len() + 1, all.lines().count());
    fs::write(events(chat, session), left.concat())
}

/// As the user does in the program's own terminal.
fn in_terminal(chat: &Chat, prompt: &str) -> io::Result<()> {
    let session = chat.thread()?.unwrap();
    let (program, args) = match is_opencode(chat)? {
        true => ("opencode", vec!["run", "--session", &session]),
        false => ("copilot", vec!["terminal", &session]),
    };
    let mut agent = Command::new(chat.dir.join(program))
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()?;
    agent.stdin.take().unwrap().write_all(prompt.as_bytes())?;
    assert!(agent.wait()?.success());
    Ok(())
}

fn goes_on_from_a_fork(chat: &Chat) -> io::Result<()> {
    let one = chat.send("one")?;
    let two = chat.send("two")?;
    let three = chat.send("three")?;
    assert_eq!(three.answer, "one two three", "{three:?}");
    let first = chat.thread()?.unwrap();
    if is_opencode(chat)? {
        // As its killed server leaves the database.
        let log = chat.dir.join("data/opencode/opencode.db-wal");
        assert!(fs::metadata(log)?.len() > 0);
    }
    let shown = chat.review(&three)?;
    assert!(!shown.starts_over() && !shown.retells());
    let before = kept(chat, &first)?;
    let started = rows(chat, "argv.jsonl")?.len();
    chat.chats()?.rewind(&shown)?;
    assert_eq!(rows(chat, "argv.jsonl")?.len(), started);
    assert_eq!((chat.thread()?, chat.said()?.len()), (None, 2));

    // Nobody is there to answer it, so OpenCode runs without a server.
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    chat.chats()?.send(chat.id, "again", worker)?;
    let again = chat.until(|turn| !["queued", "running"].contains(&&*turn.state))?;
    assert_eq!(again.answer, "one two again", "{again:?}");
    let fork = chat.thread()?.unwrap();
    assert_ne!(fork, first);
    assert_eq!(kept(chat, &first)?, before);
    assert_eq!(chat.send("more")?.answer, "one two again more");
    assert_eq!(chat.thread()?.unwrap(), fork);
    assert_eq!(forked(chat)?, [&*first]);

    // The end of the session, then back beyond the fork.
    let last = chat.send("last")?;
    chat.rewind(&last)?;
    assert_eq!(chat.send("end")?.answer, "one two again more end");
    chat.rewind(&two)?;
    assert_eq!(chat.send("other")?.answer, "one other");
    assert_eq!(forked(chat)?, [&*first, &fork, &first]);

    let shown = chat.review(&one)?;
    assert!(shown.starts_over());
    chat.chats()?.rewind(&shown)?;
    assert_eq!(chat.send("new")?.answer, "new");
    assert_eq!(forked(chat)?.len(), 3);
    assert_eq!(kept(chat, &first)?, before);
    Ok(())
}

fn counts_all_that_was_before(chat: &Chat) -> io::Result<()> {
    chat.send("one")?;
    in_terminal(chat, "cli")?;
    let two = chat.send("two")?;
    assert_eq!(two.answer, "one cli two");
    // As if both turns ran in an earlier Ruca, which kept nothing of where the agent was.
    let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
    assert_eq!(db.execute("DELETE FROM chat_turn_ends", []).unwrap(), 2);
    chat.rewind(&two)?;
    assert_eq!(chat.send("then")?.answer, "one cli then");
    // One that was stopped before the agent said anything.
    chat.hold("hold")?;
    let next = chat.send("next")?;
    assert_eq!(next.answer, "one cli then hold next");
    chat.rewind(&next)?;
    assert_eq!(chat.send("later")?.answer, "one cli then hold later");

    let summary = chat.send("summarize")?;
    let last = chat.send("last")?;
    assert_eq!(last.answer, "[one cli then hold later summarize] last");
    chat.rewind(&last)?;
    let late = chat.send("late")?;
    assert_eq!(late.answer, "[one cli then hold later summarize] late");
    if !is_opencode(chat)? {
        chat.send("/compact")?;
        let on = chat.send("on")?;
        chat.rewind(&on)?;
        let off = chat.send("off")?;
        assert_eq!(off.answer, "[[one cli then hold later summarize] late] off");
    }
    // A fork from before the summary has none.
    chat.rewind(&summary)?;
    let full = chat.send("full")?;
    assert_eq!(full.answer, "one cli then hold later full");

    // The program itself can take messages out of a session.
    let end = chat.send("end")?;
    take_out(chat, &chat.thread()?.unwrap(), "full")?;
    chat.refused(&end, "own record")?;
    for folder in ["data", "copilot-home"] {
        let _ = fs::remove_dir_all(chat.dir.join(folder));
    }
    chat.refused(&full, "own record")?;
    if is_opencode(chat)? {
        // What is wrong with it is said as it is, also where Ruca kept nothing itself.
        fs::create_dir_all(chat.dir.join("data/opencode"))?;
        fs::write(chat.dir.join("data/opencode/opencode.db"), "nothing of it")?;
        db.execute("DELETE FROM chat_turn_ends", []).unwrap();
        chat.refused(&full, "not a database")?;
    }
    Ok(())
}

fn is_undone(chat: &Chat) -> io::Result<()> {
    chat.send("one")?;
    let two = chat.send("two")?;
    let first = chat.thread()?;
    chat.rewind(&two)?;
    chat.undo()?;
    assert_eq!(chat.thread()?, first);
    assert_eq!(chat.send("three")?.answer, "one two three");
    assert_eq!(chat.thread()?, first);
    assert!(forked(chat)?.is_empty());

    // Messages that did not reach the agent leave the undo as it is, also if they are taken back.
    chat.rewind(&two)?;
    fs::write(chat.dir.join("broken"), "")?;
    assert_eq!(chat.send("again")?.state, "failed");
    fs::remove_file(chat.dir.join("broken"))?;
    let failed = chat.send("fail")?;
    assert_eq!((&*failed.state, &*failed.answer), ("failed", ""));
    let error = failed.error.as_deref().unwrap();
    assert!(error.contains("No quota left"), "{error}");
    // The agent had made its fork by then.
    assert_ne!(chat.thread()?, first);
    assert!(chat.thread()?.is_some());
    chat.rewind(&failed)?;
    chat.undo()?;
    assert_eq!(chat.said()?, ["one", "two", "three", "again", "fail"]);
    assert_eq!(chat.thread()?, first);
    assert_eq!(chat.send("four")?.answer, "one two three four");
    chat.rewind(&two)?;
    assert_eq!(chat.send("then")?.answer, "one then");
    assert_eq!(chat.chats()?.rewind_undo(chat.id)?, None);
    Ok(())
}

fn sends_nothing_without_its_fork(chat: &Chat) -> io::Result<()> {
    let (old, why) = match is_opencode(chat)? {
        true => ("1.3.17", "needs OpenCode 1.4.0 or later"),
        false => ("1.0.89-0", "needs Copilot CLI 1.0.90 or later"),
    };
    let one = chat.send("one")?;
    let two = chat.send("two")?;
    let first = chat.thread()?.unwrap();
    let before = kept(chat, &first)?;
    // The time of a message says nothing then.
    let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
    let sent = |later: i64| {
        let sql = "UPDATE turns SET created=created+? WHERE number=?";
        db.execute(sql, params![later, one.number]).unwrap()
    };
    sent(3_600_000);
    chat.refused(&two, "clock was set back")?;
    sent(-3_600_000);
    fs::write(chat.dir.join("version"), old)?;
    chat.refused(&two, why)?;
    if is_opencode(chat)? {
        fs::write(chat.dir.join("version"), "2.2.7")?;
        chat.refused(&two, "different version")?;
    }
    // A new session needs no fork.
    assert!(chat.review(&one)?.starts_over());
    fs::remove_file(chat.dir.join("version"))?;
    chat.rewind(&two)?;
    for (name, text, why) in [
        ("no-fork", "", "the disk is full"),
        ("version", old, why),
        ("broken", "", "nothing was sent"),
        ("lost", "", "does not end where it should"),
        // Another Copilot than the one that said its version.
        ("served", "", why),
    ] {
        if (name == "lost") != is_opencode(chat)? && ["lost", "served"].contains(&name) {
            continue;
        }
        fs::write(chat.dir.join(name), text)?;
        let failed = chat.send("again")?;
        assert_eq!(failed.state, "failed");
        let error = failed.error.as_deref().unwrap();
        assert!(error.contains(why), "{error}");
        assert_eq!(chat.thread()?, None);
        assert_eq!(kept(chat, &first)?, before);
        fs::remove_file(chat.dir.join(name))?;
        chat.rewind(&failed)?;
    }
    let came = if is_opencode(chat)? {
        let sql = "SELECT count(*) FROM message WHERE data LIKE '%again%'";
        database(chat).query_row(sql, [], |r| r.get(0)).unwrap()
    } else {
        let mut said = String::new();
        for session in fs::read_dir(chat.dir.join("copilot-home/session-state"))? {
            said += &fs::read_to_string(session?.path().join("events.jsonl"))?;
        }
        said.matches("again").count()
    };
    assert_eq!(came, 0);
    assert_eq!(chat.send("once more")?.answer, "one once more");
    Ok(())
}
