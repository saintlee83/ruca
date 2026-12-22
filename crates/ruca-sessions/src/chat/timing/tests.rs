use super::*;
use crate::chat::steps::observe;
use serde_json::json;

/// Each event, with when it was read.
fn told(provider: Provider, events: &[(u64, Value)]) -> Vec<Step> {
    let mut steps = vec![];
    for (now, event) in events {
        observe(&mut steps, provider, event, *now);
    }
    steps
}

fn times(step: &Step) -> (Option<u64>, Option<u64>) {
    (step.started_ms, step.ended_ms)
}

fn call(id: &str, parent: Value) -> Value {
    json!({"type": "assistant", "parent_tool_use_id": parent, "message": {"content": [
        {"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": "/w/a.rs"}}]}})
}

fn result(id: &str) -> Value {
    json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "content": "text"}]}})
}

fn part(event: Value) -> Value {
    json!({"type": "stream_event", "parent_tool_use_id": null, "event": event})
}

fn begins(kind: &str) -> Value {
    part(json!({"type": "content_block_start", "index": 0, "content_block": {"type": kind}}))
}

fn stops() -> Value {
    part(json!({"type": "content_block_stop", "index": 0}))
}

fn thought(text: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": text}]}})
}

#[test]
fn a_call_lasts_from_its_own_event_to_its_own_result() {
    let agent = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "id": "s", "name": "Agent", "input": {"description": "Look"}}]}});
    let steps = told(
        Provider::Claude,
        &[
            (100, call("a", Value::Null)),
            (200, call("b", Value::Null)),
            (300, agent),
            (400, call("c", json!("s"))),
            (900, result("b")),
            (950, result("c")),
            // Told again, neither its start nor its end moves.
            (960, call("b", Value::Null)),
            (970, result("b")),
        ],
    );
    assert_eq!(times(&steps[0]), (Some(100), None));
    assert_eq!(times(&steps[1]), (Some(200), Some(900)));
    let inner = &steps[2].agent.as_ref().unwrap().steps[0];
    assert_eq!(times(inner), (Some(400), Some(950)));
    // It reads the same after a restart, and a step kept before times were has none.
    let json = serde_json::to_string(&steps).unwrap();
    assert_eq!(serde_json::from_str::<Vec<Step>>(&json).unwrap(), steps);
    let old: Step = serde_json::from_value(json!({"action": "Read", "target": "a"})).unwrap();
    assert_eq!(times(&old), (None, None));
    assert!(!serde_json::to_string(&old).unwrap().contains("_ms"));
}

#[test]
fn codex_items_are_one_step_from_start_to_end() {
    let item = |event: &str, item: Value| json!({"type": event, "item": item});
    let ran = |status: &str, exit: Value| {
        json!({"id": "i0", "type": "command_execution", "command": "cargo test",
            "aggregated_output": "", "exit_code": exit, "status": status})
    };
    let patch = |status: &str| {
        json!({"id": "i1", "type": "file_change", "status": status, "changes": [
            {"path": "a.rs", "kind": "update"}, {"path": "b.rs", "kind": "add"}]})
    };
    let mut events = vec![
        (10, item("item.started", ran("in_progress", Value::Null))),
        (20, item("item.started", patch("in_progress"))),
    ];
    let open = told(Provider::Codex, &events);
    assert_eq!(open.len(), 3);
    assert!(
        open.iter()
            .all(|step| !step.failed && step.ended_ms.is_none())
    );
    assert!(!open[1].edit.as_ref().unwrap().landed);
    let search = json!({"id": "i2", "type": "web_search", "query": "rust"});
    let words = json!({"id": "i3", "type": "reasoning", "text": "Hm"});
    let nameless = json!({"type": "web_search", "query": "lost"});
    events.extend([
        (30, item("item.completed", patch("completed"))),
        (70, item("item.completed", ran("failed", json!(2)))),
        // Neither was seen to start, and one without an id could not be seen to end.
        (80, item("item.completed", search)),
        (90, item("item.completed", words)),
        (95, item("item.started", nameless)),
    ]);
    let steps = told(Provider::Codex, &events);
    let seen: Vec<_> = steps
        .iter()
        .map(|s| (s.target.as_str(), times(s)))
        .collect();
    assert_eq!(
        seen,
        [
            ("cargo test", (Some(10), Some(70))),
            ("a.rs", (Some(20), Some(30))),
            ("b.rs", (Some(20), Some(30))),
            ("rust", (None, Some(80))),
            ("", (None, Some(90))),
        ]
    );
    assert_eq!((steps[0].failed, steps[0].exit), (true, Some(2)));
    assert!(steps[2].edit.as_ref().unwrap().landed);
}

#[test]
fn gemini_results_end_their_calls_and_a_call_without_an_id_has_no_time() {
    let steps = told(
        Provider::Gemini,
        &[
            (
                5,
                json!({"type": "tool_use", "tool_name": "read_file", "tool_id": "r-1",
                "parameters": {"file_path": "a.rs"}}),
            ),
            (
                6,
                json!({"type": "tool_use", "tool_name": "glob", "parameters": {}}),
            ),
            (
                9,
                json!({"type": "tool_result", "tool_id": "r-1", "status": "error",
                "error": {"type": "not_found", "message": "No such file"}}),
            ),
        ],
    );
    assert_eq!(times(&steps[0]), (Some(5), Some(9)));
    assert_eq!(
        (steps[0].failed, steps[0].output.as_deref()),
        (true, Some("No such file"))
    );
    assert_eq!(times(&steps[1]), (None, None));
}

#[test]
fn claudes_thinking_is_dated_by_its_stream_and_kept_only_with_words() {
    // The words may come on either side of the block's end.
    for words_first in [true, false] {
        let mut end = [(1_000, thought("Plan")), (1_001, stops())];
        if !words_first {
            end = [(1_000, stops()), (1_001, thought("Plan"))];
        }
        let mut events = vec![(100, begins("thinking"))];
        let open = told(Provider::Claude, &events);
        assert!(wordless(&open[0]) && times(&open[0]) == (Some(100), None));
        events.extend(end);
        events.push((1_100, begins("text")));
        // What Claude keeps to itself leaves nothing, nor does a response that was begun again.
        events.push((2_000, begins("thinking")));
        events.push((2_500, thought("")));
        events.push((2_501, stops()));
        events.push((2_600, begins("thinking")));
        events.push((3_000, part(json!({"type": "message_start"}))));
        let steps = told(Provider::Claude, &events);
        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(steps[0].detail.as_deref(), Some("Plan"));
        assert_eq!(times(&steps[0]), (Some(100), Some(1_000)));
    }
    // Without the stream there is a thought, and no claim of how long it took.
    let steps = told(Provider::Claude, &[(7, thought("Plan"))]);
    assert_eq!(steps[0].started_ms, None);
    // A subagent's stream is not the conversation's.
    let mut child = begins("thinking");
    child["parent_tool_use_id"] = json!("s");
    assert!(told(Provider::Claude, &[(1, child)]).is_empty());
}
