use serde_json::Value;
use std::process::Command;

#[test]
fn jira_cli_validates_the_configured_site_and_original_key_flags_before_network_access() {
    let tmp = tempfile::tempdir().unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_orca"))
            .env("ORCA_RUST_HOME", tmp.path())
            .env("JIRA_SITE", "https://demo.atlassian.net")
            .env("JIRA_EMAIL", "fake@example.test")
            .env("JIRA_API_TOKEN", "loopback-fixture-secret")
            .env_remove("JIRA_CLOUD_ID")
            .args(args)
            .output()
            .unwrap()
    };
    let connection = call(&["jira", "connection", "--site", "demo", "--json"]);
    assert!(
        connection.status.success(),
        "{}",
        String::from_utf8_lossy(&connection.stderr)
    );
    let v: Value = serde_json::from_slice(&connection.stdout).unwrap();
    assert_eq!(
        v["result"]["connection"]["site"],
        "https://demo.atlassian.net"
    );
    assert!(!String::from_utf8_lossy(&connection.stdout).contains("loopback-fixture-secret"));
    for args in [
        vec!["jira", "issue", "--key", "not-a-key"],
        vec!["jira", "comment", "list", "not-a-key"],
        vec![
            "jira", "status", "set", "--key", "QA-1", "--to", "done", "--to-id", "100",
        ],
        vec!["jira", "search", "--site", "another", "--jql", "project=QA"],
        vec!["jira", "label", "add", "QA-1"],
        vec!["jira", "priority", "set", "QA-1", "--to-id", "invalid"],
    ] {
        let output = call(&args);
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("loopback-fixture-secret"));
    }
    let help = call(&["jira", "create", "--help"]);
    assert!(
        help.status.success() && String::from_utf8_lossy(&help.stdout).contains("--user-field")
    );
}
