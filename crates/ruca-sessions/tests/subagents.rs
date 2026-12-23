#![cfg(unix)]
//! A real turn of a scripted Claude, through the worker and the database.
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn a_turn_keeps_its_subagents_apart_and_none_works_after_it_was_cut_off() {
    let tmp = tempfile::tempdir().unwrap();
    let claude = tmp.path().join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
prompt=$(cat)
echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"a","name":"Agent","input":{"description":"Look","prompt":"Look around"}}]}}'
echo '{"type":"assistant","parent_tool_use_id":"a","message":{"content":[{"type":"tool_use","id":"r","name":"Read","input":{"file_path":"a.rs"}}]}}'
[ "$CLAUDE_CODE_FORWARD_SUBAGENT_TEXT" = 1 ] && echo '{"type":"assistant","parent_tool_use_id":"a","message":{"content":[{"type":"text","text":"Halfway"}]}}'
[ "$prompt" = cut ] && exit 1
echo '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"Seen"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"b5252e3e-5c3c-47a0-b154-142650a05e12","result":"done"}'
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(tmp.path().to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(tmp.path())
            .env("RUCA_HOME", tmp.path().join("profile"))
            .env("PATH", &path)
            .arg("chat")
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let id = run(&["new", "--provider", "claude"]);
    for (prompt, state) in [("go", "completed"), ("cut", "stopped")] {
        let turn: Value =
            serde_json::from_str(&run(&["send", id.trim(), "--prompt", prompt, "--wait"])).unwrap();
        let steps = turn["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 1, "{turn}");
        let agent = &steps[0]["agent"];
        assert_eq!(
            (&agent["state"], &agent["calls"]),
            (&state.into(), &1.into())
        );
        assert_eq!(agent["steps"][0]["target"], "a.rs");
        assert_eq!(agent["steps"][1]["detail"], "Halfway");
        // The worker kept when the call began, and it never ended.
        let read = &agent["steps"][0];
        assert!(read["started_ms"].as_u64() >= turn["created_ms"].as_u64());
        assert!(read["started_ms"].is_u64() && read["ended_ms"].is_null());
    }
}
