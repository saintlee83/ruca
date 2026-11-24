use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn repository_sources_are_local_and_never_fall_back_from_an_invalid_selection() {
    let dir = tempfile::tempdir().unwrap();
    let checkout = dir.path().join("repo");
    fs::create_dir(&checkout).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&checkout)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", dir.path().join("no-config"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["remote", "add", "origin", "git@github.com:fork/project.git"]);
    git(&[
        "remote",
        "add",
        "upstream",
        "https://github.com/team/project.git",
    ]);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ruca"))
            .current_dir(&checkout)
            .env("RUCA_HOME", dir.path().join("profile"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", dir.path().join("no-config"))
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env_remove("RUCA_TEST_ABSENT_GH_TOKEN")
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    let path = checkout.to_str().unwrap();
    let add = run(&["repo", "add", "--path", path]);
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let add = run(&[
        "account",
        "set",
        "github",
        "empty",
        "--token-env",
        "RUCA_TEST_ABSENT_GH_TOKEN",
    ]);
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    assert!(
        run(&["account", "select", "github", "empty", "--repo", path])
            .status
            .success()
    );
    for (selector, expected) in [
        (vec![], "fork/project"),
        (vec!["--upstream"], "team/project"),
        (vec!["--repository", "another/repo"], "another/repo"),
    ] {
        let mut args = vec!["issue", "--worktree", path, "work-item", "source"];
        args.extend(selector);
        let out = run(&args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["result"]["workItems"]["repository"], expected);
    }
    git(&[
        "remote",
        "set-url",
        "upstream",
        "https://github.com.invalid/team/project",
    ]);
    assert!(
        !run(&[
            "issue",
            "--worktree",
            path,
            "work-item",
            "source",
            "--upstream"
        ])
        .status
        .success()
    );
    assert!(
        !run(&[
            "issue",
            "--worktree",
            path,
            "work-item",
            "source",
            "--repository",
            "abc/../x"
        ])
        .status
        .success()
    );
}
