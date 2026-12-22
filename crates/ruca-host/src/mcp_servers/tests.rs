use super::*;

#[test]
fn mcp_servers_malformed_dupes_and_excessive_nesting_never_echo_input() {
    for text in [
        r#"{"mcpServers":{"x":{"command":"fixture-secret","command":"again"}}}"#,
        r#"{"mcpServers":{"x":{"command":"a"},"x":{"command":"b"}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","env":{"X":"1","X":"fixture-secret"}}}}"#,
        r#"{"mcpServers":{"sk-fixture-secret":{"url":"https://private.invalid"}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","args":[[[[[[[[[["fixture-secret"]]]]]]]]]]}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","env":{"BAD":{"nested":"fixture-secret"}}}}}"#,
        r#"{"mcpServers":{"x":{"url":"https://user:fixture-secret@private.invalid"}}}"#,
        r#"{"mcpServers":{"x":{"url":"file:///fixture-secret"}}}"#,
        r#"{"mcpServers":{"x":{"url":"https://private.invalid","type":"sse"}}}"#,
        r#"{"mcpServers":{},"servers":{}}"#,
        r#"{"mcpServers":{}} trailing fixture-secret"#,
    ] {
        let mut inv = Inventory::default();
        inv.add(false, Some(text.as_bytes())).unwrap();
        assert_eq!(inv.list()["complete"], false);
        assert_eq!(inv.list()["servers"], json!([]));
        assert!(!inv.problems().to_string().contains("fixture-secret"));
        assert!(inv.names().is_err());
        assert_eq!(preview::parse(text, Default::default()), Err(BAD_PASTE));
    }
}

#[test]
fn mcp_servers_preview_projects_only_labels_and_transport_and_reserves_suffixes() {
    let names = ["tool", "tool-2", "docs"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let source = "https://private.invalid/path?token=fixture-secret&other=2\n\
        node '/hidden/fixture-secret.js'\n\
        claude mcp add --transport http docs https://private.invalid/query\n\
        codex mcp add assets -- executable fixture-secret\n\
        claude mcp add-json alpha '{\"command\":\"fixture-secret\",\"env\":{\"PRIVATE\":\"hidden\"}}'";
    let rows = preview::parse(source, names).unwrap();
    assert_eq!(
        rows.iter()
            .map(|v| v["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["tool-3", "tool-4", "docs-2", "assets", "alpha"]
    );
    let raw = json!(rows).to_string();
    for hidden in [
        "private.invalid",
        "fixture-secret",
        "hidden",
        "PRIVATE",
        "executable",
    ] {
        assert!(!raw.contains(hidden));
    }
    assert_eq!(rows[0]["transport"], "http");
    assert_eq!(rows[1]["transport"], "command");
    assert!(rows.iter().all(|r| r.as_object().unwrap().len() == 3));
    for invalid in [
        "claude mcp add",
        "run $(unknown)",
        "command > file",
        "command 'broken",
        "codex mcp add x --url bad",
    ] {
        assert!(preview::parse(invalid, Default::default()).is_err());
    }
}

#[test]
fn mcp_servers_admin_settings_use_approved_booleans_and_opaque_ids() {
    let mut inv = Inventory::default();
    let raw=br#"{"servers":[{"name":"docs","id":"fixture-secret","command":"/hidden","args":["--sensitive"],"sharedProcess":true,"agentsOff":["codex"]}],"agentFiles":{"cursor":true,"fixture-secret":true}}"#;
    inv.add(true, Some(raw)).unwrap();
    let inventory = inv.list();
    let id = inventory["servers"][0]["id"].as_str().unwrap();
    assert!(inventory::identifier(id));
    assert_eq!(inventory["agentFiles"]["cursor"], true);
    assert_eq!(inventory["servers"][0]["sharedProcess"], true);
    let entry = inv.details(id).unwrap();
    assert_eq!(entry["server"]["argumentCount"], 1);
    assert_eq!(entry["server"]["agentsOff"], json!(["codex"]));
    for hidden in ["fixture-secret", "hidden", "sensitive"] {
        assert!(!inventory.to_string().contains(hidden));
        assert!(!entry.to_string().contains(hidden));
    }
}
