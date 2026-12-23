use super::*;
use serde_json::json;

/// Updates as Gemini CLI's ACP session sends them, each with when it was read.
fn told(updates: &[(u64, Value)]) -> Vec<Step> {
    let mut kept = vec![];
    for (now, update) in updates {
        observe(&mut kept, update, *now);
    }
    kept
}

fn call(id: &str, kind: &str, title: &str, paths: &[&str]) -> Value {
    let locations: Vec<_> = paths.iter().map(|path| json!({"path": path})).collect();
    json!({"sessionUpdate": "tool_call", "toolCallId": id, "status": "in_progress",
        "title": title, "content": [], "locations": locations, "kind": kind})
}

fn done(id: &str, status: &str, content: Value) -> Value {
    json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status,
        "content": content, "kind": "other"})
}

fn text(text: &str) -> Value {
    json!([{"type": "content", "content": {"type": "text", "text": text}}])
}

fn diff(old: Value, new: &str) -> Value {
    json!([{"type": "diff", "path": "/w/src/a.rs", "oldText": old, "newText": new}])
}

#[test]
fn a_call_is_one_line_from_its_start_to_its_result() {
    let steps = told(&[
        (10, call("1", "read", "src/a.rs", &["/w/src/a.rs"])),
        (20, call("2", "execute", "cargo test\nmore", &[])),
        (30, call("3", "search", "'fn' within ./", &["/w"])),
        (40, call("4", "think", "Ask the reviewer", &[])),
        (50, done("2", "failed", text("No such command"))),
        (60, done("1", "completed", text("Read 3 lines"))),
        // Progress says nothing new, and a result is told once.
        (70, done("3", "in_progress", json!([]))),
        (80, done("1", "completed", text("Read 3 lines"))),
    ]);
    let lines: Vec<_> = steps
        .iter()
        .map(|s| {
            (
                s.action.as_str(),
                s.target.as_str(),
                s.started_ms,
                s.ended_ms,
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("Read", "a.rs", Some(10), Some(60)),
            ("Ran", "cargo test", Some(20), Some(50)),
            ("Searched", "'fn' within ./", Some(30), None),
            ("Called", "Ask the reviewer", Some(40), None),
        ]
    );
    assert_eq!(steps[0].output.as_deref(), Some("Read 3 lines"));
    assert!(steps[1].failed && !steps[0].failed);
}

#[test]
fn an_edit_shows_its_lines_once_it_landed() {
    let old: String = (1..=20).map(|n| format!("line {n}\n")).collect();
    let new = old.replace("line 10\n", "ten\n");
    let mut waiting = call("1", "edit", "a.rs", &["/w/src/a.rs"]);
    waiting["status"] = json!("pending");
    waiting["content"] = diff(json!(old), &new);
    let open = told(&[(1, waiting.clone())]);
    assert!(!open[0].edit.as_ref().unwrap().landed);
    let refused = told(&[
        (1, waiting.clone()),
        (2, done("1", "failed", text("Cancelled"))),
    ]);
    let edit = refused[0].edit.as_ref().unwrap();
    assert!(!edit.landed && edit.patch.is_empty() && refused[0].failed);
    let steps = told(&[
        (1, waiting),
        (2, done("1", "completed", diff(json!(old), &new))),
    ]);
    let edit = steps[0].edit.as_ref().unwrap();
    assert_eq!((edit.landed, edit.kind), (true, Kind::Edited));
    assert_eq!(
        (edit.path.as_str(), edit.added, edit.removed),
        ("/w/src/a.rs", 1, 1)
    );
    assert_eq!(
        edit.patch,
        "@@ -7,7 +7,7 @@\n line 7\n line 8\n line 9\n-line 10\n+ten\n line 11\n line 12\n line 13\n"
    );
    let added = told(&[(1, done("2", "completed", diff(Value::Null, "one\n")))]);
    let edit = added[0].edit.as_ref().unwrap();
    assert_eq!(
        (added[0].action.as_str(), edit.kind),
        ("Created", Kind::Added)
    );
    assert_eq!(edit.patch, "@@ -0,0 +1,1 @@\n+one\n");
    let deleted = told(&[(1, done("3", "completed", diff(json!("one\n"), "")))]);
    let edit = deleted[0].edit.as_ref().unwrap();
    assert_eq!(
        (edit.kind, edit.patch.as_str()),
        (Kind::Deleted, "@@ -1,1 +0,0 @@\n-one\n")
    );
    // Rewritten to the same text, there is nothing to show.
    assert!(edits::rewritten(&old, &old).is_empty());
}

#[test]
fn odd_updates_are_left_out_or_bounded() {
    for update in [
        Value::Null,
        json!({"sessionUpdate": "tool_call"}),
        json!({"sessionUpdate": "tool_call", "toolCallId": 4}),
        json!({"sessionUpdate": "agent_message_chunk", "toolCallId": "1"}),
        done("1", "pending", json!([])),
    ] {
        assert!(told(&[(1, update.clone())]).is_empty(), "{update}");
    }
    let long = "é".repeat(9000);
    let steps = told(&[
        (1, call("1", "execute", &long, &[])),
        (2, done("1", "completed", text(&long))),
        (3, call("2", "read", "t", &["a", "b"])),
        (
            4,
            done("2", "completed", json!([{"type": "diff", "path": 3}, 7])),
        ),
    ]);
    assert_eq!(steps[0].target.chars().count(), 201);
    assert_eq!(steps[0].output.as_ref().unwrap().chars().count(), 4097);
    assert_eq!(
        (steps[1].target.as_str(), steps[1].edit.is_none()),
        ("t", true)
    );
    let mut full = vec![Step::default(); steps::LIMIT];
    assert!(!observe(&mut full, &call("1", "read", "a", &[]), 1));
}
