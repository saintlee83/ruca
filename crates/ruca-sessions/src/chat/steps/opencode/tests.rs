use super::super::observe;
use super::*;
use crate::chat::{Provider, steps::LIMIT};
use serde_json::json;

fn told(part: Value) -> Vec<Step> {
    let event = json!({"type": "tool_use", "timestamp": 9, "sessionID": "ses_1", "part": part});
    let mut kept = vec![];
    // Told twice, as when OpenCode goes over the turn again at its end, it stays one step.
    observe(&mut kept, Provider::OpenCode, &event, 50);
    observe(&mut kept, Provider::OpenCode, &event, 60);
    kept
}

fn line(step: &Step) -> (&str, &str, Option<&str>) {
    (&step.action, &step.target, step.output.as_deref())
}

#[test]
fn a_known_server_identifies_a_tool_without_guessing_at_underscores() {
    let make = || {
        told(json!({"id":"1","tool":"my_tools_find_issues","state":{
        "status":"completed","input":{"query":"term"},"output":"seen"}}))
        .remove(0)
    };
    let mut step = make();
    for servers in [
        vec!["my".into(), "my_tools".into()],
        vec!["my.tools".into(), "my_tools".into()],
        vec!["other".into()],
    ] {
        identify(&mut step, &servers);
        assert_eq!(step.mcp(), None);
    }
    identify(&mut step, &["my.tools".into()]);
    assert_eq!(step.mcp(), Some(("my.tools", "find_issues")));
    assert_eq!(step.target, "term");
    assert_eq!(step.output.as_deref(), Some("seen"));
    let app = told(json!({"id":"2","tool":"my_tools_find_issues","state":{
        "status":"completed","metadata":{"metadata":{"mcpApp":{"server":"my_tools"}}}}}));
    assert_eq!(app[0].mcp(), Some(("my_tools", "find_issues")));
}

#[test]
fn both_opencodes_tell_a_command_with_its_exit_code_and_time() {
    let time = json!({"start": 1000, "end": 3500});
    let two = json!({"id": "call_1", "partID": "prt_1", "type": "tool", "tool": "shell", "state": {
        "status": "completed", "input": {"command": "cargo test\n--quiet"}, "output": "1 failed\n",
        "title": "shell", "time": time,
        "metadata": {"metadata": {"exit": 101, "truncated": false}, "content": []}}});
    let one = json!({"id": "prt_1", "callID": "call_1", "type": "tool", "tool": "bash", "state": {
        "status": "completed", "input": {"command": "cargo test\n--quiet", "description": "Test"},
        "output": "1 failed\n", "title": "Test", "time": time,
        "metadata": {"output": "1 failed\n", "exit": 101, "truncated": false}}});
    for part in [two, one] {
        let steps = told(part);
        assert_eq!(steps.len(), 1);
        let step = &steps[0];
        assert_eq!(line(step), ("Ran", "cargo test", Some("1 failed")));
        assert_eq!(step.told(), ("cargo test\n--quiet", false));
        assert_eq!((step.exit, step.failed), (Some(101), true));
        assert_eq!((step.started_ms, step.ended_ms), (Some(1000), Some(3500)));
        assert_eq!(step.id.as_deref(), Some("prt_1"));
    }
}

#[test]
fn calls_that_the_model_s_server_gives_one_id_stay_apart() {
    let mut kept = vec![];
    for (part, tool, input) in [
        ("prt_1", "bash", json!({"command": "rm a"})),
        ("prt_2", "bash", json!({"command": "ls"})),
        ("prt_3", "write", json!({"filePath": "a", "content": "a"})),
        ("prt_4", "task", json!({"description": "Look"})),
    ] {
        let part = json!({"id": part, "callID": "call_0", "type": "tool", "tool": tool,
            "state": {"status": "completed", "input": input, "output": format!("of {part}")}});
        let event = json!({"type": "tool_use", "part": part});
        observe(&mut kept, Provider::OpenCode, &event, 1);
    }
    let lines: Vec<_> = kept.iter().map(|step| &*step.target).collect();
    assert_eq!(lines, ["rm a", "ls", "a", "Look"]);
    let said = [&kept[0].output, &kept[1].output];
    assert_eq!(
        said.map(|s| s.as_deref()),
        [Some("of prt_1"), Some("of prt_2")]
    );
}

#[test]
fn each_tool_reads_in_orcas_words() {
    let ok = |tool: &str, input: Value| {
        told(json!({"id": tool, "tool": tool, "state": {
            "status": "completed", "input": input, "output": "said"}}))
        .remove(0)
    };
    let cases = [
        (
            ok("read", json!({"filePath": "/w/src/a.rs"})),
            "Read",
            "a.rs",
        ),
        (ok("read", json!({"path": "src/b.rs"})), "Read", "b.rs"),
        (
            ok("grep", json!({"pattern": "fn", "path": "src"})),
            "Searched",
            "fn",
        ),
        (
            ok("websearch", json!({"query": "egui"})),
            "Searched",
            "egui",
        ),
        (
            ok("webfetch", json!({"url": "https://a.example"})),
            "Fetched",
            "https://a.example",
        ),
        (ok("skill", json!({"name": "review"})), "skill", "review"),
        (
            ok("github_list_issues", json!({})),
            "github_list_issues",
            "",
        ),
    ];
    for (step, action, target) in &cases {
        assert_eq!(line(step), (*action, *target, Some("said")));
        // Without times there is no claim of any.
        assert_eq!((step.started_ms, step.ended_ms), (None, None));
    }
    assert_eq!(cases[0].0.file(), Some("/w/src/a.rs"));
    assert_eq!(cases[2].0.place(), Some("src"));
    let ran = ok(
        "bash",
        json!({"command": "make clean", "workdir": "/w/sub"}),
    );
    assert_eq!((&*ran.target, ran.place()), ("make clean", Some("/w/sub")));
    assert_eq!(ok("read", json!({"filePath": "/w/src/"})).target, "src");
    let read = ok("read", json!({"filePath": "/w/a.rs", "offset": 40}));
    assert_eq!(read.line, Some(40));
    let todo = json!({"todos": [{"content": "Read", "status": "completed", "priority": "high"}]});
    let list = ok("todowrite", todo);
    assert_eq!(
        (list.action.as_str(), list.todos[0].text.as_str()),
        ("Updated todos", "Read")
    );
    let denied = told(
        json!({"id": "1", "tool": "webfetch", "state": {"status": "error",
        "input": {"url": "https://a.example"}, "error": "Denied"}}),
    );
    assert_eq!(line(&denied[0]).2, Some("Denied"));
    assert!(denied[0].failed && denied[0].exit.is_none());
}

#[test]
fn a_pull_request_opened_in_opencode_is_kept() {
    let url = "https://github.com/acme/app/pull/42";
    let steps = told(
        json!({"id": "1", "tool": "shell", "state": {"status": "completed",
        "input": {"command": "gh pr create --fill"}, "output": url}}),
    );
    assert_eq!(steps[0].pulls, [url]);
}

#[test]
fn odd_calls_are_left_out_or_bounded() {
    for part in [
        Value::Null,
        json!({"tool": "read"}),
        json!({"tool": " ", "state": {"status": "completed"}}),
        json!({"tool": 4, "state": {"status": "completed"}}),
        json!({"tool": "read", "state": {"status": "running", "input": {"path": "a"}}}),
    ] {
        assert!(told(part.clone()).is_empty(), "{part}");
    }
    let long = "é".repeat(9000);
    let steps = told(
        json!({"id": "1", "tool": long, "state": {"status": "completed",
        "input": {"path": long}, "output": long, "metadata": 7,
        "time": {"start": 9, "end": 3}}}),
    );
    let count = |text: &str| text.chars().count();
    assert_eq!(
        (count(&steps[0].action), count(&steps[0].target)),
        (201, 201)
    );
    assert_eq!(count(steps[0].output.as_deref().unwrap()), 4 * 1024 + 1);
    assert_eq!(steps[0].started_ms, None);
    let mut full = vec![step("Read", "a"); LIMIT];
    let event = json!({"type": "tool_use", "part": {"id": "1", "tool": "read",
        "state": {"status": "completed"}}});
    assert!(!observe(&mut full, Provider::OpenCode, &event, 1));
}
