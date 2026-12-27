use super::*;
use crate::chat::rewind::{Before, tests::Fixture};
use serde_json::json;
use std::fs;

const SESSION: &str = "639f270b-1c3b-4ab4-a930-399df231d60f";

fn id(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

/// A record of Claude's that comes after another one.
fn record(n: u64, before: u64, kind: &str, more: Value) -> Value {
    let mut record = json!({"type":kind,"uuid":id(n),"parentUuid":(before > 0).then(|| id(before)),
        "timestamp":format!("2026-12-26T00:00:{:02}.000Z", n % 60)});
    let more = more.as_object().unwrap().clone();
    record.as_object_mut().unwrap().extend(more);
    record
}

fn user(n: u64, before: u64, content: impl Into<Value>) -> Value {
    record(
        n,
        before,
        "user",
        json!({"message":{"content":content.into()}}),
    )
}

fn reply(n: u64, before: u64, text: &str) -> Value {
    let content = json!([{"type":"thinking","thinking":"hm"},{"type":"text","text":text}]);
    record(
        n,
        before,
        "assistant",
        json!({"message":{"content":content}}),
    )
}

fn pin(leaf: u64) -> Value {
    json!({"type":"last-prompt","leafUuid":id(leaf)})
}

fn lines_of(records: &[Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}

fn read(text: &str) -> io::Result<Talk> {
    let log = tempfile::NamedTempFile::new()?;
    fs::write(log.path(), text)?;
    claude::read(log.path())
}

fn said(talk: &Talk) -> Vec<(&str, &str)> {
    let turns = talk.turns.iter();
    turns.map(|t| (&*t.prompt, &*t.answer)).collect()
}

#[test]
fn the_branch_shown_is_the_one_that_claude_goes_on_with() -> io::Result<()> {
    let shown = |all: &[Value]| {
        let talk = read(&lines_of(all)).unwrap();
        assert_eq!(talk.unshown, Unshown::default());
        let words = talk.turns.iter().map(|turn| turn.prompt.clone());
        let words: Vec<_> = words.collect();
        (words.join(", "), talk.turns.back().unwrap().end.clone())
    };
    let mut all = vec![
        user(1, 0, "one"),
        reply(2, 1, "1"),
        user(3, 2, "taken back"),
        reply(4, 3, "gone"),
        user(5, 2, "two"),
        reply(6, 5, "2"),
    ];
    assert_eq!(shown(&all), ("one, two".into(), id(6)));
    // Claude notes the place it went back to. What goes on from there comes after that.
    all.insert(4, pin(2));
    assert_eq!(shown(&all), ("one, two".into(), id(6)));
    all.push(pin(4));
    assert_eq!(shown(&all), ("one, taken back".into(), id(4)));
    all.push(user(7, 4, "three"));
    assert_eq!(shown(&all), ("one, taken back, three".into(), id(7)));
    // A place that is not there counts for nothing, nor does what names an older session.
    all.push(json!({"type":"last-prompt","leafUuid":Uuid::nil()}));
    all.push(json!({"type":"summary","leafUuid":id(2)}));
    assert_eq!(shown(&all), ("one, taken back, three".into(), id(7)));

    // A first message can be sent as long as Claude still comes by the place the chat has.
    let home = tempfile::tempdir()?;
    let log = home.path().join(format!("projects/work/{SESSION}.jsonl"));
    fs::create_dir_all(log.parent().unwrap())?;
    let leads = |all: &[Value], n| {
        fs::write(&log, lines_of(all)).unwrap();
        claude::leads_to(home.path(), SESSION, &id(n))
    };
    assert!(leads(&all, 4)?);
    assert!(!leads(&all, 6)?);
    all.push(record(
        8,
        0,
        "system",
        json!({"subtype":"compact_boundary","logicalParentUuid":id(7)}),
    ));
    all.push(user(9, 8, "after the summary"));
    assert!(leads(&all, 9)?);
    assert!(!leads(&all, 7)?);
    let gone = claude::leads_to(home.path(), &id(1), &id(1)).unwrap_err();
    assert_eq!(
        gone.to_string(),
        "Claude no longer has a file of this session."
    );
    Ok(())
}

#[test]
fn a_session_of_claude_is_shown_as_the_messages_of_its_turns() -> io::Result<()> {
    let use_tool = json!({"message":{"content":[{"type":"tool_use","name":"Bash"}]}});
    let steer = |mode: &str| {
        json!({"attachment":{"type":"queued_command","commandMode":mode,
            "prompt":[{"type":"text","text":"also this"}],"origin":{"kind":"human"}}})
    };
    let all = [
        user(1, 0, "<local-command-caveat>x</local-command-caveat>"),
        user(
            2,
            1,
            json!([{"type":"image"},{"type":"text","text":"<ide_opened_file>a.rs</ide_opened_file>"},
                {"type":"text","text":"look <b>here</b>"}]),
        ),
        reply(3, 2, "\n\nLooking"),
        record(4, 3, "assistant", use_tool.clone()),
        record(
            5,
            4,
            "user",
            json!({"isSidechain":true,"message":{"content":"to a subagent"}}),
        ),
        user(
            6,
            4,
            json!([{"type":"tool_result","content":"secret output"}]),
        ),
        record(7, 6, "attachment", steer("prompt")),
        record(8, 7, "attachment", steer("task-notification")),
        reply(9, 8, "Found it"),
        user(
            10,
            9,
            "<command-name>/model</command-name>\n<command-args>opus</command-args>",
        ),
        user(
            11,
            10,
            "<local-command-stdout>Set model</local-command-stdout>",
        ),
        user(
            12,
            11,
            "<command-message>x</command-message><command-name>/review</command-name>",
        ),
        record(
            13,
            12,
            "user",
            json!({"isMeta":true,"message":{"content":"The skill's text"}}),
        ),
        reply(14, 13, "Reviewed"),
        record(
            15,
            14,
            "user",
            json!({"origin":{"kind":"task-notification"},
            "message":{"content":"a task ended"}}),
        ),
        reply(16, 15, "Noted"),
        user(17, 16, json!([{"type":"image"}])),
        record(18, 17, "assistant", use_tool),
        user(19, 18, "[Request interrupted by user for tool use]"),
        record(
            20,
            19,
            "assistant",
            json!({"isApiErrorMessage":true,
            "message":{"content":[{"type":"text","text":"API Error"}]}}),
        ),
    ];
    // Claude passes over a line that it cannot read, and goes on from what was before.
    let mut text = lines_of(&all);
    let broken = text.find(&format!("\"uuid\":\"{}\"", id(15))).unwrap();
    text.replace_range(broken..=broken, "");
    let talk = read(&text)?;
    assert_eq!(
        said(&talk),
        [
            ("look <b>here</b>", "Looking\n\nFound it"),
            ("/review", "Reviewed\n\nNoted"),
            ("[Image]", ""),
        ]
    );
    let steps = &talk.turns[0].steps;
    assert_eq!((steps.len(), steps[0].target.as_str()), (1, "also this"));
    assert_eq!(steps[0].steer.as_ref().unwrap().after, "Looking".len());
    let ends: Vec<_> = talk.turns.iter().map(|t| (t.end.clone(), t.over)).collect();
    // The next turn begins after the command that was only for Claude's own program.
    assert_eq!(ends, [(id(11), true), (id(16), true), (id(20), false)]);
    assert_eq!((talk.unshown, talk.plan), (Unshown::default(), false));
    Ok(())
}

#[test]
fn a_summary_and_what_is_missing_are_told_of() -> io::Result<()> {
    let boundary = json!({"subtype":"compact_boundary","logicalParentUuid":id(2),
        "compactMetadata":{"preTokens":152_000,"postTokens":9_800}});
    let summary = json!({"isCompactSummary":true,"message":{"content":"This session goes on"}});
    let mut all = vec![
        user(1, 0, "one"),
        reply(2, 1, "1"),
        record(3, 0, "system", boundary),
        record(4, 3, "user", summary),
        user(5, 4, "two"),
        record(
            6,
            5,
            "assistant",
            json!({"message":{"content":[{"type":"text","text":"2"}]}}),
        ),
        json!({"type":"permission-mode","permissionMode":"plan"}),
    ];
    let talk = read(&lines_of(&all))?;
    assert_eq!(said(&talk), [("one", "1"), ("two", "2")]);
    let compacted = &talk.turns[0].steps[0];
    assert_eq!(compacted.action, steps::COMPACTED);
    assert_eq!(compacted.target, "152k → 9.8k tokens");
    let unshown = |earlier, summarized| Unshown {
        earlier,
        summarized,
    };
    // The turn tells of its summary, as long as the chat has that turn.
    assert_eq!((talk.unshown, talk.plan), (unshown(false, false), true));
    // A copy that Claude made of the session can begin with the summary.
    all.drain(..2);
    let talk = read(&lines_of(&all))?;
    assert_eq!(talk.unshown, unshown(true, false));
    assert_eq!(said(&talk), [("", ""), ("two", "2")]);
    assert_eq!(talk.turns[0].steps[0].action, steps::COMPACTED);

    let mut all = vec![user(1, 0, "x".repeat(PROMPT_LIMIT + 9))];
    for n in 2..=MOST_TURNS as u64 + 1 {
        all.push(user(n, n - 1, format!("turn {n}")));
    }
    let talk = read(&lines_of(&all[..MOST_TURNS]))?;
    assert_eq!(talk.unshown, Unshown::default());
    let first = &talk.turns[0].prompt;
    assert_eq!(first.len(), PROMPT_LIMIT + "…".len());
    let talk = read(&lines_of(&all))?;
    assert_eq!(talk.unshown, unshown(true, false));
    assert_eq!(
        (talk.turns.len(), &*talk.turns[0].prompt),
        (MOST_TURNS, "turn 2")
    );
    // The summary is in the turn that the chat has no room for.
    let summary = json!({"subtype":"compact_boundary","logicalParentUuid":id(1)});
    all[1] = record(2, 0, "system", summary);
    all.push(user(MOST_TURNS as u64 + 2, MOST_TURNS as u64 + 1, "last"));
    assert_eq!(read(&lines_of(&all))?.unshown, unshown(true, true));

    let mut talk = Talk::default();
    for _ in 0..=MOST_STEPS {
        talk.steer("and this", 1);
    }
    assert_eq!(talk.turns[0].steps.len(), MOST_STEPS);
    Ok(())
}

#[test]
fn what_stands_before_a_message_is_never_a_part_of_it() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let folder = home.path().join("projects/work");
    fs::create_dir_all(&folder)?;
    let result = |n, before| {
        let mut result = user(n, before, json!([{"type":"tool_result","content":"ok"}]));
        result["toolUseResult"] = json!({"stdout":"ok"});
        result
    };
    let mut aside = user(4, 3, "for a subagent");
    aside["isSidechain"] = json!(true);
    let all = [
        user(1, 0, "one"),
        reply(2, 1, "yes"),
        user(5, 2, "two"),
        aside,
        reply(6, 5, "I look"),
        result(7, 6),
        reply(8, 7, "done"),
        user(9, 8, "three"),
        reply(10, 9, "well"),
        // Taken back, and said again.
        user(11, 8, "four"),
    ];
    fs::write(folder.join(format!("{SESSION}.jsonl")), lines_of(&all))?;
    let before = |sent: u64, end: Option<u64>| -> io::Result<_> {
        let sent = moment(&format!("2026-12-26T00:00:{sent:02}.000Z")).unwrap();
        let end = end.map(id);
        let found = claude::before(home.path(), SESSION, end.as_deref(), sent)?;
        Ok(match found {
            Before::At(point) => point.message,
            Before::Start => "start".to_owned(),
            Before::Unknown => "unknown".to_owned(),
        })
    };
    assert_eq!(before(1, Some(8))?, "start");
    assert_eq!(before(3, Some(8))?, id(2));
    assert_eq!(before(9, Some(10))?, id(8));
    assert_eq!(before(9, None)?, id(8));
    assert_eq!(before(12, None)?, id(11));
    // The clock was set back since "two" was sent, so its own row seems older than it is.
    assert_eq!(before(6, Some(8))?, "unknown");
    // And one of which nothing is there.
    assert_eq!(before(9, Some(8))?, "unknown");
    Ok(())
}

#[test]
fn a_line_too_long_for_any_agent_is_passed_over() -> io::Result<()> {
    let long = "x".repeat(FRAME_LIMIT * 2 + 10);
    let text = format!("one\n{long}\ntwo\n{long}");
    let mut all = vec![];
    lines(text.as_bytes(), |line| {
        all.push(String::from_utf8_lossy(line).into_owned());
        Ok(())
    })?;
    assert_eq!(all, ["one\n", "", "two\n", ""]);
    Ok(())
}

/// The lines of a session file of Codex's.
fn rollout(home: &Path, thread: &str, told: &[Value]) {
    let day = home.join("sessions/2026/12/26");
    fs::create_dir_all(&day).unwrap();
    let mut all = vec![json!({"type":"session_meta","payload":{"id":thread}})];
    all.extend(told.iter().enumerate().map(|(n, payload)| {
        let at = format!("2026-12-26T00:00:{:02}.000Z", n % 60);
        json!({"timestamp":at,"type":"event_msg","payload":payload})
    }));
    let name = format!("rollout-2026-12-26T00-00-00-{thread}.jsonl");
    fs::write(day.join(name), lines_of(&all)).unwrap();
}

fn event(kind: &str, turn: &str) -> Value {
    json!({"type":kind,"turn_id":turn})
}

fn item(kind: &str, text: &str) -> Value {
    json!({"type":"item_completed","item":{"type":kind,"content":[{"type":"Text","text":text}]}})
}

#[test]
fn a_session_of_codex_is_shown_as_the_messages_of_its_turns() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let mut told = vec![
        event("task_started", "a"),
        item("UserMessage", "one"),
        item("Reasoning", "agent_message"),
        item("AgentMessage", "1"),
        item("UserMessage", "also this"),
        item("AgentMessage", "and that"),
        event("task_complete", "a"),
        // One that nobody asked for, as Codex goes on with a goal.
        event("task_started", "b"),
        item("AgentMessage", "going on"),
        event("task_complete", "b"),
        event("task_started", "c"),
        json!({"type":"item_completed","item":{"type":"ContextCompaction"}}),
        event("task_complete", "c"),
        event("task_started", "p"),
        item("UserMessage", "plan it"),
        json!({"type":"item_completed","item":{"type":"Plan","id":"p-plan","text":"# Plan"}}),
        json!({"type":"item_completed","item":{"type":"plan","id":"p-more","text":"## Then"}}),
        item("AgentMessage", "Shall I?"),
        event("task_complete", "p"),
        event("task_started", "d"),
        json!({"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"local_image"}]}}),
        event("turn_aborted", "d"),
    ];
    rollout(home.path(), SESSION, &told);
    let talk = codex::read(home.path(), SESSION)?;
    assert_eq!(
        said(&talk),
        [
            ("one", "1\n\nand that\n\ngoing on"),
            ("/compact", ""),
            ("plan it", "# Plan\n\n## Then\n\nShall I?"),
            ("[Image]", "")
        ]
    );
    let steer = &talk.turns[0].steps[0];
    assert_eq!(
        (steer.target.as_str(), steer.steer.as_ref().unwrap().after),
        ("also this", 1)
    );
    let ends: Vec<_> = talk.turns.iter().map(|t| (&*t.end, t.over)).collect();
    assert_eq!(ends, [("b", true), ("c", true), ("p", true), ("d", false)]);
    assert_eq!(talk.turns[1].steps[0].action, steps::COMPACTED);
    assert_eq!((talk.unshown, talk.size), (Unshown::default(), None));

    // One that has not ended can still get more, and is known by how much there was.
    told.truncate(told.len() - 1);
    rollout(home.path(), SESSION, &told);
    let size = codex::read(home.path(), SESSION)?.size;
    assert_eq!(size, Some(told.len() as u64 + 1));

    // An earlier Codex, which took messages back in the same file.
    let message = |kind: &str, text: &str| json!({"type":kind,"message":text});
    let mut told = vec![];
    for id in ["a", "b", "c"] {
        told.push(event("task_started", id));
        told.push(message("user_message", id));
        told.push(message("agent_message", "yes"));
        told.push(event("task_complete", id));
    }
    told.extend([
        event("task_started", "summary"),
        json!({"type":"context_compacted"}),
        event("task_complete", "summary"),
        json!({"type":"thread_rolled_back","num_turns":2}),
        event("task_started", "d"),
        message("user_message", "d"),
        event("task_complete", "d"),
    ]);
    rollout(home.path(), SESSION, &told);
    let talk = codex::read(home.path(), SESSION)?;
    assert_eq!(said(&talk), [("a", "yes"), ("d", "")]);
    // The summary was taken back too.
    assert!(!talk.unshown.summarized && talk.turns.iter().all(|t| t.steps.is_empty()));

    // A still earlier one said nothing of its turns, so nothing can go on from them.
    told.retain(|told| told["turn_id"].is_null() && told["num_turns"].is_null());
    rollout(home.path(), SESSION, &told);
    let talk = codex::read(home.path(), SESSION)?;
    assert_eq!(said(&talk)[..2], [("a", "yes"), ("b", "yes")]);
    assert_eq!(talk.turns.back().unwrap().end, "");
    let gone = codex::read(home.path(), &id(1)).unwrap_err();
    assert_eq!(
        gone.to_string(),
        "Codex no longer has a file of this session."
    );
    Ok(())
}

struct Session {
    f: Fixture,
    log: std::path::PathBuf,
}

impl Session {
    fn new() -> io::Result<Self> {
        let f = Fixture::new()?;
        let log = f
            .root
            .path()
            .join(format!("claude/projects/here/{SESSION}.jsonl"));
        Ok(Self { f, log })
    }

    fn write(&self, all: &[Value]) {
        fs::write(&self.log, lines_of(all)).unwrap();
    }

    fn resume(&self) -> io::Result<Uuid> {
        self.resume_as(Provider::Claude, self.f.root.path(), "full-access")
    }

    fn resume_as(&self, agent: Provider, cwd: &Path, permission: &str) -> io::Result<Uuid> {
        let from = CliSession {
            agent,
            id: SESSION,
            home: &self.f.root.path().join("claude"),
            log: &self.log,
            cwd,
            title: "Fix the build",
        };
        self.f.chats.continue_cli_session(&from, permission)
    }

    fn prompts(&self, chat: Uuid) -> io::Result<Vec<String>> {
        let turns = self.f.chats.history(chat, None, 99)?;
        Ok(turns.into_iter().map(|turn| turn.prompt).collect())
    }

    fn end(&self, chat: Uuid) -> io::Result<Option<(String, String)>> {
        self.f.chats.pending_fork(chat)
    }
}

#[test]
fn a_session_becomes_one_chat_that_waits_for_its_first_message() -> io::Result<()> {
    let s = Session::new()?;
    let chats = &s.f.chats;
    let plan = json!({"permissionMode":"plan","message":{"content":"one"}});
    let mut all = vec![record(1, 0, "user", plan), reply(2, 1, "1")];
    s.write(&all);
    let before = fs::read(&s.log)?;
    let chat = s.resume()?;
    assert_eq!(fs::read(&s.log)?, before);
    let info = chats.info(chat)?;
    assert_eq!(info.cwd, s.f.root.path().canonicalize()?);
    assert_eq!(info.title.as_deref(), Some("Fix the build"));
    assert_eq!(
        (info.imported.is_some(), chats.thread(chat)?),
        (false, None)
    );
    let turns = chats.history(chat, None, 9)?;
    assert_eq!((&*turns[0].prompt, &*turns[0].answer), ("one", "1"));
    assert_eq!(
        (&*turns[0].state, turns[0].finished_ms),
        ("completed", Some(1_798_243_202_000))
    );
    let options = chats.stored_options(chat)?;
    assert_eq!(options.permission.as_deref(), Some("full-access"));
    assert_eq!((options.model, options.reasoning_effort), (None, None));
    assert_eq!(chats.plan_mode(chat)?, Some(true));
    assert_eq!(s.end(chat)?, Some((SESSION.to_owned(), id(2))));
    let from = chats.forked_from(chat)?.unwrap();
    let unshown = Some(Unshown::default());
    assert_eq!(
        (from.source, from.through, from.terminal),
        (None, Some(turns[0].number), unshown)
    );
    // Neither did it run here, nor does it hide the session.
    let usage = chats.workspace_usage(&info.cwd, 1, None, false)?;
    assert!(usage.buckets.is_empty());
    assert!(
        !chats
            .provider_sessions()?
            .iter()
            .any(|(_, session)| session == SESSION)
    );

    // Again leads to it, and what the session has since comes along while nobody wrote there.
    assert_eq!(s.resume()?, chat);
    all.extend([user(3, 2, "two"), reply(4, 3, "2")]);
    s.write(&all);
    chats.set_permission(chat, Some("ask"))?;
    assert_eq!(s.resume()?, chat);
    assert_eq!(s.prompts(chat)?, ["one", "two"]);
    assert_eq!(s.end(chat)?.unwrap().1, id(4));
    assert!(chats.history(chat, None, 9)?[0].number > turns[0].number);
    assert_eq!(
        chats.stored_options(chat)?.permission.as_deref(),
        Some("ask")
    );
    assert_eq!(s.f.count("SELECT count(*) FROM chat_turn_ends"), 2);

    // Once it has a message of its own it stays, and the session has another chat.
    chats.queue_add(chat, "mine".to_owned())?;
    assert_eq!(s.resume()?, chat);
    all.push(user(5, 4, "three"));
    s.write(&all);
    let next = s.resume()?;
    assert_ne!(next, chat);
    assert_eq!(s.prompts(chat)?, ["one", "two"]);
    assert_eq!(s.prompts(next)?, ["one", "two", "three"]);
    assert_eq!(chats.history(next, None, 9)?[2].state, "interrupted");
    Ok(())
}

#[test]
fn a_chat_that_no_longer_knows_the_session_is_not_the_one_for_it() -> io::Result<()> {
    let s = Session::new()?;
    let chats = &s.f.chats;
    s.write(&[
        user(1, 0, "one"),
        reply(2, 1, "1"),
        user(3, 2, "two"),
        reply(4, 3, "2"),
    ]);
    let cleared = s.resume()?;
    let last = chats.history(cleared, None, 1)?[0].number;
    s.f.sql(
        "INSERT INTO chat_context_clears VALUES('r',?,'v',?)",
        params![cleared.to_string(), last],
    );
    s.f.sql(
        "DELETE FROM chat_rewinds WHERE chat=?",
        [cleared.to_string()],
    );
    let back = s.resume()?;
    assert_ne!(back, cleared);
    assert_eq!(s.resume()?, back);
    let shown = chats.review_rewind(back, chats.history(back, None, 1)?[0].number)?;
    chats.rewind(&shown)?;
    assert_eq!(s.end(back)?.unwrap().1, id(2));
    let third = s.resume()?;
    assert!(![cleared, back].contains(&third));
    assert_eq!(s.prompts(back)?, ["one"]);
    Ok(())
}

#[test]
fn what_the_user_wrote_can_be_brought_back_whatever_the_session_does() -> io::Result<()> {
    let s = Session::new()?;
    let chats = &s.f.chats;
    let mut all = vec![
        user(1, 0, "one"),
        reply(2, 1, "1"),
        user(3, 2, "two"),
        reply(4, 3, "2"),
    ];
    s.write(&all);
    let chat = s.resume()?;
    let two = chats.history(chat, None, 1)?[0].number;
    // The first message goes to a fork of the session.
    let own = s.f.turn(chat, "mine", &[])?.0;
    let later = s.f.turn(chat, "later", &[])?.0;
    s.f.sql("DELETE FROM chat_rewinds WHERE chat=?", [chat.to_string()]);
    let thread = "UPDATE chats SET thread='fork' WHERE id=?";
    s.f.sql(thread, [chat.to_string()]);

    chats.rewind(&chats.review_rewind(chat, own)?)?;
    let undo = chats.rewind_undo(chat)?.unwrap();
    assert_eq!(s.prompts(chat)?, ["one", "two"]);
    all.extend([user(5, 4, "three"), reply(6, 5, "3")]);
    s.write(&all);
    let next = s.resume()?;
    assert_ne!(next, chat);
    assert_eq!(s.prompts(next)?, ["one", "two", "three"]);
    chats.undo_rewind(&undo, None)?;
    assert_eq!(s.prompts(chat)?, ["one", "two", "mine", "later"]);

    // Claude went back to its start in the terminal, and no longer finds what the chat shows.
    let shown = chats.review_rewind(chat, own)?;
    all.push(user(7, 0, "from the start"));
    s.write(&all);
    let before = s.f.dump();
    let refused = |done: io::Result<()>| {
        let said = done.unwrap_err().to_string();
        assert!(said.contains("The session went on since"), "{said}");
        assert_eq!(s.f.dump(), before);
    };
    refused(chats.rewind(&shown).map(drop));
    for turn in [two, own] {
        refused(chats.review_rewind(chat, turn).map(drop));
    }
    refused(chats.fork(chat, two).map(drop));
    // The chat's own messages are in the fork.
    chats.review_rewind(chat, later)?;
    chats.fork(chat, own)?;
    Ok(())
}

#[test]
fn an_unused_chat_does_no_more_than_a_new_one_could() -> io::Result<()> {
    let s = Session::new()?;
    let chats = &s.f.chats;
    let mut all = vec![user(1, 0, "one"), reply(2, 1, "1")];
    s.write(&all);
    let chat = s.resume()?;
    let mode = || -> io::Result<_> {
        let permission = chats.stored_options(chat)?.permission.unwrap();
        Ok((permission, chats.plan_mode(chat)?.unwrap()))
    };
    let resume = |permission: &str| s.resume_as(Provider::Claude, s.f.root.path(), permission);
    assert_eq!(mode()?, ("full-access".into(), false));
    // The user has another mode for new chats by now.
    assert_eq!(resume("accept-edits")?, chat);
    assert_eq!(mode()?, ("accept-edits".into(), false));
    let plan = json!({"permissionMode":"plan","message":{"content":"two"}});
    all.push(record(3, 2, "user", plan));
    s.write(&all);
    assert_eq!(resume("full-access")?, chat);
    assert_eq!(s.prompts(chat)?, ["one", "two"]);
    assert_eq!(mode()?, ("accept-edits".into(), true));
    // One that has a message keeps what the user chose there.
    chats.set_permission(chat, Some("full-access"))?;
    chats.queue_add(chat, "mine".to_owned())?;
    assert_eq!(resume("ask")?, chat);
    assert_eq!(mode()?, ("full-access".into(), true));
    Ok(())
}

#[test]
fn a_summary_is_told_of_only_while_the_agent_has_it() -> io::Result<()> {
    let s = Session::new()?;
    let summary = json!({"subtype":"compact_boundary","logicalParentUuid":id(4)});
    s.write(&[
        user(1, 0, "one"),
        reply(2, 1, "1"),
        user(3, 2, "two"),
        reply(4, 3, "2"),
        record(5, 0, "system", summary),
        user(6, 5, "three"),
    ]);
    let chat = s.resume()?;
    let told = || s.f.chats.forked_from(chat).unwrap().unwrap().terminal;
    let unshown = |summarized| {
        Some(Unshown {
            earlier: false,
            summarized,
        })
    };
    assert_eq!(told(), unshown(true));
    // As after a rewind to before it, which Codex can do.
    s.f.sql("UPDATE chat_forks SET through=through-2", []);
    assert_eq!(told(), unshown(false));
    Ok(())
}

#[test]
fn a_side_question_after_a_summary_in_the_terminal_goes_on_from_it() -> io::Result<()> {
    let s = Session::new()?;
    let chats = &s.f.chats;
    let summary = json!({"subtype":"compact_boundary","logicalParentUuid":id(2)});
    let own = |mark: &str| json!({mark:true,"message":{"content":"from Claude Code"}});
    s.write(&[
        user(1, 0, "one"),
        reply(2, 1, "1"),
        record(3, 0, "system", summary),
        record(4, 3, "user", own("isCompactSummary")),
        record(5, 4, "user", own("isMeta")),
        user(6, 5, "<command-name>/compact</command-name>"),
        user(
            7,
            6,
            "<local-command-stdout>Compacted</local-command-stdout>",
        ),
    ]);
    let chat = s.resume()?;
    assert_eq!(s.prompts(chat)?, ["one", "/compact"]);
    let turn = chats.newest_reply(chat)?.unwrap();
    let (side, _) = chats.fork_asking(chat, turn, Some("Why?".into()))?;
    assert_eq!(s.end(side)?, Some((SESSION.into(), id(5))));
    assert_eq!(chats.claude_resume(side, None)?.len(), 5);
    Ok(())
}

#[test]
fn a_session_no_chat_can_go_on_with_leaves_none() -> io::Result<()> {
    let s = Session::new()?;
    let count = || s.f.count("SELECT count(*) FROM chats");
    let before = count();
    let here = s.f.root.path();
    let refused = |made: io::Result<Uuid>, why: &str| {
        let said = made.unwrap_err().to_string();
        assert!(said.contains(why), "{said}");
        assert_eq!(count(), before);
    };
    refused(s.resume(), "Claude no longer has a file of this session.");
    s.write(&[
        json!({"type":"file-history-snapshot"}),
        user(1, 0, "<local-command-caveat>"),
    ]);
    refused(s.resume(), "Nothing was said in this session yet.");
    s.write(&[user(1, 0, "one")]);
    refused(
        s.resume_as(Provider::Claude, &here.join("gone"), "ask"),
        "original folder is unavailable",
    );
    refused(
        s.resume_as(Provider::Gemini, here, "ask"),
        "Only sessions of Claude and Codex",
    );
    refused(
        s.resume_as(Provider::Claude, here, "anything"),
        "Choose one of the agent's permission modes",
    );
    // What the agent changes meanwhile is not half in the chat.
    s.f.chats
        .db
        .execute_batch("CREATE TRIGGER full BEFORE INSERT ON chat_rewinds BEGIN SELECT RAISE(ABORT,'full'); END;")
        .unwrap();
    refused(s.resume(), "full");
    assert_eq!(s.f.count("SELECT count(*) FROM turns"), 0);
    Ok(())
}
