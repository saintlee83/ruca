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
    // A change that was not made has no diff.
    assert_eq!(kept[2].edit.as_ref().unwrap().patch, "");

    let list =
        json!({"plan":[{"step":"a","status":"completed"},{"step":"b","status":"inProgress"}]});
    let event = json!({"type":"item.updated","item":plan(&list)});
    steps::observe(&mut kept, Provider::Codex, &event, 1);
    let todos = &kept.last().unwrap().todos;
    assert_eq!(todos[0].status, "completed");
    assert_eq!((&*todos[1].text, &*todos[1].status), ("b", "pending"));
}

#[test]
fn a_step_that_ends_keeps_all_that_its_start_told() {
    let command = "make one\nmake two";
    let ran = |status: &str, exit: Value, output: Value| {
        json!({"type":"commandExecution","id":"c","command":command,"cwd":"/w/sub",
            "status":status,"exitCode":exit,"aggregatedOutput":output})
    };
    let edited = |status: &str| {
        json!({"type":"fileChange","id":"e","status":status,
            "changes":[{"path":"/w/a","kind":{"type":"add"},"diff":"one\n"}]})
    };
    let mut kept = Vec::new();
    for (now, ty, told) in [
        (
            1,
            "item.started",
            ran("inProgress", json!(null), json!(null)),
        ),
        (
            2,
            "item.completed",
            ran("completed", json!(0), json!("built")),
        ),
        (3, "item.started", edited("inProgress")),
        (4, "item.completed", edited("completed")),
    ] {
        let event = json!({"type":ty,"item":item(&told).unwrap()});
        steps::observe(&mut kept, Provider::Codex, &event, now);
    }
    let [ran, edited] = &kept[..] else {
        panic!("{kept:?}")
    };
    assert_eq!(
        (ran.told(), ran.place()),
        ((command, false), Some("/w/sub"))
    );
    assert_eq!((ran.output.as_deref(), ran.exit), (Some("built"), Some(0)));
    assert_eq!((ran.started_ms, ran.ended_ms), (Some(1), Some(2)));
    let edit = edited.edit.as_ref().unwrap();
    assert_eq!((&*edit.path, edit.added), ("/w/a", 1));
    assert_eq!((edited.started_ms, edited.ended_ms), (Some(3), Some(4)));
}

#[test]
fn a_change_has_its_diff_and_the_place_the_file_is_at() {
    // As Codex 0.180.0 tells of them.
    let changes = json!([
        {"path":"/w/n.txt","kind":{"type":"add"},"diff":"a\n-b\n"},
        {"path":"/w/o.txt","kind":{"type":"delete"},"diff":"gone\n+too"},
        {"path":"/w/a.txt","kind":{"type":"update","move_path":null},
            "diff":"@@ -1,3 +1,3 @@\n one\n-two\r\n+TWO\r\n three\n"},
        {"path":"/w/b.txt","kind":{"type":"update","move_path":"/w/c.txt"},
            "diff":"@@ -7 +7 @@\n-b\n+c\n\n\nMoved to: /w/c.txt"},
        {"path":"/w/d.txt","kind":{"type":"update","move_path":"/w/e.txt"},
            "diff":"\n\nMoved to: /w/e.txt"},
        {"path":"/w/f.txt","kind":{"type":"update"},"diff":{"later":1}}]);
    let edits = |ty: &str, status: &str| {
        let item = item(&json!({"type":"fileChange","id":"f","status":status,"changes":changes}));
        let steps = steps::of(Provider::Codex, &json!({"type":ty,"item":item.unwrap()}));
        let edits = steps.into_iter().map(|step| {
            let edit = step.edit.unwrap();
            assert_eq!(edit.landed, status == "completed");
            (edit.path, edit.patch, (edit.added, edit.removed))
        });
        edits.collect::<Vec<_>>()
    };
    let told = [
        ("/w/n.txt", "@@ -0,0 +1,2 @@\n+a\n+-b\n", (2, 0)),
        ("/w/o.txt", "@@ -1,2 +0,0 @@\n-gone\n-+too\n", (0, 2)),
        (
            "/w/a.txt",
            "@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n",
            (1, 1),
        ),
        ("/w/c.txt", "@@ -7 +7 @@\n-b\n+c\n", (1, 1)),
        ("/w/e.txt", "", (0, 0)),
        ("/w/f.txt", "", (0, 0)),
    ];
    let told = told.map(|(path, patch, lines)| (path.to_owned(), patch.to_owned(), lines));
    assert_eq!(edits("item.completed", "completed"), told);
    // Before it is made the file is where it was.
    let began = edits("item.started", "inProgress");
    assert_eq!((&*began[3].0, &began[3].1), ("/w/b.txt", &told[3].1));
    let failed = edits("item.completed", "failed");
    assert!(failed.iter().all(|(_, patch, _)| patch.is_empty()));
}

#[test]
fn an_unattended_skill_run_cannot_broaden_its_sandbox_or_ask() {
    let mut opened = json!({"thread":{"id":"01a2a54d-0fdc-7303-a8c5-720a6d808d1e"},
        "approvalPolicy":"never","sandbox":{"type":"workspaceWrite"}});
    assert!(check(&opened, "workspace-write", false).unwrap().is_some());
    assert!(check(&opened, "read-only", false).unwrap().is_none());
    opened["sandbox"]["type"] = "dangerFullAccess".into();
    assert!(check(&opened, "", false).unwrap().is_none());
    assert!(check(&opened, "workspace-write", false).unwrap().is_none());
    opened["sandbox"]["type"] = "readOnly".into();
    assert!(check(&opened, "", false).unwrap().is_some());
    opened["approvalPolicy"] = "on-request".into();
    assert!(check(&opened, "read-only", false).unwrap().is_none());
}

#[test]
fn only_a_thread_that_asks_the_user_in_the_chosen_mode_is_used() {
    let opened = |reviewer: &str, policy: &str, sandbox: &str| {
        json!({"thread":{"id":"01a2a54d-0fdc-7303-a8c5-720a6d808d1e"},
            "approvalsReviewer":reviewer,"approvalPolicy":policy,"sandbox":{"type":sandbox}})
    };
    let good = opened("user", "on-request", "workspaceWrite");
    assert!(check(&good, "workspace-write", true).unwrap().is_some());
    assert!(check(&good, "read-only", true).is_err());
    // Full access is what `exec` gives, or `exec` runs the turn.
    let full = opened("auto_review", "never", "dangerFullAccess");
    assert!(check(&full, "danger-full-access", false).unwrap().is_some());
    for less in [
        &good,
        &opened("user", "on-request", "dangerFullAccess"),
        &opened("user", "never", "workspaceWrite"),
        &json!({}),
    ] {
        assert!(check(less, "danger-full-access", false).unwrap().is_none());
    }
    for bad in [
        opened("auto_review", "on-request", "readOnly"),
        opened("user", "never", "readOnly"),
        opened("user", "on-request", "dangerFullAccess"),
    ] {
        assert!(check(&bad, "read-only", true).is_err(), "{bad}");
    }
}
