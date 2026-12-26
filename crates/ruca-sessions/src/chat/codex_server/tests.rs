use super::*;
use crate::chat::{steps, subagents::State};

#[test]
fn its_items_become_the_steps_that_exec_would_give() {
    let mut kept = Vec::new();
    let mut tell = |ty: &str, told: Value| {
        let event = json!({"type":ty,"item":item(&told).unwrap()});
        steps::observe(&mut kept, Provider::Codex, &event, 1);
    };
    let spawn = |status: &str, agent: &str| {
        json!({"type":"collabAgentToolCall","id":"s","tool":"spawnAgent","status":status,
            "prompt":"Look\nwell","receiverThreadIds":["t"],
            "agentsStates":{"t":{"status":agent,"message":"Found it"}}})
    };
    tell("item.started", spawn("inProgress", "pendingInit"));
    tell("item.completed", spawn("completed", "completed"));
    tell(
        "item.completed",
        json!({"type":"reasoning","id":"r","summary":["One","Two"]}),
    );
    tell(
        "item.completed",
        json!({"type":"fileChange","id":"f","status":"declined",
            "changes":[{"path":"/work/a.rs","kind":{"type":"add"},"diff":"x"}]}),
    );
    tell(
        "item.completed",
        json!({"type":"mcpToolCall","id":"m","status":"completed","server":"crm","tool":"findUser",
            "result":{"content":[{"type":"image","data":"QQ==","mimeType":"image/png"}],
                "structuredContent":null}}),
    );
    tell(
        "item.completed",
        json!({"type":"webSearch","id":"w","query":"rust"}),
    );
    let told: Vec<_> = kept
        .iter()
        .map(|step| (step.action.as_str(), step.target.as_str(), step.failed))
        .collect();
    assert_eq!(
        told,
        [
            ("Started agent", "Look", false),
            ("Thought", "", false),
            ("Created", "a.rs", true),
            ("Called", "findUser", false),
            ("Searched", "rust", false),
        ]
    );
    assert_eq!(kept[0].agent.as_ref().unwrap().state, State::Completed);
    assert_eq!(kept[3].gave, ["QQ=="]);
    assert_eq!(kept[3].mcp(), Some(("crm", "findUser")));
    let ran = json!({"type":"commandExecution","id":"r","status":"completed","command":"make",
        "cwd":"/w/sub","exitCode":0});
    let ran = json!({"type":"item.completed","item":item(&ran).unwrap()});
    assert_eq!(steps::of(Provider::Codex, &ran)[0].place(), Some("/w/sub"));
    assert_eq!(kept[1].detail.as_deref(), Some("One\nTwo"));
    assert!(item(&json!({"type":"userMessage","id":"u"})).is_none());

    let list =
        json!({"plan":[{"step":"a","status":"completed"},{"step":"b","status":"inProgress"}]});
    let event = json!({"type":"item.updated","item":plan(&list)});
    steps::observe(&mut kept, Provider::Codex, &event, 1);
    let todos = &kept.last().unwrap().todos;
    assert_eq!(todos[0].status, "completed");
    assert_eq!((&*todos[1].text, &*todos[1].status), ("b", "pending"));
}

#[test]
fn only_a_thread_that_asks_the_user_in_the_chosen_mode_is_used() {
    let opened = |reviewer: &str, policy: &str, sandbox: &str| {
        json!({"thread":{"id":"01a2a54d-0fdc-7303-a8c5-720a6d808d1e"},
            "approvalsReviewer":reviewer,"approvalPolicy":policy,"sandbox":{"type":sandbox}})
    };
    let good = opened("user", "on-request", "workspaceWrite");
    assert!(check(&good, "workspace-write").is_ok());
    assert!(check(&good, "read-only").is_err());
    for bad in [
        opened("auto_review", "on-request", "readOnly"),
        opened("user", "never", "readOnly"),
        opened("user", "on-request", "dangerFullAccess"),
    ] {
        assert!(check(&bad, "read-only").is_err(), "{bad}");
    }
}
