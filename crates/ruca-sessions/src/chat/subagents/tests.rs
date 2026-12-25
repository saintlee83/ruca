use super::super::{Store, Uuid};
use super::*;
use rusqlite::params;
use serde_json::json;
use std::io;

/// Claude's frames, as `--output-format stream-json` prints them.
fn call(parent: Option<&str>, id: &str, name: &str, input: Value) -> Value {
    json!({"type": "assistant", "parent_tool_use_id": parent, "message": {"role": "assistant",
        "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
}

fn result(parent: Option<&str>, id: &str, words: &str, error: bool, said: Value) -> Value {
    json!({"type": "user", "parent_tool_use_id": parent, "tool_use_result": said,
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id,
            "is_error": error, "content": [{"type": "text", "text": words}]}]}})
}

fn spawn(parent: Option<&str>, id: &str, what: &str) -> Value {
    let input = json!({"description": what, "prompt": format!("Do: {what}"),
        "subagent_type": "general-purpose"});
    call(parent, id, "Agent", input)
}

fn read(parent: Option<&str>, id: &str) -> Value {
    call(
        parent,
        id,
        "Read",
        json!({"file_path": format!("/w/{id}.rs")}),
    )
}

fn notified(id: &str, status: &str, summary: &str) -> Value {
    json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "tool_use_id": id,
        "status": status, "summary": summary, "usage": {"tool_uses": 4}})
}

fn told(provider: Provider, events: &[Value]) -> Vec<Step> {
    let mut steps = vec![];
    for event in events {
        steps::observe(&mut steps, provider, event, 0);
    }
    steps
}

fn agent(step: &Step) -> &Subagent {
    step.agent.as_ref().unwrap()
}

fn targets(steps: &[Step]) -> Vec<&str> {
    steps.iter().map(|step| step.target.as_str()).collect()
}

#[test]
fn interleaved_subagents_each_keep_their_own_steps() {
    let steps = told(
        Provider::Claude,
        &[
            spawn(None, "a", "First"),
            spawn(None, "b", "Second"),
            read(Some("b"), "b1"),
            read(Some("a"), "a1"),
            read(None, "m1"),
            result(Some("b"), "b1", "text of b1", false, Value::Null),
            read(Some("b"), "b2"),
            // A child of a call that was not kept is nobody's, least of all the main thread's.
            read(Some("lost"), "l1"),
            result(
                None,
                "b",
                "[Subagent hand-back] framed",
                false,
                json!({"status": "completed", "totalToolUseCount": 2,
                    "content": [{"type": "text", "text": "Second is done"}]}),
            ),
        ],
    );
    assert_eq!(targets(&steps), ["First", "Second", "m1.rs"]);
    let (a, b) = (agent(&steps[0]), agent(&steps[1]));
    assert_eq!(targets(&a.steps), ["a1.rs"]);
    assert_eq!(targets(&b.steps), ["b1.rs", "b2.rs"]);
    assert_eq!(b.steps[0].output.as_deref(), Some("text of b1"));
    assert_eq!((a.state, a.calls), (State::Working, Some(1)));
    assert_eq!((b.state, b.calls), (State::Completed, Some(2)));
    assert_eq!(b.answer.text, "Second is done");
    assert_eq!(
        (b.role.as_str(), b.prompt.text.as_str()),
        ("general-purpose", "Do: Second")
    );
    // The answer is told once, on the subagent.
    assert_eq!(steps[1].output, None);
}

#[test]
fn what_a_subagent_says_stands_between_its_steps_and_its_answer_is_told_once() {
    let say = |parent: Option<&str>, text: &str| {
        json!({"type": "assistant", "parent_tool_use_id": parent, "message": {"role": "assistant",
            "content": [{"type": "text", "text": text}]}})
    };
    // The forwarded prompt is a message of the user's, and kept already.
    let asked = json!({"type": "user", "parent_tool_use_id": "a", "message": {"role": "user",
        "content": [{"type": "text", "text": "Do: Look"}]}});
    let long = "é".repeat(5000);
    let steps = told(
        Provider::Claude,
        &[
            say(None, "I will ask"),
            spawn(None, "a", "Look"),
            asked,
            say(Some("a"), " Reading first. "),
            say(Some("a"), "  "),
            read(Some("a"), "a1"),
            say(Some("a"), &long),
            result(None, "a", &long, false, Value::Null),
            spawn(None, "b", "Go on"),
            say(Some("b"), "Not the reply"),
            result(None, "b", "The reply", false, Value::Null),
        ],
    );
    assert_eq!(targets(&steps), ["Look", "Go on"]);
    let seen = |step: &Step| {
        let steps = agent(step).steps.iter();
        let seen = steps.map(|step| (step.action.clone(), step.detail.clone()));
        seen.collect::<Vec<_>>()
    };
    let said = |text: &str| (steps::MESSAGE.to_owned(), Some(text.to_owned()));
    assert_eq!(
        seen(&steps[0]),
        [said("Reading first."), ("Read".to_owned(), None)]
    );
    assert_eq!(agent(&steps[0]).answer.text, long);
    // A message is no tool call.
    assert_eq!(agent(&steps[0]).calls, Some(1));
    assert_eq!(seen(&steps[1]), [said("Not the reply")]);
}

#[test]
fn a_nested_subagent_stands_under_its_parent() {
    let steps = told(
        Provider::Claude,
        &[
            spawn(None, "a", "Outer"),
            spawn(Some("a"), "n", "Inner"),
            read(Some("n"), "n1"),
            result(
                Some("a"),
                "n",
                "[Subagent hand-back] x\n  Inner said\n    this",
                false,
                Value::Null,
            ),
            read(Some("a"), "a1"),
        ],
    );
    assert_eq!(targets(&steps), ["Outer"]);
    let outer = agent(&steps[0]);
    assert_eq!(targets(&outer.steps), ["Inner", "a1.rs"]);
    let inner = agent(&outer.steps[0]);
    assert_eq!(targets(&inner.steps), ["n1.rs"]);
    assert_eq!(
        (inner.state, inner.answer.text.as_str()),
        (State::Completed, "Inner said\n  this")
    );
    assert_eq!(outer.state, State::Working);
}

#[test]
fn a_subagent_fails_is_stopped_or_ends_in_the_background() {
    let launched = json!({"status": "async_launched", "agentId": "a1"});
    let steps = told(
        Provider::Claude,
        &[
            spawn(None, "f", "Fails"),
            result(None, "f", "API Error", true, json!("Error: API Error")),
            spawn(None, "s", "Stopped"),
            notified("s", "stopped", "Stopped"),
            result(None, "s", "Interrupted", true, Value::Null),
            spawn(None, "b", "Background"),
            result(
                None,
                "b",
                "Async agent launched successfully.",
                false,
                launched,
            ),
            spawn(None, "w", "Still going"),
            result(
                None,
                "w",
                "Async agent launched successfully.",
                false,
                Value::Null,
            ),
            notified("b", "completed", "All good"),
            // A command in the background ends with the same event.
            call(None, "c", "Bash", json!({"command": "sleep 1"})),
            notified("c", "completed", "sleep"),
        ],
    );
    let seen: Vec<_> = steps[..4]
        .iter()
        .map(|step| (agent(step).state, agent(step).answer.text.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            (State::Failed, "API Error"),
            (State::Stopped, ""),
            (State::Completed, "All good"),
            (State::Working, ""),
        ]
    );
    assert_eq!(agent(&steps[2]).calls, Some(4));
    assert!(steps[4].agent.is_none());
}

#[test]
fn a_skill_that_runs_as_a_subagent_is_one() {
    let mut child = read(Some("k"), "k1");
    child["task_description"] = "Review the diff".into();
    child["subagent_type"] = "Explore".into();
    let steps = told(
        Provider::Claude,
        &[call(None, "k", "Skill", json!({"skill": "review"})), child],
    );
    assert_eq!(steps.len(), 1);
    let agent = agent(&steps[0]);
    assert_eq!(
        (agent.name.as_str(), agent.role.as_str()),
        ("Review the diff", "Explore")
    );
    assert_eq!(targets(&agent.steps), ["k1.rs"]);
}

#[test]
fn a_busy_subagent_leaves_the_turn_its_steps_and_says_what_was_left_out() {
    let mut events = vec![];
    let ids: Vec<_> = (0..6).map(|n| format!("agent{n}")).collect();
    for id in &ids {
        events.push(spawn(None, id, id));
        events.extend((0..LIMIT + 50).map(|n| read(Some(id), &format!("{id}-{n}"))));
    }
    events.push(read(None, "main"));
    let long = "é".repeat(TEXT_LIMIT + 1);
    events.push(result(None, "agent0", &long, false, Value::Null));
    let mut steps = told(Provider::Claude, &events);
    assert_eq!(steps.len(), 7);
    let first = agent(&steps[0]);
    assert_eq!(
        (first.steps.len(), first.omitted, first.calls),
        (LIMIT, true, Some(LIMIT + 50))
    );
    assert_eq!(
        (first.answer.text.chars().count(), first.answer.cut),
        (TEXT_LIMIT, true)
    );
    let mut held = 0;
    all(&mut steps, &mut |agent| held += agent.steps.len());
    assert_eq!(held, TURN_LIMIT);
    let last = agent(&steps[5]);
    assert_eq!((last.steps.len(), last.omitted), (0, true));
}

#[test]
fn deeply_nested_subagents_can_still_be_read_back() {
    let mut events = vec![spawn(None, "0", "0")];
    for n in 1..60 {
        events.push(spawn(
            Some(&(n - 1).to_string()),
            &n.to_string(),
            &n.to_string(),
        ));
    }
    let steps = told(Provider::Claude, &events);
    let saved = serde_json::to_string(&steps).unwrap();
    assert_eq!(serde_json::from_str::<Vec<Step>>(&saved).unwrap(), steps);
    let (mut step, mut depth) = (&steps[0], 1);
    while let Some(next) = agent(step).steps.first().filter(|s| s.agent.is_some()) {
        (step, depth) = (next, depth + 1);
    }
    assert_eq!((depth, agent(step).omitted), (DEPTH, true));
}

#[test]
fn a_call_told_again_keeps_what_its_subagent_did() {
    let steps = told(
        Provider::Claude,
        &[
            spawn(None, "a", "Task"),
            read(Some("a"), "a1"),
            spawn(None, "a", "Task"),
        ],
    );
    assert_eq!((steps.len(), agent(&steps[0]).steps.len()), (1, 1));
}

#[test]
fn codex_names_its_subagents_and_how_they_stand() {
    let item = |event: &str, id: &str, tool: &str, rest: Value| {
        let mut item = json!({"id": id, "type": "collab_tool_call", "tool": tool,
            "sender_thread_id": "main", "receiver_thread_ids": [], "prompt": null,
            "agents_states": {}, "status": "in_progress"});
        let rest = rest.as_object().unwrap().clone();
        item.as_object_mut().unwrap().extend(rest);
        json!({"type": event, "item": item})
    };
    let begin =
        |id: &str, prompt: &str| item("item.started", id, "spawn_agent", json!({"prompt": prompt}));
    let begun = |id: &str, thread: &str, prompt: &str| {
        item(
            "item.completed",
            id,
            "spawn_agent",
            json!({"prompt": prompt, "status": "completed",
            "receiver_thread_ids": [thread], "agents_states": {thread: {"status": "running"}}}),
        )
    };
    let steps = told(
        Provider::Codex,
        &[
            begin("item_1", "Count files\nin src"),
            begin("item_2", "Read docs"),
            begun("item_2", "t2", "Read docs"),
            begun("item_1", "t1", "Count files\nin src"),
            begin("item_3", "Too many"),
            item(
                "item.completed",
                "item_3",
                "spawn_agent",
                json!({"status": "failed"}),
            ),
            item(
                "item.completed",
                "item_4",
                "wait",
                json!({"agents_states": {
                "t1": {"status": "completed", "message": "12 files"},
                "t2": {"status": "errored", "message": "no docs"}}}),
            ),
            item(
                "item.completed",
                "item_5",
                "close_agent",
                json!({"agents_states": {"t1": {"status": "shutdown"}}}),
            ),
        ],
    );
    let seen: Vec<_> = steps
        .iter()
        .map(|step| {
            let agent = agent(step);
            (
                agent.name.as_str(),
                agent.state,
                agent.answer.text.as_str(),
                agent.calls,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("Count files", State::Completed, "12 files", None),
            ("Read docs", State::Failed, "no docs", None),
            ("Too many", State::Failed, "", None),
        ]
    );
    assert_eq!(agent(&steps[0]).prompt.text, "Count files\nin src");
}

#[test]
fn opencode_tells_of_a_task_once_it_ended() {
    let task = |id: &str, state: Value| {
        json!({"type": "tool_use", "part": {"type": "tool", "tool": "task", "callID": id,
            "state": state}})
    };
    let input = json!({"description": "Look", "prompt": "Look around", "subagent_type": "explore"});
    let steps = told(
        Provider::OpenCode,
        &[
            task(
                "1",
                json!({"status": "completed", "input": input,
                "output": "task_id: ses_1\n\n<task_result>\nFound it\n</task_result>"}),
            ),
            task(
                "2",
                json!({"status": "error", "input": input, "error": "Denied"}),
            ),
            json!({"type": "tool_use", "part": {"type": "tool", "tool": "bash", "callID": "3",
                "state": {"status": "completed", "input": {}, "output": ""}}}),
        ],
    );
    // Another tool has a line of its own.
    assert_eq!((steps.len(), steps[2].action.as_str()), (3, "Ran"));
    let (done, failed) = (agent(&steps[0]), agent(&steps[1]));
    assert_eq!(
        (done.state, done.answer.text.as_str()),
        (State::Completed, "Found it")
    );
    assert_eq!(
        (failed.state, failed.answer.text.as_str()),
        (State::Failed, "Denied")
    );
    assert_eq!((done.name.as_str(), done.calls), ("Look", None));
}

#[test]
fn opencode_2_tells_of_a_subagent_and_one_in_the_background() {
    let call = |id: &str, status: &str, output: &str| {
        json!({"type": "tool_use", "part": {"type": "tool", "tool": "subagent", "id": id,
            "state": {"status": "completed", "output": output,
                "input": {"agent": "explore", "description": "Look", "prompt": "Look around"},
                "metadata": {"metadata": {"sessionID": "ses_2", "status": status}},
                "time": {"start": 1000, "end": 4000}}}})
    };
    let reply = "<subagent sessionID=\"ses_2\" state=\"completed\">\nFound > it\n</subagent>";
    let steps = told(
        Provider::OpenCode,
        &[
            call("1", "completed", reply),
            call("2", "running", "The subagent is working in the background"),
        ],
    );
    let (done, away) = (agent(&steps[0]), agent(&steps[1]));
    assert_eq!(
        (done.state, done.answer.text.as_str(), done.role.as_str()),
        (State::Completed, "Found > it", "explore")
    );
    assert_eq!(
        (steps[0].started_ms, steps[0].ended_ms),
        (Some(1000), Some(4000))
    );
    // Its result never comes, so it neither ended nor has one.
    assert_eq!(
        (away.state, away.answer.text.as_str()),
        (State::Working, "")
    );
    assert_eq!((steps[1].started_ms, steps[1].ended_ms), (Some(1000), None));
}

#[test]
fn a_subagent_lasts_until_it_ended_and_says_what_it_used() {
    let mut steps = vec![];
    let mut read = |now: u64, event: Value| {
        steps::observe(&mut steps, Provider::Claude, &event, now);
        steps.clone()
    };
    read(100, spawn(None, "a", "Waits"));
    read(150, spawn(None, "b", "Runs"));
    let launched = json!({"status": "async_launched"});
    let answered = result(None, "a", "Async agent launched", false, launched);
    // Its call is answered at once, and it works on.
    assert_eq!(read(200, answered)[0].ended_ms, None);
    let mut end = notified("a", "completed", "Done");
    end["usage"]["total_tokens"] = json!(41_200);
    read(900, end);
    let said = json!({"status": "completed", "totalToolUseCount": 1, "totalTokens": 12_345,
        "content": [{"type": "text", "text": "Fine"}]});
    let steps = read(950, result(None, "b", "", false, said));
    let seen: Vec<_> = steps
        .iter()
        .map(|step| (step.started_ms, step.ended_ms, agent(step).tokens))
        .collect();
    assert_eq!(
        seen,
        [
            (Some(100), Some(900), Some(41_200)),
            (Some(150), Some(950), Some(12_345))
        ]
    );
}

#[test]
fn a_turn_that_is_over_leaves_no_subagent_working_and_an_old_one_reads_as_before() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let events = [spawn(None, "a", "Outer"), spawn(Some("a"), "n", "Inner")];
    let new = serde_json::to_string(&told(Provider::Claude, &events))?;
    let old = r#"[{"action":"Started agent","target":"Look","id":"t","output":"ok"}]"#;
    for (state, steps) in [
        ("interrupted", new.as_str()),
        ("completed", &new),
        ("completed", old),
    ] {
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,state,prompt,steps,created) VALUES(?,?,?,'go',?,1)",
                params![id.to_string(), Uuid::new_v4().to_string(), state, steps],
            )
            .unwrap();
    }
    let turns = chats.history(id, None, 10)?;
    for (turn, state) in turns.iter().zip([State::Stopped, State::Unknown]) {
        let outer = agent(&turn.steps[0]);
        assert_eq!((outer.state, agent(&outer.steps[0]).state), (state, state));
    }
    let step = &turns[2].steps[0];
    assert!(step.agent.is_none());
    assert_eq!(
        (step.target.as_str(), step.output.as_deref()),
        ("Look", Some("ok"))
    );
    // A turn at work keeps its own.
    let mut working = told(Provider::Claude, &events);
    ended(&mut working, "running");
    assert_eq!(agent(&working[0]).state, State::Working);
    Ok(())
}

#[test]
fn a_stop_that_comes_too_late_is_dropped() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let session = Uuid::new_v4();
    let begun = json!({"type": "system", "subtype": "task_started", "task_id": "t1",
        "tool_use_id": "a"});
    let mut events = vec![spawn(None, "a", "Look"), begun];
    let working = serde_json::to_string(&told(Provider::Claude, &events))?;
    events.push(notified("a", "completed", "Seen"));
    let ended = serde_json::to_string(&told(Provider::Claude, &events))?;
    let key = session.to_string();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created,steps) VALUES(?,?,'','running',1,?)",
            params![chat.to_string(), key, working],
        )
        .unwrap();
    // The input is not open yet.
    assert!(!chats.stop_subagent(chat, session, "a")?);
    chats.open_steers(session, false)?;
    let asked = || Ok::<_, io::Error>(chats.subagent_stops(chat)?.map(|s| s.asked.len()));
    assert!(chats.stop_subagent(chat, session, "a")?);
    let turn = |set: &str, value: &str| {
        let sql = format!("UPDATE turns SET {set}=? WHERE session=?");
        chats.db.execute(&sql, params![value, key]).unwrap();
    };
    turn("steps", &ended);
    assert!(chats.take_subagent_stop(session)?.is_none());
    assert_eq!(asked()?, Some(0));
    assert!(!chats.stop_subagent(chat, session, "a")?);
    turn("steps", &working);
    assert!(chats.stop_subagent(chat, session, "a")?);
    let (_, task) = chats.take_subagent_stop(session)?.unwrap();
    assert_eq!(task, "t1");
    // Written once.
    assert!(chats.take_subagent_stop(session)?.is_none());
    assert!(!chats.stop_subagent(chat, session, "a")?);
    turn("state", "stopped");
    assert_eq!(asked()?, None);
    let left = "SELECT count(*) FROM chat_subagent_stops";
    let left: u64 = chats.db.query_row(left, [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    Ok(())
}

#[test]
fn a_command_in_the_background_ends_when_claude_says_so() {
    let bash = |id: &str| call(None, id, "Bash", json!({"command": format!("serve {id}")}));
    let begun = |id: &str, behind: bool| {
        json!({"type": "system", "subtype": "task_started", "task_id": format!("t-{id}"),
            "tool_use_id": id, "task_type": "local_bash", "is_backgrounded": behind})
    };
    let answered = |id: &str, task: Value| {
        result(
            None,
            id,
            "Running",
            false,
            json!({"backgroundTaskId": task}),
        )
    };
    let mut events = vec![
        bash("web"),
        begun("web", true),
        answered("web", json!("t-web")),
        // Claude waited for this one before it moved it, and for the last to its end.
        bash("db"),
        begun("db", false),
        answered("db", json!("t-db")),
        bash("ls"),
        begun("ls", false),
        answered("ls", Value::Null),
    ];
    let steps = told(Provider::Claude, &events);
    let tasks: Vec<_> = steps.iter().map(Step::task).collect();
    assert_eq!(tasks, [Some("t-web"), Some("t-db"), None]);
    let ends: Vec<_> = steps.iter().map(|step| step.ended_ms.is_some()).collect();
    assert_eq!(ends, [false, false, true]);
    // Saved, a step from before reads as one that ended.
    let saved = serde_json::to_string(&steps).unwrap();
    assert_eq!(saved.matches("background").count(), 2);
    let mut read: Vec<Step> = serde_json::from_str(&saved).unwrap();
    assert_eq!(read, steps);
    ended(&mut read, "completed");
    let state = |step: &Step| step.background.as_ref().map(|command| command.state);
    assert_eq!(state(&read[0]), Some(State::Unknown));

    events.push(notified("web", "stopped", "Run the server"));
    let failed = "Background command \"exit code 7\" failed with exit code 3";
    events.push(notified("db", "failed", failed));
    let steps = told(Provider::Claude, &events);
    assert_eq!(state(&steps[0]), Some(State::Stopped));
    assert_eq!(state(&steps[1]), Some(State::Failed));
    assert_eq!((steps[0].failed, steps[0].exit), (false, None));
    assert_eq!((steps[1].failed, steps[1].exit), (true, Some(3)));
    assert!(
        steps
            .iter()
            .all(|step| step.task().is_none() && step.ended_ms.is_some())
    );
    assert_eq!(
        exit("Background command \"x\" completed (exit code 0)"),
        Some(0)
    );
}

/// The frames of Claude 2.1.358.
#[test]
fn a_workflow_is_background_work_with_its_error() {
    let begun = |id: &str| {
        json!({"type": "system", "subtype": "task_started", "task_id": format!("w-{id}"),
            "tool_use_id": id, "description": "Check everything", "task_type": "local_workflow",
            "workflow_name": "check-all", "prompt": "export const meta={}"})
    };
    let started = |id: &str| {
        result(
            None,
            id,
            "Workflow launched in background. Task ID: w",
            false,
            json!({"status": "async_launched", "taskId": format!("w-{id}"),
                "taskType": "local_workflow"}),
        )
    };
    let run = |id: &str| {
        call(
            None,
            id,
            "Workflow",
            json!({"script": "export const meta={}"}),
        )
    };
    let mut events = vec![
        run("a"),
        begun("a"),
        started("a"),
        run("b"),
        begun("b"),
        started("b"),
    ];
    let steps = told(Provider::Claude, &events);
    assert_eq!(targets(&steps), ["Check everything"; 2]);
    assert_eq!((steps[0].task(), steps[0].ended_ms), (Some("w-a"), None));
    let error = "Dynamic workflow \"Check everything\" failed: Error: Nothing to check\n    at x";
    events.push(notified("a", "failed", error));
    events.push(notified("b", "stopped", "Check everything"));
    let steps = told(Provider::Claude, &events);
    let end = |step: &Step| {
        let work = step.background.clone().unwrap();
        (work.state, work.why, step.failed)
    };
    let why = Some("Error: Nothing to check".to_owned());
    assert_eq!(end(&steps[0]), (State::Failed, why, true));
    assert_eq!(end(&steps[1]), (State::Stopped, None, false));
    let listed = json!({"tasks": [{"task_id": "w-a", "task_type": "local_workflow"},
        {"task_id": "x", "task_type": "remote"}]});
    assert_eq!(stops::behind(&listed), ["w-a"]);
}

#[test]
fn a_session_a_later_call_goes_on_with_belongs_to_that_call() {
    let task = |id: &str, status: &str| {
        json!({"type": "tool_use", "part": {"type": "tool", "tool": "task", "callID": id, "state": {
            "status": status, "output": "Seen", "input": {"description": id, "prompt": "Look"},
            "metadata": {"sessionId": "ses_1"}}}})
    };
    let said = |id: &str, text: &str| {
        let part = json!({"id": id, "text": text});
        super::told("ses_1", json!({"type": "text", "part": part}))
    };
    let steps = told(
        Provider::OpenCode,
        &[
            task("one", "running"),
            said("p1", "First"),
            task("one", "completed"),
            // A late one, told again, and its reply after its end.
            said("p1", "First"),
            said("p2", "Seen"),
            task("two", "running"),
            said("p3", "Second"),
        ],
    );
    let words = |step: &Step| -> Vec<_> {
        let said = agent(step).steps.iter();
        said.map(|step| step.detail.clone().unwrap()).collect()
    };
    assert_eq!(words(&steps[0]), ["First"]);
    assert_eq!(words(&steps[1]), ["Second"]);
    let states = [agent(&steps[0]).state, agent(&steps[1]).state];
    assert_eq!(states, [State::Completed, State::Working]);
    assert_eq!(agent(&steps[1]).calls, Some(0));
}

#[test]
fn a_session_named_after_the_call_was_told_belongs_to_that_call() {
    let task = |status: &str, metadata: Value| {
        json!({"type": "tool_use", "part": {"type": "tool", "tool": "task", "callID": "one", "state": {
            "status": status, "output": "Seen", "input": {"description": "one", "prompt": "Look"},
            "metadata": metadata}}})
    };
    let part = json!({"id": "p1", "text": "First"});
    let said = super::told("ses_1", json!({"type": "text", "part": part}));
    let named = json!({"sessionId": "ses_1"});
    let read = |events: &[Value]| {
        let (mut reader, mut steps) = (Reader::default(), vec![]);
        for event in events {
            reader.observe(&mut steps, Provider::OpenCode, event, 1);
        }
        steps
    };
    let mut events = vec![
        task("running", json!({})),
        said,
        task("running", named.clone()),
    ];
    let steps = read(&events);
    assert_eq!(agent(&steps[0]).thread.as_deref(), Some("ses_1"));
    assert_eq!(agent(&steps[0]).steps[0].detail.as_deref(), Some("First"));
    // It may even be named only when the call is done.
    events[2] = task("completed", named);
    let steps = read(&events);
    assert_eq!(agent(&steps[0]).thread.as_deref(), Some("ses_1"));
    assert_eq!(agent(&steps[0]).state, State::Completed);
}

#[test]
fn early_events_of_unknown_subagents_do_not_pile_up() {
    let mut reader = Reader::default();
    let mut steps = vec![];
    for id in 0..2 * EARLY {
        let event = began(&format!("t{id}"));
        assert!(!reader.observe(&mut steps, Provider::Codex, &event, 1));
    }
    assert_eq!(reader.0.len(), EARLY);
    assert!(steps.is_empty());
}
