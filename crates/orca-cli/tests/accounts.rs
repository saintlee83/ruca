use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn named_accounts_persist_only_references_and_never_mix_jira_tenants() {
    let tmp = tempfile::tempdir().unwrap();
    let call = |args: &[&str], envs: &[(&str, &str)], ok: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca"));
        cmd.env("RUCA_HOME", tmp.path())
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

#[test]
fn registered_repository_accounts_follow_linked_checkouts_and_are_revoked_on_removal() {
    use std::path::Path;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let repo = dir.join("repo");
    let other = dir.join("other");
    let linked = dir.join("linked");
    let catalog = dir.join("profile");
    let git = |cwd: &Path, args: &[&str]| {
        let output = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    for path in [&repo, &other] {
        fs::create_dir(path).unwrap();
        git(path, &["init", "-q", "-b", "main"]);
        git(
            path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "base",
                "--allow-empty",
            ],
        );
    }
    git(
        &repo,
        &["worktree", "add", "-qb", "linked", linked.to_str().unwrap()],
    );
    let subdir = linked.join("subdir");
    fs::create_dir(&subdir).unwrap();
    let run = |cwd: &Path, args: &[&str], ok: bool| -> Value {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca"));
        cmd.current_dir(cwd)
            .env("RUCA_HOME", &catalog)
            .env("GH_TOKEN", "invalid\nambient")
            .env("GITLAB_TOKEN", "invalid\nambient")
            .env("LINEAR_API_KEY", "invalid\nambient")
            .env("JIRA_SITE", "https://ambient.atlassian.net")
            .env("JIRA_EMAIL", "a@fixture.invalid")
            .env("JIRA_API_TOKEN", "ambient-secret")
            .env_remove("JIRA_CLOUD_ID")
            .args(args)
            .arg("--json");
        for name in ["PROFILE", "PROJECT"] {
            cmd.env(
                format!("{name}_SITE"),
                format!("https://{}.atlassian.net", name.to_ascii_lowercase()),
            )
            .env(format!("{name}_EMAIL"), format!("{name}@fixture.invalid"))
            .env(format!("{name}_TOKEN"), format!("{name}-secret"));
        }
        for key in ["NO_GH_FOR_REPO", "NO_GL_FOR_REPO", "NO_LINEAR_FOR_REPO"] {
            cmd.env_remove(key);
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(if ok { &out.stdout } else { &out.stderr }).unwrap()
    };
    let path = repo.to_str().unwrap();
    for p in [&repo, &other] {
        run(dir, &["repo", "add", "--path", p.to_str().unwrap()], true);
    }
    for (name, prefix) in [("profile", "PROFILE"), ("repo-account", "PROJECT")] {
        run(
            dir,
            &[
                "account",
                "set",
                "jira",
                name,
                "--site-env",
                &format!("{prefix}_SITE"),
                "--email-env",
                &format!("{prefix}_EMAIL"),
                "--token-env",
                &format!("{prefix}_TOKEN"),
            ],
            true,
        );
    }
    let bind = ["account", "select", "jira", "repo-account", "--repo", path];
    run(dir, &bind, true);
    run(dir, &["account", "select", "jira", "profile"], true);
    let site = |cwd: &Path, args: &[&str]| {
        let mut argv = vec!["jira", "connection"];
        argv.extend_from_slice(args);
        run(cwd, &argv, true)["result"]["connection"]["site"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(site(&repo, &[]), "https://project.atlassian.net");
    assert_eq!(site(&subdir, &[]), "https://project.atlassian.net");
    assert_eq!(site(&other, &[]), "https://profile.atlassian.net");
    assert_eq!(
        site(dir, &["--worktree", linked.to_str().unwrap()]),
        "https://project.atlassian.net"
    );
    assert_eq!(
        site(&repo, &["--worktree", other.to_str().unwrap()]),
        "https://profile.atlassian.net"
    );
    run(&repo, &["jira", "connection", "--site", "profile"], false);
    run(dir, &["account", "remove", "jira", "repo-account"], false);
    run(
        dir,
        &["account", "select", "jira", "unknown", "--repo", path],
        false,
    );
    let before = fs::read_to_string(catalog.join("projects.json")).unwrap();
    assert!(!before.contains("-secret") && !before.contains("@fixture.invalid"));
    let imitation = dir.join("imitation");
    fs::create_dir(&imitation).unwrap();
    fs::copy(linked.join(".git"), imitation.join(".git")).unwrap();
    run(&imitation, &["jira", "connection"], false);
    let nested = repo.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "main"]);
    assert_eq!(site(&nested, &[]), "https://profile.atlassian.net");
    run(
        dir,
        &[
            "worktree",
            "archive",
            "--worktree",
            linked.to_str().unwrap(),
        ],
        true,
    );
    run(
        dir,
        &[
            "worktree",
            "restore",
            "--worktree",
            linked.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(site(&subdir, &[]), "https://project.atlassian.net");
    for (service, key, origin, command) in [
        (
            "github",
            "NO_GH_FOR_REPO",
            "https://github.com/example/repo",
            vec!["pr", "list"],
        ),
        (
            "gitlab",
            "NO_GL_FOR_REPO",
            "https://gitlab.com/example/repo",
            vec!["gitlab", "mr", "list"],
        ),
        (
            "linear",
            "NO_LINEAR_FOR_REPO",
            "",
            vec!["linear", "team", "list"],
        ),
    ] {
        if !origin.is_empty() {
            git(&repo, &["config", "remote.origin.url", origin]);
        }
        run(
            dir,
            &[
                "account",
                "set",
                service,
                "repo-account",
                "--token-env",
                key,
            ],
            true,
        );
        run(
            dir,
            &["account", "select", service, "repo-account", "--repo", path],
            true,
        );
        let failure = run(&subdir, &command, false);
        assert!(failure["error"]["message"].as_str().unwrap().contains(key));
    }
    run(
        dir,
        &["account", "select", "jira", "--default", "--repo", path],
        true,
    );
    assert_eq!(site(&subdir, &[]), "https://profile.atlassian.net");
    run(dir, &bind, true);
    run(dir, &["repo", "remove", "--repo", path], true);
    run(dir, &["repo", "add", "--path", path], true);
    assert_eq!(site(&repo, &[]), "https://profile.atlassian.net");
    let list = run(dir, &["account", "list"], true);
    for service in ["github", "gitlab", "linear", "jira"] {
        assert!(
            list["result"]["accounts"][service]
                .get("repositories")
                .is_none()
        );
    }
    run(dir, &["account", "remove", "jira", "repo-account"], true);
    run(dir, &["account", "select", "jira", "--default"], true);
    assert_eq!(site(&repo, &[]), "https://ambient.atlassian.net");
}

#[test]
fn gitlab_credentials_stay_with_the_selected_named_host_and_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let profile = tmp.path().join("ruca-profile");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "fixture",
    ]);
    git(&[
        "remote",
        "add",
        "origin",
        "git@code.corp.invalid:source/project.git",
    ]);
    let run = |dir: &std::path::Path, args: &[&str], token: bool, ok: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca"));
        cmd.current_dir(dir)
            .env("RUCA_HOME", &profile)
            .env("GITLAB_TOKEN", "ambient-canary")
            .env_remove("SCOPED_GITLAB_FIXTURE_TOKEN");
        if token {
            cmd.env("SCOPED_GITLAB_FIXTURE_TOKEN", "selected-canary");
        }
        let out = cmd.args(args).arg("--json").output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), ok, "{text} {err}");
        assert!(
            ![text.as_str(), err.as_str()]
                .iter()
                .any(|s| s.contains("ambient-canary") || s.contains("selected-canary"))
        );
        serde_json::from_str::<Value>(if ok { &text } else { &err }).unwrap()
    };
    let path = repo.to_str().unwrap();
    run(&repo, &["repo", "add", "--path", path], false, true);
    run(
        &repo,
        &[
            "account",
            "set",
            "gitlab",
            "corporate",
            "--token-env",
            "SCOPED_GITLAB_FIXTURE_TOKEN",
            "--gitlab-host",
            "code.corp.invalid:8443",
        ],
        false,
        true,
    );
    run(
        &repo,
        &["account", "select", "gitlab", "corporate", "--repo", path],
        false,
        true,
    );
    let error = |v: Value| v["error"]["message"].as_str().unwrap().to_owned();
    assert!(
        error(run(
            &repo,
            &["gitlab", "--host", "gitlab.com", "labels"],
            true,
            false
        ))
        .contains("does not match")
    );
    assert!(
        error(run(&repo, &["gitlab", "issue", "list"], false, false))
            .contains("SCOPED_GITLAB_FIXTURE_TOKEN")
    );
    assert!(
        error(run(
            &repo,
            &[
                "gitlab",
                "--project-ref",
                "https://elsewhere.invalid/fork/project",
                "labels"
            ],
            true,
            false
        ))
        .contains("selected GitLab instance")
    );
    git(&[
        "remote",
        "set-url",
        "origin",
        "https://gitlab.com/fork/project.git",
    ]);
    assert!(error(run(&repo, &["gitlab", "labels"], true, false)).contains("Git origin"));
    // A repository binding is local to that registered project. An outside process remains on GitLab.com.
    assert!(
        error(run(
            tmp.path(),
            &["gitlab", "rate-limit", "--host", "code.corp.invalid:8443"],
            true,
            false
        ))
        .contains("does not match")
    );
    run(
        tmp.path(),
        &["account", "select", "gitlab", "corporate"],
        false,
        true,
    );
    assert!(
        error(run(
            tmp.path(),
            &["gitlab", "rate-limit", "--host", "code.corp.invalid:8443"],
            false,
            false
        ))
        .contains("SCOPED_GITLAB_FIXTURE_TOKEN")
    );
    let catalog = fs::read_to_string(profile.join("projects.json")).unwrap();
    assert!(catalog.contains("code.corp.invalid:8443"));
    assert!(!catalog.contains("canary"));
}
