use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Repo {
    _tmp: TempDir,
    root: PathBuf,
    local: PathBuf,
    origin: PathBuf,
}
fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn git(path: &Path, args: &[&str]) -> String {
    success(
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .output()
            .unwrap(),
    )
}
fn commit(p: &Path, text: &str) -> String {
    fs::write(p.join("file"), text).unwrap();
    git(p, &["add", "file"]);
    git(
        p,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            text,
        ],
    );
    git(p, &["rev-parse", "HEAD"])
}
impl Repo {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_owned();
        let local = root.join("local");
        let origin = root.join("fork.git");
        fs::create_dir(&local).unwrap();
        git(
            &root,
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
        );
        git(&local, &["init", "-b", "main"]);
        commit(&local, "base");
        git(
            &local,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&local, &["push", "-u", "origin", "main"]);
        let repo = Self {
            _tmp: tmp,
            root,
            local,
            origin,
        };
        success(
            repo.cli()
                .args(["repo", "add", "--path"])
                .arg(&repo.local)
                .output()
                .unwrap(),
        );
        repo
    }
    fn cli(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ruca"));
        c.current_dir(&self.local)
            .env("RUCA_HOME", self.root.join("profile"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_ALLOW_PROTOCOL", "file:ssh");
        #[cfg(unix)]
        if self.root.join("fixture-ssh").is_file() {
            c.env("GIT_SSH", self.root.join("fixture-ssh"))
                .env("GIT_SSH_VARIANT", "simple")
                .env("UPSTREAM_FIXTURE", self.root.join("upstream.git"));
        }
        c
    }
    fn run(&self, args: &[&str]) -> Output {
        self.cli()
            .args(["--json", "git"])
            .args(args)
            .output()
            .unwrap()
    }
    fn result(&self, args: &[&str]) -> Value {
        serde_json::from_str::<Value>(&success(self.run(args))).unwrap()["result"].clone()
    }
}

#[test]
fn registered_remote_fetch_pull_publish_lease_and_literal_arguments() {
    let repo = Repo::new();
    let local = &repo.local;
    let other = repo.root.join("second");
    git(
        &repo.root,
        &[
            "clone",
            repo.origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    let second = commit(&other, "second");
    git(&other, &["push"]);
    assert_eq!(repo.result(&["fetch"])["git"]["remote"], "origin");
    assert_ne!(git(local, &["rev-parse", "HEAD"]), second);
    repo.result(&["pull", "--ff-only"]);
    assert_eq!(git(local, &["rev-parse", "HEAD"]), second);
    git(local, &["checkout", "-qb", "topic"]);
    let new = commit(local, "a topic");
    repo.result(&["push", "--remote", "origin", "--branch", "feature/one"]);
    assert_eq!(git(&repo.origin, &["rev-parse", "feature/one"]), new);
    assert_eq!(
        git(local, &["config", "--get", "branch.topic.merge"]),
        "refs/heads/feature/one"
    );
    // A changed remote fails the exact lease even if the caller requests a force push.
    git(&other, &["push", "origin", "HEAD:refs/heads/feature/other"]);
    git(&other, &["fetch", "origin", "feature/one"]);
    git(&other, &["checkout", "--detach", "FETCH_HEAD"]);
    let newer = commit(&other, "foreign update");
    git(&other, &["push", "origin", "HEAD:refs/heads/feature/one"]);
    let topic = ["push", "--remote", "origin", "--branch", "feature/one"];
    for (args, sentence, git) in [
        (&topic[..], "so the push was rejected.", "(fetch first)"),
        (
            &[&topic[..], &["--force-with-lease"]].concat(),
            "so nothing was replaced.",
            "(stale info)",
        ),
    ] {
        let refused = repo.run(args);
        assert!(!refused.status.success());
        let refused = String::from_utf8_lossy(&refused.stderr);
        assert!(
            refused.contains(sentence) && refused.contains(git),
            "{refused}"
        );
    }
    assert_eq!(git(&repo.origin, &["rev-parse", "feature/one"]), newer);
    repo.result(&["fetch", "--remote", "origin"]);
    repo.result(&[
        "push",
        "--remote",
        "origin",
        "--branch",
        "feature/one",
        "--force-with-lease",
    ]);
    assert_eq!(git(&repo.origin, &["rev-parse", "feature/one"]), new);
    for args in [
        &["fetch", "--remote=--help"][..],
        &["pull", "--remote", "missing"],
        &["push", "--remote", "origin", "--branch=main:other"],
    ] {
        assert!(!repo.run(args).status.success());
    }
    git(local, &["remote", "add", "helper", "ext::invalid"]);
    assert!(!repo.run(&["fetch", "--remote", "helper"]).status.success());
    assert!(
        !repo
            .cli()
            .current_dir(&other)
            .args(["git", "fetch"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn source_links_use_published_revisions_and_do_not_expose_credentials() {
    let repo = Repo::new();
    let local = &repo.local;
    let oid = git(local, &["rev-parse", "HEAD"]);
    for (url, base, file, anchor, commit_path) in [
        (
            "https://user:unused@github.com/demo/repo.git",
            "https://github.com/demo/repo",
            "blob",
            "#L2-L4",
            "commit",
        ),
        (
            "git+ssh://git@SSH.GITHUB.COM:443/team/%72epo.GIT",
            "https://github.com/team/repo",
            "blob",
            "#L2-L4",
            "commit",
        ),
        (
            "GITLAB:team/sub%2Dgroup/tools.GiT",
            "https://gitlab.com/team/sub-group/tools",
            "-/blob",
            "#L2-4",
            "-/commit",
        ),
        (
            "ssh://git@altssh.gitlab.com:443/team/sub/repo.git",
            "https://gitlab.com/team/sub/repo",
            "-/blob",
            "#L2-4",
            "-/commit",
        ),
        (
            "git@bitbucket.org:team/repo.git",
            "https://bitbucket.org/team/repo",
            "src",
            "#a%20%23.txt-2:4",
            "commits",
        ),
    ] {
        git(local, &["remote", "set-url", "origin", url]);
        assert_eq!(
            repo.result(&["remote-commit-url", &oid])["url"],
            format!("{base}/{commit_path}/{oid}")
        );
        assert_eq!(
            repo.result(&[
                "remote-file-url",
                "docs/a #.txt",
                "--line",
                "2",
                "--end-line",
                "4"
            ])["url"],
            format!("{base}/{file}/{oid}/docs/a%20%23.txt{anchor}")
        );
    }
    commit(local, "not pushed");
    assert!(
        repo.result(&["remote-file-url", "file"])["url"]
            .as_str()
            .unwrap()
            .contains("/main/")
    );
    git(
        local,
        &[
            "remote",
            "set-url",
            "origin",
            "https://gitlab.com.other.invalid/team/repo",
        ],
    );
    assert!(repo.result(&["remote-commit-url", &oid])["url"].is_null());
    for unsafe_slug in ["a/%2Fother", "a/%00repo", "a/%5Cother", "a/%2e%2e"] {
        git(
            local,
            &[
                "remote",
                "set-url",
                "origin",
                &format!("git@github.com:{unsafe_slug}"),
            ],
        );
        assert!(repo.result(&["remote-commit-url", &oid])["url"].is_null());
    }
    for val in ["../file", ".git/config", "/outside"] {
        assert!(!repo.run(&["remote-file-url", val]).status.success());
    }
}

#[cfg(unix)]
#[test]
fn fork_sync_verifies_github_identity_and_advances_only_the_remote_default_branch() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    let run =
        || repo.result(&["fork-sync", "--expected-upstream", "Upstream/Repo"])["forkSync"].clone();
    let base = git(&repo.local, &["rev-parse", "HEAD"]);
    assert_eq!(run()["reason"], "missing-upstream");
    let upstream = repo.root.join("upstream.git");
    git(
        &repo.root,
        &[
            "clone",
            "--bare",
            repo.origin.to_str().unwrap(),
            upstream.to_str().unwrap(),
        ],
    );
    let writer = repo.root.join("writer");
    git(
        &repo.root,
        &[
            "clone",
            upstream.to_str().unwrap(),
            writer.to_str().unwrap(),
        ],
    );
    let ssh = repo.root.join("fixture-ssh");
    fs::write(
        &ssh,
        "#!/bin/sh\nexec git-upload-pack \"$UPSTREAM_FIXTURE\"\n",
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        &repo.local,
        &["remote", "add", "upstream", "git@github.com:wrong/repo.git"],
    );
    assert_eq!(run()["reason"], "upstream-mismatch");
    git(
        &repo.local,
        &[
            "remote",
            "set-url",
            "upstream",
            "git@github.com:upstream/repo.git",
        ],
    );
    assert_eq!(run()["status"], "up-to-date");
    let advanced = commit(&writer, "from upstream");
    git(&writer, &["push"]);
    let sync = run();
    assert_eq!(sync["status"], "synced", "{sync}");
    assert_eq!(sync["behind"], 1);
    assert_eq!(git(&repo.origin, &["rev-parse", "main"]), advanced);
    assert_eq!(git(&repo.local, &["rev-parse", "HEAD"]), base);
    let other = repo.root.join("forked");
    git(
        &repo.root,
        &[
            "clone",
            repo.origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    let diverged = commit(&other, "fork work");
    git(&other, &["push"]);
    assert_eq!(run()["reason"], "diverged");
    // Nor is it overwritten if this repository pretends that upstream has it.
    let newer = commit(&writer, "more from upstream");
    git(&writer, &["push"]);
    assert_eq!(run()["reason"], "diverged");
    git(&repo.local, &["replace", "--graft", &newer, &diverged]);
    assert_eq!(run()["reason"], "diverged");
    git(&repo.local, &["replace", "-d", &newer]);
    let info = repo.local.join(".git/info");
    fs::create_dir_all(&info).unwrap();
    fs::write(info.join("grafts"), format!("{newer} {diverged}\n")).unwrap();
    assert_eq!(run()["reason"], "diverged");
    assert_eq!(git(&repo.origin, &["rev-parse", "main"]), diverged);
}

#[test]
fn discard_restores_only_selected_index_contents_and_at_risk_compares_the_main_checkout() {
    let repo = Repo::new();
    let managed = repo.root.join("profile/worktrees/side");
    fs::create_dir_all(managed.parent().unwrap()).unwrap();
    git(
        &repo.local,
        &["worktree", "add", "-b", "side", managed.to_str().unwrap()],
    );
    let cli = |args: &[&str]| {
        repo.cli()
            .current_dir(&managed)
            .args(["--json", "git"])
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(managed.join("file"), "staged").unwrap();
    git(&managed, &["add", "file"]);
    fs::write(managed.join("file"), "working").unwrap();
    fs::write(managed.join("literal[X].tmp"), "temporary").unwrap();
    fs::write(managed.join("literalX.tmp"), "keep").unwrap();
    success(cli(&["discard", "file", "literal[X].tmp"]));
    assert_eq!(fs::read_to_string(managed.join("file")).unwrap(), "staged");
    assert!(managed.join("literalX.tmp").exists());
    assert!(!managed.join("literal[X].tmp").exists());
    let nested = managed.join("existing/private");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("keep"), "safe").unwrap();
    success(
        repo.cli()
            .args(["repo", "add", "--kind", "folder", "--path"])
            .arg(&nested)
            .output()
            .unwrap(),
    );
    fs::write(managed.join("file"), "keep on failed validation").unwrap();
    for target in ["existing", "existing/private/keep", ".git", "../other"] {
        assert!(!cli(&["discard", "file", target]).status.success());
    }
    assert!(nested.join("keep").exists());
    assert_eq!(
        fs::read_to_string(managed.join("file")).unwrap(),
        "keep on failed validation"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&nested, managed.join("linked")).unwrap();
        assert!(!cli(&["discard", "linked/keep"]).status.success());
        success(cli(&["discard", "linked"]));
        assert!(nested.join("keep").exists());
    }
    for p in [&repo.local, &managed] {
        fs::write(
            p.join(".gitignore"),
            ".env*\nnotes/\nnode_modules/\n*.log\n",
        )
        .unwrap();
        fs::write(p.join(".env.identical"), "saved").unwrap();
        fs::create_dir(p.join("notes")).unwrap();
        fs::write(p.join("notes/kept"), "same").unwrap();
    }
    fs::write(managed.join(".env.private"), "unique").unwrap();
    fs::write(managed.join("notes/draft"), "unique").unwrap();
    fs::create_dir(managed.join("node_modules")).unwrap();
    fs::write(managed.join("node_modules/cache"), "disposable").unwrap();
    fs::write(managed.join("session.log"), "disposable").unwrap();
    let result: Value = serde_json::from_str(&success(cli(&["at-risk-local-files"]))).unwrap();
    let risk = &result["result"]["atRiskLocalFiles"];
    assert_eq!(risk["complete"], true, "{risk}");
    assert_eq!(risk["count"], 2);
    assert_eq!(risk["paths"], serde_json::json!([".env.private", "notes/"]));
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        fs::write(managed.join(".env.back"), "only here").unwrap();
        symlink(
            ruca_workspace::canonical_path(&managed.join(".env.back")).unwrap(),
            repo.local.join(".env.back"),
        )
        .unwrap();
        fs::write(managed.join(".env.copy"), "saved").unwrap();
        symlink(".env.identical", repo.local.join(".env.copy")).unwrap();
        let classified: Value =
            serde_json::from_str(&success(cli(&["at-risk-local-files"]))).unwrap();
        let at_risk = &classified["result"]["atRiskLocalFiles"];
        assert_eq!(at_risk["complete"], true);
        assert!(
            at_risk["paths"]
                .as_array()
                .unwrap()
                .contains(&Value::from(".env.back"))
        );
        assert!(
            !at_risk["paths"]
                .as_array()
                .unwrap()
                .contains(&Value::from(".env.copy"))
        );
    }
}

#[test]
fn submodule_status_expands_the_commit_range_and_unstaged_inner_changes() {
    let repo = Repo::new();
    let source = repo.root.join("inner");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-b", "main"]);
    commit(&source, "first module");
    git(
        &repo.local,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            source.to_str().unwrap(),
            "modules/example",
        ],
    );
    git(
        &repo.local,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "add module",
        ],
    );
    let sub = repo.local.join("modules/example");
    commit(&sub, "new pointer");
    fs::write(sub.join("draft"), "draft").unwrap();
    let parent_stats = || {
        repo.result(&["status", "--submodule", "modules/example", "--line-stats"])["status"]["entries"].clone()
    };
    let parent = parent_stats();
    let change = parent
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "modules/example")
        .unwrap();
    assert_eq!(change["area"], "unstaged");
    assert_eq!(
        change["submodule"],
        serde_json::json!({"commitChanged":true,"trackedChanges":false,"untrackedChanges":true})
    );
    assert_eq!(change["added"], 1);
    let base = git(&repo.local, &["rev-parse", "HEAD"]);
    let ranged = || {
        repo.result(&[
            "status",
            "--submodule",
            "modules/example",
            "--branch-line-total-merge-base",
            &base,
        ])["status"]["branchLineTotal"]
            .clone()
    };
    assert_eq!(
        git(
            &repo.local,
            &["diff", "-M", "--numstat", &base, "--", "modules/example"]
        ),
        "1\t1\tmodules/example"
    );
    assert_eq!(ranged()["added"], 1);
    assert_eq!(ranged()["removed"], 1);
    let working = repo.result(&["submodule-status", "modules/example"]);
    let detail = &working["submoduleStatus"];
    assert_eq!(detail["head"], git(&sub, &["rev-parse", "HEAD"]));
    assert_eq!(detail["branch"], git(&sub, &["branch", "--show-current"]));
    assert!(detail["upstreamStatus"]["hasUpstream"].is_boolean());
    let entries = detail["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == "file" && e["area"] == "unstaged" && e["status"] == "modified")
    );
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == "draft" && e["area"] == "untracked")
    );
    git(&repo.local, &["add", "modules/example"]);
    let parent = parent_stats();
    assert_eq!(ranged()["added"], 1);
    assert_eq!(ranged()["removed"], 1);
    let link = parent
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["area"] == "staged" && r["path"] == "modules/example")
        .unwrap();
    assert_eq!(
        link["submodule"],
        serde_json::json!({"commitChanged":false,"trackedChanges":false,"untrackedChanges":true})
    );
    git(&repo.local, &["config", "submodule.recurse", "true"]);
    assert!(
        parent_stats()
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r.get("submodule").is_some())
            .all(|r| r["submodule"]["restoreRecurses"] == true)
    );
    let staged = repo.result(&["submodule-status", "modules/example", "--staged"]);
    let entries = staged["submoduleStatus"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["path"], "file");
    assert!(entries[0]["added"].is_u64() && entries[0]["removed"].is_u64());
    assert!(staged["submoduleStatus"].get("head").is_none());
    for path in ["modules", "../inner", ".git", "file"] {
        assert!(!repo.run(&["submodule-status", path]).status.success());
    }
    git(
        &repo.local,
        &["rm", "-q", "--cached", "-f", "modules/example"],
    );
    git(
        &repo.local,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub.to_str().unwrap(),
            "modules/other",
        ],
    );
    let both = || {
        repo.result(&[
            "status",
            "--submodule",
            "modules/example",
            "--submodule",
            "modules/other",
            "--branch-line-total-merge-base",
            &base,
        ])["status"]
            .clone()
    };
    let other = repo.local.join("modules/other");
    let measured = git(&repo.local, &["diff", "-M", "--numstat", &base]);
    assert!(
        measured.lines().any(|s| s == "0\t1\tmodules/example")
            && measured.lines().any(|s| s == "1\t0\tmodules/other")
    );
    assert_eq!(both()["branchLineTotal"]["removed"], 1);
    let old_tip = git(&source, &["rev-parse", "HEAD"]);
    let new_tip = git(&sub, &["rev-parse", "HEAD"]);
    let has_rename = || {
        git(&repo.local, &["diff", "-M", "--name-status", &base])
            .lines()
            .any(|s| s.starts_with("R100\t"))
    };
    git(&other, &["checkout", "-q", &old_tip]);
    assert!(!has_rename());
    assert_eq!(both()["branchLineTotal"]["removed"], 1);
    git(&repo.local, &["add", "modules/other"]);
    assert!(has_rename());
    assert_eq!(both()["branchLineTotal"]["removed"], 0);
    git(&other, &["checkout", "-q", &new_tip]);
    assert!(!has_rename());
    assert_eq!(both()["branchLineTotal"]["removed"], 1);
}

#[test]
fn conflict_operation_reads_the_selected_linked_checkout() {
    let repo = Repo::new();
    let linked = repo.root.join("linked");
    git(&repo.local, &["config", "user.name", "Fixture"]);
    git(
        &repo.local,
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(
        &repo.local,
        &["worktree", "add", "-b", "topic", linked.to_str().unwrap()],
    );
    commit(&linked, "topic change");
    let tip = commit(&repo.local, "main change");
    let query = |path: &Path| {
        repo.result(&["--worktree", path.to_str().unwrap(), "conflict-operation"])["git"].clone()
    };
    for (cmd, arg) in [
        ("merge", "main"),
        ("rebase", "main"),
        ("cherry-pick", &tip),
        ("revert", &tip),
    ] {
        let fail = Command::new("git")
            .arg("-C")
            .arg(&linked)
            .args([cmd, arg])
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        assert!(!fail.status.success(), "{cmd}");
        assert_eq!(query(&linked), cmd);
        assert_eq!(query(&repo.local), "unknown");
        git(&linked, &[cmd, "--abort"]);
        assert_eq!(query(&linked), "unknown");
    }
    // A stopped `git am` stays on its branch, so Git would push and pull a part of the patches.
    let patch = repo.root.join("main.patch");
    fs::write(
        &patch,
        git(&repo.local, &["format-patch", "-1", "--stdout", &tip]) + "\n",
    )
    .unwrap();
    let am = Command::new("git")
        .arg("-C")
        .arg(&linked)
        .args(["am", "-3"])
        .arg(&patch)
        .output()
        .unwrap();
    assert!(!am.status.success());
    assert_eq!(query(&linked), "git am");
    assert_eq!(query(&repo.local), "unknown");
    for command in [&["push"][..], &["pull"], &["commit", "-m", "mine"]] {
        let out = repo.run(&[&["--worktree", linked.to_str().unwrap()][..], command].concat());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            error.contains("Finish or abort the git am in progress before"),
            "{command:?}: {error}"
        );
    }
    git(&linked, &["am", "--abort"]);
    assert_eq!(query(&linked), "unknown");
}

#[test]
#[cfg(unix)]
fn concurrent_ruca_mutations_are_observable_per_worktree_until_completion_or_process_exit() {
    use std::{
        os::unix::fs::PermissionsExt,
        thread,
        time::{Duration, Instant},
    };
    let repo = Repo::new();
    let linked = repo.root.join("linked");
    git(
        &repo.local,
        &["worktree", "add", "-b", "topic", linked.to_str().unwrap()],
    );
    let active = |path: &Path| {
        repo.result(&["--worktree",path.to_str().unwrap(),"mutation-in-flight"])["git"]["inFlight"].as_bool().unwrap()
    };
    fs::write(repo.local.join(".git/index.lock"), "external git lock").unwrap();
    assert!(!active(&repo.local));
    assert!(!repo.root.join("profile/git-activity").exists());
    fs::remove_file(repo.local.join(".git/index.lock")).unwrap();

    let bin = repo.root.join("bin");
    fs::create_dir(&bin).unwrap();
    let shim = bin.join("git");
    fs::write(
        &shim,
        r#"#!/bin/sh
if [ "$3" = --literal-pathspecs ] && [ "$4" = add ]; then
    touch "$HOLD.started"
    count=0
    while [ ! -f "$HOLD.release" ]; do
        count=$((count + 1))
        [ "$count" -lt 1500 ] || exit 43
        sleep .02
    done
    [ "$(cat "$HOLD.release")" = commit ] || exit 44
fi
exec "$REAL_GIT" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
    let real_git = success(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap(),
    );
    let search = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let start = |worktree: &Path, tag: &str| {
        let child = repo
            .cli()
            .env("PATH", &search)
            .env("REAL_GIT", &real_git)
            .env("HOLD", repo.root.join(tag))
            .args([
                "git",
                "--worktree",
                worktree.to_str().unwrap(),
                "stage",
                "file",
            ])
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        while !repo.root.join(format!("{tag}.started")).is_file() {
            assert!(Instant::now() < until, "mutation did not reach Git");
            thread::sleep(Duration::from_millis(20));
        }
        child
    };
    let mut first = start(&repo.local, "first");
    let mut second = start(&repo.local, "second");
    let mut third = start(&linked, "third");
    assert!(active(&repo.local));
    assert!(active(&linked));
    fs::write(repo.root.join("first.release"), "commit").unwrap();
    assert!(first.wait().unwrap().success());
    assert!(active(&repo.local));
    second.kill().unwrap();
    second.wait().unwrap();
    assert!(!active(&repo.local));
    fs::write(repo.root.join("second.release"), "abort").unwrap();
    assert!(active(&linked));
    fs::write(repo.root.join("third.release"), "commit").unwrap();
    assert!(third.wait().unwrap().success());
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| assert!(!active(&linked)));
        }
    });
}

#[test]
fn resolves_only_the_selected_live_merge_entry_and_preserves_another_writers_index_lock() {
    let repo = Repo::new();
    let linked = repo.root.join("linked");
    let special = if cfg!(unix) {
        ":(glob)-*?[a]\nfile"
    } else {
        "-[a] file.txt"
    };
    let all = [
        special, "second", "keep", "remove", "missing", "dir/file", "race", "stable",
    ];
    fs::create_dir(repo.local.join("dir")).unwrap();
    git(&repo.local, &["config", "user.name", "Fixture"]);
    git(
        &repo.local,
        &["config", "user.email", "fixture@example.invalid"],
    );
    for name in all {
        fs::write(repo.local.join(name), "base\n").unwrap();
    }
    git(&repo.local, &["add", "."]);
    git(&repo.local, &["commit", "-qm", "base files"]);
    git(
        &repo.local,
        &["worktree", "add", "-b", "other", linked.to_str().unwrap()],
    );
    for name in &all[..all.len() - 1] {
        fs::write(linked.join(name), "feature\n").unwrap();
    }
    git(&linked, &["commit", "-qam", "feature edits"]);
    for name in [special, "second", "dir/file"] {
        fs::write(repo.local.join(name), "main\n").unwrap();
    }
    for name in ["keep", "remove", "missing", "race"] {
        fs::remove_file(repo.local.join(name)).unwrap();
    }
    git(&repo.local, &["commit", "-qam", "main edits"]);
    assert!(
        !Command::new("git")
            .arg("-C")
            .arg(&linked)
            .args(["merge", "main"])
            .output()
            .unwrap()
            .status
            .success()
    );

    let resolve = |name, choice| {
        repo.run(&[
            "--worktree",
            linked.to_str().unwrap(),
            "resolve-conflict",
            "--resolution",
            choice,
            "--",
            name,
        ])
    };
    let unresolved = |name| {
        git(
            &linked,
            &["--literal-pathspecs", "ls-files", "--unmerged", "--", name],
        )
    };
    let other = unresolved("second");
    assert!(!other.is_empty());
    fs::write(linked.join("stable"), "another user staged this\n").unwrap();
    git(&linked, &["add", "stable"]);
    let staged_other = git(&linked, &["rev-parse", ":stable"]);
    fs::write(linked.join(special), "manual merge\n").unwrap();
    let lock = linked
        .join(git(&linked, &["rev-parse", "--git-path", "index"]))
        .with_file_name("index.lock");
    fs::write(&lock, b"another writer").unwrap();
    assert!(!resolve(special, "mark_resolved").status.success());
    assert_eq!(fs::read(&lock).unwrap(), b"another writer");
    fs::remove_file(lock).unwrap();
    assert!(!resolve(special, "keep_deletion").status.success());
    assert!(!resolve("dir", "mark_resolved").status.success());
    assert!(!resolve("stable", "keep_deletion").status.success());
    assert!(!resolve("keep", "mark_resolved").status.success());
    success(resolve(special, "mark_resolved"));
    assert_eq!(
        git(&linked, &["show", &format!(":{special}")]),
        "manual merge"
    );
    assert!(unresolved(special).is_empty());
    fs::write(linked.join(special), "a later edit\n").unwrap();
    assert!(!resolve(special, "mark_resolved").status.success());
    assert_eq!(
        git(&linked, &["show", &format!(":{special}")]),
        "manual merge"
    );
    fs::write(linked.join("keep"), "owner adjusted content\n").unwrap();
    success(resolve("keep", "keep_file"));
    assert_eq!(git(&linked, &["show", ":keep"]), "owner adjusted content");
    fs::remove_file(linked.join("missing")).unwrap();
    assert!(!resolve("missing", "keep_file").status.success());
    success(resolve("missing", "keep_deletion"));
    assert!(unresolved("missing").is_empty());

    #[cfg(unix)]
    {
        let outside = repo.root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), "unrelated").unwrap();
        fs::rename(linked.join("dir"), linked.join("saved-dir")).unwrap();
        std::os::unix::fs::symlink(&outside, linked.join("dir")).unwrap();
        assert!(!resolve("dir/file", "mark_resolved").status.success());
        fs::remove_file(linked.join("remove")).unwrap();
        std::os::unix::fs::symlink(outside.join("file"), linked.join("remove")).unwrap();
        success(resolve("remove", "keep_deletion"));
        assert_eq!(
            fs::read_to_string(outside.join("file")).unwrap(),
            "unrelated"
        );
    }
    #[cfg(not(unix))]
    success(resolve("remove", "keep_deletion"));
    assert!(linked.join("remove").symlink_metadata().is_err());
    assert!(git(&linked, &["ls-files", "--stage", "--", "remove"]).is_empty());
    let (kept, deleted) = std::thread::scope(|scope| {
        let keep = scope.spawn(|| resolve("race", "keep_file").status.success());
        let delete = scope.spawn(|| resolve("race", "keep_deletion").status.success());
        (keep.join().unwrap(), delete.join().unwrap())
    });
    assert_ne!(kept, deleted);
    assert!(unresolved("race").is_empty());
    assert_eq!(linked.join("race").exists(), kept);
    if kept {
        assert_eq!(git(&linked, &["show", ":race"]), "feature");
    } else {
        assert!(git(&linked, &["ls-files", "--stage", "--", "race"]).is_empty());
    }
    assert_eq!(unresolved("second"), other);
    assert_eq!(git(&linked, &["rev-parse", ":stable"]), staged_other);
    assert!(fs::read_dir(&linked).unwrap().all(|f| {
        !f.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".ruca-resolution-")
    }));
}

#[test]
fn stages_current_rebase_resolution_without_advancing_the_sequencer() {
    let repo = Repo::new();
    git(&repo.local, &["config", "user.name", "Fixture"]);
    git(
        &repo.local,
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(&repo.local, &["checkout", "-qb", "feature"]);
    commit(&repo.local, "one");
    git(&repo.local, &["checkout", "-q", "main"]);
    commit(&repo.local, "two");
    assert!(
        !Command::new("git")
            .arg("-C")
            .arg(&repo.local)
            .args(["rebase", "feature"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(repo.local.join("file"), "combined").unwrap();
    success(repo.run(&["resolve-conflict", "--resolution", "mark_resolved", "file"]));
    assert_eq!(git(&repo.local, &["show", ":file"]), "combined");
    assert_eq!(repo.result(&["conflict-operation"])["git"], "rebase");
    success(repo.run(&["sequencer", "rebase", "continue"]));
    assert_eq!(repo.result(&["conflict-operation"])["git"], "unknown");
}

#[test]
fn committed_blame_uses_the_head_blob_and_keeps_the_existing_working_blame() {
    let repo = Repo::new();
    let source = fs::read_to_string(repo.local.join("file")).unwrap();
    let head = git(&repo.local, &["rev-parse", "HEAD"]);
    fs::write(repo.local.join("file"), "working-only-change\n").unwrap();
    let committed = repo.result(&["blame", "file", "--committed"]);
    let result = &committed["blame"];
    assert_eq!(result["kind"], "ready");
    assert_eq!(result["headOid"], head);
    assert_eq!(result["headText"], source);
    assert_eq!(result["ranges"][0], 1);
    assert_eq!(result["commits"][0]["oid"], head);
    assert_eq!(
        repo.result(&["blame", "file", "--committed", "--known-head", &head])["blame"]["kind"],
        "unchanged"
    );
    assert_eq!(
        repo.result(&["blame", "missing", "--committed"])["blame"]["kind"],
        "untracked"
    );
    assert!(
        repo.result(&["blame", "file"])["blame"]["text"]
            .as_str()
            .unwrap()
            .contains("working-only-change")
    );
    for args in [
        vec!["blame", "file", "--committed", "--start", "1", "--end", "1"],
        vec!["blame", "file", "--known-head", &head],
        vec!["blame", "file", "--committed", "--known-head", "invalid"],
        vec!["blame", "../outside", "--committed"],
    ] {
        assert!(!repo.run(&args).status.success());
    }
}

#[test]
fn optional_status_counts_compare_the_selected_base_once_without_updating_the_index() {
    let fixture = Repo::new();
    let path = &fixture.local;
    let base = git(path, &["rev-parse", "HEAD"]);
    fs::write(path.join("file"), "stage\n").unwrap();
    git(path, &["add", "file"]);
    fs::write(path.join("file"), "work\nmore").unwrap();
    fs::create_dir(path.join("tests")).unwrap();
    fs::write(path.join("tests/check.rs"), "a\nlast").unwrap();
    fs::write(path.join("tests/check.snap"), "snap\n").unwrap();
    fs::write(path.join("binary"), b"a\0b").unwrap();
    let legacy = fixture.result(&["status"]);
    assert!(legacy.get("changes").is_some());
    let index = fs::read(path.join(".git/index")).unwrap();
    let view = fixture.result(&[
        "status",
        "--line-stats",
        "--branch-line-total-merge-base",
        &base,
    ]);
    let view = &view["status"];
    let row = |area, name| {
        view["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["area"] == area && v["path"] == name)
            .unwrap()
    };
    assert_eq!(row("staged", "file")["added"], 1);
    assert_eq!(row("staged", "file")["removed"], 1);
    assert_eq!(row("unstaged", "file")["added"], 2);
    assert_eq!(row("unstaged", "file")["removed"], 1);
    assert_eq!(row("untracked", "tests/check.rs")["added"], 2);
    assert!(row("untracked", "binary").get("added").is_none());
    assert_eq!(
        view["branchLineTotal"],
        serde_json::json!({"added":5, "removed":1, "test":{"added":2,"removed":0}, "generated":{"added":1,"removed":0}, "mergeBase":base})
    );
    assert_eq!(fs::read(path.join(".git/index")).unwrap(), index);
    assert!(!path.join(".git/index.lock").exists());
    let missing = fixture.result(&["status", "--branch-line-total-merge-base", "a567890"]);
    assert_eq!(missing["status"]["branchLineTotalUnavailable"], "a567890");
    assert!(
        !fixture
            .run(&["status", "--branch-line-total-merge-base", "HEAD^"])
            .status
            .success()
    );
}

#[cfg(unix)]
#[test]
fn structured_status_preserves_visible_rows_before_an_unrepresentable_path() {
    use std::os::unix::ffi::OsStrExt;
    let fixture = Repo::new();
    for n in ["a-visible", "z-later"] {
        fs::write(fixture.local.join(n), "data").unwrap();
    }
    // The index can record these names even on filesystems that reject them on disk.
    let oid = git(&fixture.local, &["rev-parse", "HEAD:file"]);
    let add_index_path = |name: &[u8]| {
        success(
            Command::new("git")
                .current_dir(&fixture.local)
                .args(["update-index", "--add", "--cacheinfo", "100644", &oid])
                .arg(std::ffi::OsStr::from_bytes(name))
                .output()
                .unwrap(),
        );
    };
    let private = fixture.local.join("hidden");
    fs::create_dir(&private).unwrap();
    add_index_path(b"hidden/m-name-\xff");
    success(
        fixture
            .cli()
            .args(["repo", "add", "--kind", "folder", "--path"])
            .arg(&private)
            .output()
            .unwrap(),
    );
    let baseline = fixture.result(&["status", "--line-stats"]);
    assert!(baseline["status"]["readError"].is_null());
    add_index_path(b"m-name-\xff");
    let result = fixture.result(&["status", "--line-stats"]);
    let view = &result["status"];
    assert!(
        view["readError"]
            .as_str()
            .is_some_and(|e| e.contains("UTF-8") && e.len() <= 1000)
    );
    assert!(view["upstreamStatus"].is_null());
    assert_eq!(
        view["entries"],
        serde_json::json!([{"path":"a-visible","area":"untracked","status":"untracked"}])
    );
    assert!(!view.to_string().contains("hidden"));
}

#[test]
fn a_push_into_the_original_project_has_to_name_it() {
    let repo = Repo::new();
    let upstream = repo.root.join("upstream.git");
    git(
        &repo.root,
        &["init", "--bare", "-b", "main", upstream.to_str().unwrap()],
    );
    let local = &repo.local;
    let address = upstream.to_str().unwrap();
    git(local, &["remote", "add", "upstream", address]);
    git(local, &["push", "-u", "upstream", "main"]);
    let new = commit(local, "mine");
    let refused = repo.run(&["push"]);
    assert!(!refused.status.success());
    let said = String::from_utf8_lossy(&refused.stderr).into_owned()
        + &String::from_utf8_lossy(&refused.stdout);
    assert!(said.contains("--remote upstream --branch main"), "{said}");
    assert_ne!(git(&upstream, &["rev-parse", "main"]), new);
    repo.result(&["push", "--remote", "upstream", "--branch", "main"]);
    assert_eq!(git(&upstream, &["rev-parse", "main"]), new);
}

/// The remote is as Ruca makes it for a pull request. Nothing here can reach GitHub.
#[test]
fn a_push_to_a_contributors_branch_has_to_name_it_and_is_checked_with_github() {
    let repo = Repo::new();
    let local = &repo.local;
    let address = "https://github.com/ada/app.git";
    git(local, &["remote", "add", "pr-7-ada", address]);
    for (key, value) in [
        ("remote.pr-7-ada.rucaPull", "team/app#7"),
        ("branch.main.remote", "pr-7-ada"),
        ("branch.main.pushRemote", "pr-7-ada"),
        ("branch.main.merge", "refs/heads/main"),
    ] {
        git(local, &["config", key, value]);
    }
    let refused = |args: &[&str]| {
        let mut push = repo.cli();
        push.args(["--json", "git", "push"]).args(args);
        for proxy in ["NO_PROXY", "no_proxy", "ALL_PROXY", "all_proxy"] {
            push.env_remove(proxy);
        }
        let out = push
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&[out.stderr, out.stdout].concat()).into_owned()
    };
    let said = refused(&[]);
    assert!(said.contains("main on pr-7-ada (ada/app), which"), "{said}");
    let named = ["--remote", "pr-7-ada", "--branch", "main"];
    assert!(said.contains(&named.join(" ")), "{said}");
    let said = refused(&named);
    assert!(said.contains("could not ask GitHub"), "{said}");
}
