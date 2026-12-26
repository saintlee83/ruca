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

#[cfg(unix)]
#[test]
fn an_origin_on_github_is_known_by_the_owners_ssh_and_git_settings_without_starting_anything() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let checkout = dir.path().join("repo");
    let started = dir.path().join("started");
    fs::create_dir_all(home.join(".ssh/more")).unwrap();
    fs::create_dir(&checkout).unwrap();
    let start = format!("touch '{}'", started.display());
    fs::write(
        home.join(".ssh/config"),
        format!(
            "Include more/*\nMatch exec \"{start}\"\n IdentityFile none\n\
             Host github-*\n User git\n ProxyCommand {start}\nHost github-lab\n HostName github.com.invalid\n"
        ),
    )
    .unwrap();
    fs::write(
        home.join(".ssh/more/work"),
        "Host github-work\n HostName github.com\n",
    )
    .unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[url \"git@github-work:\"]\n insteadOf = work:\n[url \"https://github.com/\"]\n insteadOf = gh:\n",
    )
    .unwrap();
    let command = |program: &str| {
        let mut command = Command::new(program);
        command
            .current_dir(&checkout)
            .env("HOME", &home)
            .env("RUCA_HOME", dir.path().join("profile"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("XDG_CONFIG_HOME");
        command
    };
    let git = |args: &[&str]| {
        assert!(command("git").args(args).status().unwrap().success());
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["remote", "add", "origin", "none"]);
    git(&["config", "core.sshCommand", &start]);
    let ruca = |args: &[&str]| {
        command(env!("CARGO_BIN_EXE_ruca"))
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    let path = checkout.to_str().unwrap();
    assert!(ruca(&["repo", "add", "--path", path]).status.success());
    let source = |address: &str| {
        git(&["remote", "set-url", "origin", address]);
        ruca(&["issue", "--worktree", path, "work-item", "source"])
    };
    for address in [
        "git@github-work:team/project.git",
        "work:team/project",
        "gh:team/project.git",
        "https://someone:ghp_secret@github.com/team/project.git",
        "ssh://git@ssh.github.com:443/team/project.git",
    ] {
        let out = source(address);
        let told = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{address}: {told}");
        assert!(!told.contains("secret") && !told.contains("someone"));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            value["result"]["workItems"]["repository"], "team/project",
            "{address}"
        );
    }
    for address in [
        "git@github-lab:team/project.git",
        "git@github-home:team/project.git",
        "https://someone:ghp_secret@github-work/team/project.git",
        "https://github.com:ghp_secret@github.com.invalid/team/project.git",
    ] {
        let out = source(address);
        let told = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{address}");
        assert!(told.contains("needs a GitHub.com origin remote"), "{told}");
        // What to do is only said where it can help.
        let alias = address.starts_with("git@");
        assert_eq!(told.contains("in ~/.ssh/config"), alias, "{told}");
        assert!(!told.contains("secret") && !told.contains("someone"));
    }
    assert!(!started.exists());
}
