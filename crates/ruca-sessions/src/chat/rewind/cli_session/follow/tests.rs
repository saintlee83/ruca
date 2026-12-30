use super::*;
use crate::chat::subagents::State;

fn id(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

/// A record of Claude's that comes after another one.
fn record(n: u64, before: u64, kind: &str, more: Value) -> Value {
    let mut record = json!({"type":kind,"uuid":id(n),"parentUuid":(before > 0).then(|| id(before)),
        "timestamp":format!("2026-12-26T00:{:02}:{:02}.000Z", n / 60, n % 60)});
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

fn reply(n: u64, before: u64, content: Value, stop: Value) -> Value {
    let message = json!({"message":{"content":content,"stop_reason":stop}});
    record(n, before, "assistant", message)
}

fn said(text: &str) -> Value {
    json!([{"type":"text","text":text}])
}

fn of(agent: Provider, records: &[Value]) -> CliTurns {
    let mut turns = CliTurns::new(agent);
    for record in records {
        turns.line(record.to_string().as_bytes());
    }
    turns
}

fn prompts(turns: &CliTurns) -> Vec<String> {
    let shown = turns.turns(false).into_iter();
    shown.map(|turn| turn.prompt).collect()
}

#[test]
fn a_turn_of_claude_has_its_steps_and_goes_on_until_claude_is_done() {
    let call = |id: &str, name: &str, input: Value| json!([{"type":"tool_use","id":id,"name":name,"input":input}]);
    let result = |id: &str, content: Value| json!([{"type":"tool_result","tool_use_id":id,"content":content}]);
    let mut edited = user(6, 5, result("t2", "The file was updated.".into()));
    edited["toolUseResult"] = json!({"structuredPatch":[
        {"oldStart":7,"oldLines":1,"newStart":7,"newLines":1,"lines":["-old","+new"]}]});
    let mut side = reply(7, 6, said("a subagent's words"), Value::Null);
    side["isSidechain"] = true.into();
    let picture = json!([{"type":"image","source":{"type":"base64","data":"AAAA"}}]);
    let mut all = vec![
        user(1, 0, "Fix it"),
        reply(2, 1, said("I look."), Value::Null),
        reply(
            3,
            2,
            call("t1", "Bash", json!({"command":"cargo test"})),
            "tool_use".into(),
        ),
        user(4, 3, result("t1", "ok".into())),
        reply(
            5,
            4,
            call(
                "t2",
                "Edit",
                json!({"file_path":"/w/a.rs","old_string":"old","new_string":"new"}),
            ),
            "tool_use".into(),
        ),
        edited,
        side,
        reply(
            8,
            6,
            call("t3", "Read", json!({"file_path":"/w/a.png"})),
            "tool_use".into(),
        ),
        user(9, 8, result("t3", picture)),
        record(
            10,
            9,
            "attachment",
            json!({"attachment":{"type":"queued_command",
            "commandMode":"prompt","prompt":"And the docs"}}),
        ),
    ];
    let turns = of(Provider::Claude, &all);
    let turn = turns.turns(true).pop().unwrap();
    assert_eq!((&*turn.state, turn.finished_ms), ("running", None));
    assert_eq!((&*turn.prompt, &*turn.answer), ("Fix it", "I look."));
    let steps: Vec<_> = turn
        .steps
        .iter()
        .map(|s| (&*s.action, &*s.target))
        .collect();
    assert_eq!(
        steps,
        [
            ("Ran", "cargo test"),
            ("Edited", "a.rs"),
            ("Read", "a.png"),
            (steps::STEERED, "And the docs")
        ]
    );
    // All of them after its words.
    let after = "I look.".len();
    assert!(turn.steps.iter().all(|step| step.after() == Some(after)));
    assert_eq!(turn.steps[0].output.as_deref(), Some("ok"));
    let took = turn.steps[0].ended_ms.unwrap() - turn.steps[0].started_ms.unwrap();
    assert_eq!(took, 1000);
    let edit = turn.steps[1].edit.as_ref().unwrap();
    assert!(
        edit.landed && edit.patch.starts_with("@@ -7,1 +7,1 @@"),
        "{edit:?}"
    );
    assert_eq!(turn.steps[2].withheld.as_deref(), Some(PICTURE));
    assert!(
        turn.steps
            .iter()
            .all(|s| s.gave.is_empty() && s.all.is_none())
    );
    // The agent is not at work: nothing is said about how it ended.
    assert_eq!(turns.turns(false)[0].state, "completed");

    // It works on what is not written yet, not on what it is done with.
    all.push(reply(11, 10, said("**Done.**"), "end_turn".into()));
    let mut turns = of(Provider::Claude, &all);
    let turn = turns.turns(true).pop().unwrap();
    assert_eq!(
        (&*turn.state, turn.finished_ms.is_some()),
        ("completed", true)
    );
    assert_eq!(turn.answer, "I look.\n\n**Done.**");

    turns.record(user(12, 11, "More"));
    turns.record(user(13, 12, "[Request interrupted by user]"));
    assert_eq!(turns.turns(true)[1].state, "interrupted");
    turns.record(user(14, 13, "Again"));
    let mut failed = reply(15, 14, said("API Error: 529"), Value::Null);
    failed["isApiErrorMessage"] = true.into();
    turns.record(failed);
    let last = turns.turns(true).pop().unwrap();
    assert_eq!(
        (&*last.state, last.error.as_deref()),
        ("failed", Some("API Error: 529"))
    );
    assert_eq!(last.answer, "");
    // The same turn keeps its number and ID.
    let again = of(Provider::Claude, &all).turns(false);
    let first = &turns.turns(false)[0];
    assert_eq!(first.number, again[0].number);
    assert_ne!(first.session, again[0].session, "two views never share one");
    assert_eq!(first.session, turns.turns(true)[0].session);
}

#[test]
fn what_was_taken_back_in_claude_is_gone_and_a_summary_takes_nothing_back() {
    let done = |n, before| reply(n, before, said("ok"), "end_turn".into());
    let mut all = vec![
        user(1, 0, "one"),
        done(2, 1),
        user(3, 2, "taken back"),
        done(4, 3),
        user(5, 4, "taken back too"),
        user(6, 2, "two"),
        done(7, 6),
        // Only the program answers to it, and it stands between.
        user(8, 7, "<command-name>/model</command-name>"),
        user(9, 8, "taken back at once"),
        user(10, 8, "three"),
        done(11, 10),
    ];
    let shown = |all: &[Value]| prompts(&of(Provider::Claude, all));
    assert_eq!(shown(&all), ["one", "two", "three"]);
    all.push(record(
        12,
        0,
        "system",
        json!({"subtype":"compact_boundary",
        "logicalParentUuid":id(11),"compactMetadata":{"preTokens":152_000}}),
    ));
    let mut summary = user(13, 12, "This session is being continued");
    summary["isCompactSummary"] = true.into();
    all.extend([summary, user(14, 13, "four"), done(15, 14)]);
    let turns = of(Provider::Claude, &all);
    assert_eq!(prompts(&turns), ["one", "two", "three", "four"]);
    let compacted = &turns.turns(false)[2].steps[0];
    assert_eq!(compacted.action, steps::COMPACTED);
    assert_eq!(compacted.target, "from 152k tokens");
    // Back to before the first message, and to a place that was not read.
    all.push(user(16, 0, "anew"));
    assert_eq!(shown(&all), ["anew"]);
    all.push(user(17, 999, "on"));
    assert_eq!(shown(&all), ["anew", "on"]);
}

#[test]
fn a_subagent_in_the_background_ends_when_claude_is_told_so() {
    let task = json!([{"type":"tool_use","id":"t1","name":"Agent",
        "input":{"description":"Look around","prompt":"Look","run_in_background":true}}]);
    let started =
        json!([{"type":"tool_result","tool_use_id":"t1","content":"Async agent launched"}]);
    let mut turns = of(
        Provider::Claude,
        &[
            user(1, 0, "Go"),
            reply(2, 1, task, "tool_use".into()),
            user(3, 2, started),
            reply(4, 3, said("It looks."), "end_turn".into()),
        ],
    );
    let state = |turns: &CliTurns, working| {
        let agent = turns.turns(working)[0].steps[0].agent.clone().unwrap();
        (agent.state, agent.answer.text)
    };
    assert_eq!(state(&turns, true), (State::Working, String::new()));
    assert_eq!(state(&turns, false).0, State::Unknown);
    let mut told = user(
        5,
        4,
        "<task-notification>\n<tool-use-id>t1</tool-use-id>\n<status>completed</status>\n\
         <summary>Agent completed</summary>\n<result>All is **well**.</result>\n</task-notification>",
    );
    told["origin"] = json!({"kind":"task-notification"});
    turns.record(told);
    assert_eq!(
        state(&turns, false),
        (State::Completed, "All is **well**.".into())
    );
    assert_eq!(prompts(&turns), ["Go"]);
}

#[test]
fn only_the_newest_turns_are_kept_and_the_rest_is_told_of() {
    let mut all = vec![];
    for n in 0..KEPT as u64 {
        all.push(user(2 * n + 1, 2 * n, format!("prompt {n}")));
        all.push(reply(2 * n + 2, 2 * n + 1, said("ok"), "end_turn".into()));
    }
    let mut turns = of(Provider::Claude, &all);
    assert!(!turns.earlier());
    let last = 2 * KEPT as u64;
    turns.record(user(last + 1, last, "one more"));
    assert!(turns.earlier());
    let shown = prompts(&turns);
    assert_eq!((shown.len(), &*shown[0]), (KEPT, "prompt 1"));
    // Back to a turn that is not kept any more: nothing of what is left still stands.
    turns.record(user(last + 2, 2, "back"));
    assert_eq!(prompts(&turns), ["back"]);
    turns.restart();
    assert!(!turns.earlier() && turns.turns(true).is_empty());
}

#[test]
fn a_turn_of_many_long_commands_keeps_the_newest_ones_whole() {
    let script = |n: u64| format!("cat <<EOF {n}\n{}EOF", "a line\n".repeat(1100));
    let mut all = vec![user(1, 0, "Go")];
    for n in 0..100 {
        let call = json!([{"type":"tool_use","id":format!("t{n}"),"name":"Bash",
            "input":{"command":script(n)}}]);
        all.push(reply(n + 2, n + 1, call, "tool_use".into()));
    }
    let steps = of(Provider::Claude, &all).turns(false).remove(0).steps;
    assert_eq!(steps[99].told(), (&*script(99), false));
    let (start, cut) = steps[0].told();
    assert!(cut && start.len() < 2000 && script(0).starts_with(start));
}

#[test]
fn a_session_of_copilot_has_its_steps_without_those_of_its_subagents() {
    let event = |kind: &str, data: Value| json!({"type":kind,"data":data});
    let mut inside = event("assistant.message", json!({"content":"inside"}));
    inside["agentId"] = "a".into();
    let turns = of(
        Provider::Copilot,
        &[
            event("session.start", json!({"sessionId":id(1)})),
            event("user.message", json!({"content":"Ship it"})),
            event(
                "user.message",
                json!({"content":"Do this","source":"agent-1"}),
            ),
            event(
                "assistant.message",
                json!({"content":"I look.","toolRequests":[
                {"toolCallId":"c1","name":"view","arguments":"{\"path\":\"/w/a.rs\"}"},
                {"toolCallId":"c2","name":"bash","arguments":{"command":"make"}}]}),
            ),
            event(
                "tool.execution_complete",
                json!({"toolCallId":"c1","success":true,
                "result":{"content":"fn main() {}"}}),
            ),
            event(
                "tool.execution_complete",
                json!({"toolCallId":"c2","success":false,
                "error":{"message":"no make"}}),
            ),
            inside,
            event(
                "assistant.message",
                json!({"content":"inside too","parentToolCallId":"c2"}),
            ),
            event(
                "assistant.message",
                json!({"content":"Shipped.","toolRequests":[]}),
            ),
            event("user.message", json!({"content":"More"})),
            event("abort", json!({"reason":"user initiated"})),
        ],
    )
    .turns(false);
    assert_eq!(turns.len(), 2);
    assert_eq!(
        (&*turns[0].prompt, &*turns[0].answer),
        ("Ship it", "I look.\n\nShipped.")
    );
    let steps = turns[0].steps.iter();
    let steps: Vec<_> = steps
        .map(|s| (&*s.action, &*s.target, s.output.as_deref(), s.failed))
        .collect();
    assert_eq!(
        steps,
        [
            ("Read", "a.rs", Some("fn main() {}"), false),
            ("Ran", "make", Some("no make"), true)
        ]
    );
    assert_eq!(turns[0].steps[0].file(), Some("/w/a.rs"));
    assert_eq!(
        [&*turns[0].state, &*turns[1].state],
        ["completed", "interrupted"]
    );
}

#[test]
fn a_copilot_tool_keeps_its_server_and_the_arguments_from_the_opening_message() {
    let turns = of(
        Provider::Copilot,
        &[
            json!({"type":"user.message","data":{"content":"Find a match"}}),
            json!({"type":"assistant.message","data":{"toolRequests":[
                {"toolCallId":"1","name":"my__tools-find_issues","arguments":{"query":"term"}}
            ]}}),
            json!({"type":"tool.execution_start","data":{"toolCallId":"1","toolName":"my__tools-find_issues",
                "mcpServerName":"My server","mcpConfigServerName":"my__tools","mcpToolName":"find_issues"}}),
            json!({"type":"tool.execution_complete","data":{"toolCallId":"1","success":true,
                "result":{"content":"seen"}}}),
        ],
    ).turns(false);
    assert_eq!(turns[0].steps.len(), 1);
    let step = &turns[0].steps[0];
    assert_eq!(step.mcp(), Some(("my__tools", "find_issues")));
    assert_eq!(step.target, "term");
    assert_eq!(step.output.as_deref(), Some("seen"));
}

#[test]
fn a_session_of_opencode_has_its_steps_and_errors() {
    let message = |role: &str, at: u64, more: Value| {
        let mut message = json!({"role":role,"time":{"created":at}});
        let more = more.as_object().unwrap().clone();
        message.as_object_mut().unwrap().extend(more);
        message
    };
    let text = |text: &str| json!({"type":"text","text":text});
    let tool = json!({"type":"tool","callID":"c1","tool":"bash","state":{"status":"completed",
        "input":{"command":"make"},"output":"built","time":{"start":2000,"end":3000}}});
    let turns = of(
        Provider::OpenCode,
        &[
            message("user", 1000, json!({"content":[text("Ship it")]})),
            message(
                "assistant",
                2000,
                json!({"content":[text("I look."), tool],"finish":"tool-calls"}),
            ),
            message(
                "assistant",
                4000,
                json!({"content":[text("Shipped.")],"finish":"stop"}),
            ),
            message("user", 5000, json!({"content":[text("More")]})),
            message(
                "assistant",
                6000,
                json!({"content":[],
                "error":{"name":"APIError","data":{"message":"overloaded"}}}),
            ),
        ],
    )
    .turns(true);
    assert_eq!(turns[0].answer, "I look.\n\nShipped.");
    let step = &turns[0].steps[0];
    assert_eq!((&*step.action, &*step.target), ("Ran", "make"));
    assert_eq!(
        (step.output.as_deref(), step.started_ms),
        (Some("built"), Some(2000))
    );
    assert_eq!((turns[0].number, turns[0].created_ms), (1000, 1000));
    assert_eq!(turns[1].error.as_deref(), Some("overloaded"));
}

#[test]
fn codex_response_items_fill_an_older_log_until_the_conversation_events_arrive() {
    let item = |role: &str, content: Value| {
        json!({
            "type":"response_item",
            "payload":{"type":"message","role":role,"content":content}
        })
    };
    let event = |payload: Value| json!({"type":"event_msg","payload":payload});
    let mut turns = CliTurns::new(Provider::Codex);
    turns.record(json!({"type":"session_meta","payload":{"source":"cli"}}));
    turns.record(item("developer", json!("internal instructions")));
    turns.record(item(
        "user",
        json!("<environment_context>internal</environment_context>"),
    ));
    assert!(turns.turns(false).is_empty());
    turns.record(event(json!({"type":"task_started","turn_id":"a"})));
    turns.record(item(
        "user",
        json!([{"type":"input_text","text":"# Editor\n## My request for Codex:\n보여 줘"}]),
    ));
    turns.record(item(
        "assistant",
        json!([
            {"type":"output_text","text":"Here it is"},
            {"type":"reasoning","text":"not to show"},
            {"type":"text","thought":true,"text":"not to show"}
        ]),
    ));
    let shown = turns.turns(true);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].prompt, "보여 줘");
    assert_eq!(shown[0].answer, "Here it is");
    assert_eq!(shown[0].state, "running");
    // The event stream is authoritative once available. Mirrored response
    // items should then neither duplicate messages nor resurrect a rollback.
    turns.record(event(json!({"type":"user_message","message":"보여 줘"})));
    turns.record(event(
        json!({"type":"agent_message","message":"Answer from the event"}),
    ));
    turns.record(item("assistant", json!("Answer from the event")));
    turns.record(event(json!({"type":"task_complete","turn_id":"a"})));
    let shown = turns.turns(true);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].prompt, "보여 줘");
    assert_eq!(shown[0].answer, "Answer from the event");
    assert_eq!(shown[0].state, "completed");
    turns.record(event(json!({"type":"thread_rolled_back","num_turns":1})));
    assert!(turns.turns(false).is_empty());

    turns.restart();
    turns.record(item("user", json!("First question")));
    assert_eq!(prompts(&turns), ["First question"]);
    turns.restart();
    turns.record(json!({"type":"session_meta","payload":{"history_mode":"paginated"}}));
    turns.record(item("user", json!("not part of the event history")));
    assert!(turns.turns(false).is_empty());
}

#[test]
fn a_codex_log_with_only_response_items_obeys_the_same_page_limit_and_rollbacks() {
    let mut turns = CliTurns::new(Provider::Codex);
    for i in 0..=KEPT {
        for role in ["user", "assistant"] {
            turns.record(json!({"type":"response_item","payload":{
                "type":"message","role":role,"content":format!("{role}-{i}"),
            }}));
        }
    }
    assert!(turns.earlier());
    let shown = turns.turns(false);
    assert_eq!(shown.len(), KEPT);
    assert_eq!(shown[0].prompt, "user-1");
    assert!(shown.iter().all(|turn| turn.state == "completed"));
    assert_eq!(shown.last().unwrap().answer, format!("assistant-{KEPT}"));
    turns.record(json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":2}}));
    assert_eq!(turns.turns(false).len(), KEPT - 2);
    turns.restart();
    assert!(!turns.earlier());
    assert!(turns.turns(false).is_empty());
    turns.skip();
    assert!(turns.earlier());
}

#[test]
fn starting_a_new_codex_task_preserves_legacy_answers_even_after_a_rollback() {
    let mut turns = CliTurns::new(Provider::Codex);
    let event = |payload: Value| json!({"type":"event_msg","payload":payload});
    for (role, text) in [("user", "Before"), ("assistant", "Answer one")] {
        turns.record(
            json!({"type":"response_item","payload":{"type":"message","role":role,"content":text}}),
        );
    }
    let original = turns.turns(false)[0].session;
    turns.record(event(json!({"type":"task_started","turn_id":"second"})));
    turns.record(event(json!({"type":"user_message","message":"After"})));
    turns.record(event(
        json!({"type":"agent_message","message":"Answer two"}),
    ));
    turns.record(event(json!({"type":"turn_aborted","turn_id":"second"})));
    let page = turns.turns(false);
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].session, original);
    assert_eq!(
        (&*page[0].answer, &*page[0].state),
        ("Answer one", "completed")
    );
    assert_eq!(
        (&*page[1].prompt, &*page[1].state),
        ("After", "interrupted")
    );
    turns.record(event(json!({"type":"thread_rolled_back","num_turns":1})));
    assert_eq!(prompts(&turns), ["Before"]);
}

#[test]
fn a_mixed_codex_input_keeps_the_question_and_discards_only_context_blocks() {
    let mut turns = CliTurns::new(Provider::Codex);
    turns.record(
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"<environment_context>private</environment_context>"},
            {"type":"input_text","text":"첫 질문"},
            {"type":"input_text","text":"<user_instructions>private</user_instructions>"},
            {"type":"input_text","text":"두 번째 줄"},
            {"type":"input_text","thought":true,"text":"private"}
        ]}}),
    );
    assert_eq!(prompts(&turns), ["첫 질문\n두 번째 줄"]);
}

#[test]
fn codex_merges_a_timestamped_mirror_but_keeps_a_real_repeat_and_rolls_back_once() {
    let first = "2026-01-02T03:04:00Z";
    let later = "2026-01-02T03:05:00Z";
    for (when, count) in [(first, 1), (later, 2)] {
        let mut turns = CliTurns::new(Provider::Codex);
        for (role, body) in [("user", "Again"), ("assistant", "Done")] {
            turns.record(json!({"type":"response_item","timestamp":first,
                "payload":{"type":"message","role":role,"content":body}}));
        }
        for (kind, body) in [("user_message", "Again"), ("agent_message", "Done")] {
            turns.record(json!({"type":"event_msg","timestamp":when,
                "payload":{"type":kind,"message":body}}));
        }
        let page = turns.turns(false);
        assert_eq!(page.len(), count);
        assert!(
            page.iter()
                .all(|t| t.prompt == "Again" && t.answer == "Done" && t.state == "completed")
        );
        turns.record(
            json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}),
        );
        assert_eq!(turns.turns(false).len(), count - 1);
    }
}
