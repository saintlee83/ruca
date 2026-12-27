use super::*;
use serde_json::json;

/// Updates as Gemini CLI's ACP session sends them, each with when it was read.
fn told(updates: &[(u64, Value)]) -> Vec<Step> {
    let (mut kept, mut calls) = (vec![], Calls::default());
    for (now, update) in updates {
        calls.observe(&mut kept, update, *now);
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
        "content": content})
}

fn text(text: &str) -> Value {
    json!([{"type": "content", "content": {"type": "text", "text": text}}])
}

fn diff(old: Value, new: &str) -> Value {
    json!([{"type": "diff", "path": "/w/src/a.rs", "oldText": old, "newText": new}])
}

#[test]
fn the_server_of_an_mcp_tool_is_in_the_id_of_its_call() {
    let server = |id| {
        told(&[(1, call(id, "other", "look(q: x)", &[]))])[0]
            .server
            .clone()
    };
    let named = "mcp_my-probe_look__mcp_my-probe_look_1798318593385_0";
    assert_eq!(server(named).as_deref(), Some("my-probe"));
    for other in [
        "run_shell_command__run_shell_command_1_0",
        "mcp_x",
        "mcp___",
        "7",
    ] {
        assert_eq!(server(other), None);
    }
}

#[test]
fn the_files_a_message_names_are_told_by_their_names() {
    let title = "Will attempt to read and concatenate files using patterns:\na.md`, `sub dir/**\n \
                 (within target directory:\n/w\n) . Excluding: none specified.";
    let steps = told(&[(1, call("read_many_files-1-1", "read", title, &[]))]);
    assert_eq!(
        (&*steps[0].action, &*steps[0].target),
        ("Read", "a.md, sub dir/**")
    );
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
    assert_eq!(
        (steps[0].file(), steps[0].line),
        (Some("/w/src/a.rs"), None)
    );
    assert_eq!(steps[1].told(), ("cargo test\nmore", false));
    assert_eq!(steps[2].file(), None);
    let mut read = call("1", "read", "a.rs", &[]);
    read["locations"] = json!([{"path": "/w/a.rs", "line": 7}]);
    assert_eq!(told(&[(1, read)])[0].line, Some(7));
}

#[test]
fn the_pictures_a_call_showed_last_are_taken_when_it_ends() {
    let shown = |data: &[&str]| -> Value {
        let part = |data| json!({"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": data}});
        data.iter().map(part).collect()
    };
    let mut updates = vec![
        (1, call("1", "other", "Take a shot", &[])),
        (2, done("1", "in_progress", shown(&["QQ=="]))),
        (3, done("1", "in_progress", shown(&["QQ==", "Qg=="]))),
    ];
    assert!(told(&updates)[0].gave.is_empty());
    updates.push((
        4,
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "status": "completed"}),
    ));
    assert_eq!(told(&updates)[0].gave, ["QQ==", "Qg=="]);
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
    // Rewritten to the same text, there is nothing to show.
    assert!(edits::rewritten(&old, &old).is_empty());
}

/// An update with only these fields.
fn part(id: &str, fields: Value) -> Value {
    let mut update = json!({"sessionUpdate": "tool_call_update", "toolCallId": id});
    let all = update.as_object_mut().unwrap();
    all.extend(fields.as_object().unwrap().clone());
    update
}

#[test]
fn what_an_update_leaves_out_keeps_its_earlier_value() {
    let steps = told(&[
        (1, call("1", "other", "Working", &[])),
        (
            2,
            part(
                "1",
                json!({"status": "in_progress", "content": text("half")}),
            ),
        ),
        (
            3,
            part(
                "1",
                json!({"kind": "read", "locations": [{"path": "/w/a.rs"}]}),
            ),
        ),
        (
            4,
            part("1", json!({"content": text("Read 3 lines"), "title": null})),
        ),
        (5, part("1", json!({"status": "completed"}))),
        // It ended, so nothing that comes later is its own.
        (
            6,
            part("1", json!({"status": "failed", "content": text("late")})),
        ),
        (7, call("2", "execute", "ls", &[])),
        (8, part("2", json!({"content": text("a.rs")}))),
        // An empty list is a value: it takes the output away.
        (9, part("2", json!({"status": "completed", "content": []}))),
    ]);
    assert_eq!(
        (steps[0].action.as_str(), steps[0].target.as_str()),
        ("Read", "a.rs")
    );
    assert_eq!(steps[0].output.as_deref(), Some("Read 3 lines"));
    assert!(!steps[0].failed);
    assert_eq!((steps[0].started_ms, steps[0].ended_ms), (Some(1), Some(5)));
    assert_eq!(
        (steps[1].target.as_str(), steps[1].output.as_deref()),
        ("ls", None)
    );
}

#[test]
fn a_diff_told_early_lands_only_when_its_call_completes() {
    let ends = |status: &str| {
        told(&[
            (1, call("1", "edit", "a.rs", &["/w/src/a.rs"])),
            (
                2,
                part("1", json!({"content": diff(json!("one\n"), "two\n")})),
            ),
            (3, part("1", json!({"status": status}))),
        ])
        .remove(0)
    };
    let edit = ends("completed").edit.unwrap();
    assert_eq!((edit.landed, edit.added, edit.removed), (true, 1, 1));
    assert_eq!(edit.patch, "@@ -1,1 +1,1 @@\n-one\n+two\n");
    let refused = ends("failed");
    let edit = refused.edit.unwrap();
    assert!(refused.failed && !edit.landed && edit.patch.is_empty());
}

#[test]
fn an_empty_text_is_not_a_missing_file() {
    let shown = |kind: &str, content: Value| {
        let mut end = done("1", "completed", content);
        end["kind"] = json!(kind);
        let step = told(&[(1, end)]).remove(0);
        let edit = step.edit.unwrap();
        (step.action, edit.kind, edit.added, edit.removed)
    };
    let edited = |added, removed| ("Edited".to_owned(), Kind::Edited, added, removed);
    // What Gemini adds of its own calls the first a deletion and the second a new file.
    let mut truncated = diff(json!("one\n"), "");
    truncated[0]["_meta"] = json!({"kind": "delete"});
    assert_eq!(shown("edit", truncated), edited(0, 1));
    let mut filled = diff(json!(""), "one\n");
    filled[0]["_meta"] = json!({"kind": "add"});
    assert_eq!(shown("edit", filled), edited(1, 0));
    let created = shown("edit", diff(Value::Null, "one\n"));
    assert_eq!(created, ("Created".to_owned(), Kind::Added, 1, 0));
    let deleted = shown("delete", diff(json!("one\n"), ""));
    assert_eq!(deleted, ("Deleted".to_owned(), Kind::Deleted, 0, 1));
}

#[test]
fn what_open_calls_told_is_bounded() {
    let mut kept = vec![Step::default(); steps::LIMIT - 200];
    let mut calls = Calls::default();
    let long = "é\n".repeat(5_000);
    for id in 0..400 {
        let id = id.to_string();
        calls.observe(&mut kept, &call(&id, &long, &long, &[&long]), 1);
        let mut content = text(&long);
        content
            .as_array_mut()
            .unwrap()
            .push(diff(Value::Null, &long)[0].clone());
        calls.observe(&mut kept, &part(&id, json!({"content": content})), 2);
    }
    assert_eq!((kept.len(), calls.0.len()), (steps::LIMIT, 200));
    let count = |text: &str| text.chars().count();
    for call in calls.0.values() {
        assert!(count(&call.title.target) <= 201 && count(&call.kind) <= 201);
        assert_eq!(count(call.title.told().0), 8 * 1024);
        // Too long to name a file.
        assert!(call.file.is_none());
        assert!(count(call.output.as_ref().unwrap()) <= 4097);
        assert!(count(&call.edit.as_ref().unwrap().patch) <= 8193);
    }
    // One that ended is not kept.
    calls.observe(&mut kept, &part("0", json!({"status": "completed"})), 3);
    assert_eq!(calls.0.len(), 199);
}

#[test]
fn odd_updates_are_left_out_or_bounded() {
    for update in [
        Value::Null,
        json!({"sessionUpdate": "tool_call"}),
        json!({"sessionUpdate": "tool_call", "toolCallId": 4}),
        json!({"sessionUpdate": "agent_message_chunk", "toolCallId": "1"}),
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
    let mut calls = Calls::default();
    assert!(!calls.observe(&mut full, &call("1", "read", "a", &[]), 1));
    assert!(calls.0.is_empty());
}

#[test]
fn all_of_a_long_output_is_given_once_the_call_ended() {
    let long = "a line\n".repeat(2000);
    let (mut kept, mut calls) = (vec![], Calls::default());
    calls.observe(&mut kept, &call("1", "execute", "make", &[]), 1);
    calls.observe(&mut kept, &part("1", json!({"content": text(&long)})), 2);
    assert!(steps::cut(kept[0].output.as_deref().unwrap()) && kept[0].all.is_none());
    // The end does not repeat what it showed.
    calls.observe(&mut kept, &part("1", json!({"status": "completed"})), 3);
    assert_eq!(kept[0].all.as_ref().unwrap().start, long.trim_end());
    let landed = json!({"status": "completed", "content": [
        text(&long)[0], diff(Value::Null, "new")[0]]});
    calls.observe(&mut kept, &call("2", "edit", "a", &["a"]), 4);
    calls.observe(&mut kept, &part("2", landed), 5);
    assert_eq!((&kept[1].output, &kept[1].all), (&None, &None));
}
