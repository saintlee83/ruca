use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn named_accounts_persist_only_references_and_never_mix_jira_tenants() {
    let tmp = tempfile::tempdir().unwrap();
    let call = |args: &[&str], envs: &[(&str, &str)], ok: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_orca"));
        cmd.env("ORCA_RUST_HOME", tmp.path())
            .env("JIRA_SITE", "https://ambient.atlassian.net")
            .env("JIRA_EMAIL", "source@dummy.test")
            .env("JIRA_API_TOKEN", "fixture-ambient-secret")
            .env("JIRA_CLOUD_ID", "12345678-1234-1234-1234-123456789012")
            .env_remove("ACCT_SITE")
            .env_remove("ACCT_EMAIL")
            .env_remove("ACCT_TOKEN")
            .envs(envs.iter().copied())
            .args(args)
            .arg("--json");
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let s = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert!(
            !s.contains("fixture-ambient-secret")
                && !s.contains("fixture-named-secret")
                && !s.contains("named@dummy.test")
        );
        s
    };
    let envs = [
        ("ACCT_SITE", "https://named.atlassian.net"),
        ("ACCT_EMAIL", "named@dummy.test"),
        ("ACCT_TOKEN", "fixture-named-secret"),
    ];
    let set = [
        "account",
        "set",
        "jira",
        "work",
        "--site-env",
        "ACCT_SITE",
        "--email-env",
        "ACCT_EMAIL",
        "--token-env",
        "ACCT_TOKEN",
    ];
    call(&set, &envs, true);
    call(
        &[
            "account",
            "set",
            "github",
            "work",
            "--token-env",
            "ORCA_TEST_GH",
        ],
        &[],
        true,
    );
    call(&["account", "select", "jira", "work"], &[], true);
    let accounts: Value = serde_json::from_str(&call(&["account", "list"], &envs, true)).unwrap();
    assert_eq!(accounts["result"]["accounts"]["jira"]["selected"], "work");
    assert!(accounts["result"]["accounts"]["github"]["selected"].is_null());
    let connection = |envs: &[(&str, &str)]| -> Value {
        serde_json::from_str::<Value>(&call(&["jira", "connection"], envs, true)).unwrap()["result"]
            ["connection"]
            .clone()
    };
    assert_eq!(
        connection(&envs),
        serde_json::json!({"site":"https://named.atlassian.net","cloudId":null,"source":"environment"})
    );
    assert!(call(&["jira", "connection"], &envs[..2], false).contains("ACCT_TOKEN"));
    assert!(
        call(&["jira", "connection", "--site", "ambient"], &envs, false).contains("does not match")
    );
    let mut invalid = envs;
    invalid[2].1 = "fixture-named-secret\r\nextra";
    assert!(call(&["jira", "connection"], &invalid, false).contains("Invalid value"));
    invalid = envs;
    invalid[0].1 = "https://dummy.test";
    assert!(call(&["jira", "connection"], &invalid, false).contains("Atlassian"));
    call(&["account", "remove", "jira", "work"], &[], false);
    call(&["account", "select", "jira", "missing"], &[], false);
    for name in ["FOO=bad", "x-y", "1KEY", "key\nline", "$(test)"] {
        call(
            &["account", "set", "github", "bad", "--token-env", name],
            &[],
            false,
        );
    }
    call(
        &[
            "account",
            "set",
            "linear",
            "bad",
            "--email-env",
            "MAIL",
            "--token-env",
            "KEY",
        ],
        &[],
        false,
    );
    call(
        &["account", "set", "jira", "bad", "--token-env", "KEY"],
        &[],
        false,
    );
    let file = fs::read_to_string(tmp.path().join("projects.json")).unwrap();
    for val in ["fixture-", "named.atlassian.net", "named@dummy.test"] {
        assert!(!file.contains(val));
    }
    call(&["account", "select", "jira", "--default"], &[], true);
    assert_eq!(connection(&[])["site"], "https://ambient.atlassian.net");
    call(&["account", "remove", "jira", "work"], &[], true);
    let remaining: Value = serde_json::from_str(&call(&["account", "list"], &[], true)).unwrap();
    assert!(remaining["result"]["accounts"].get("jira").is_none());
}
