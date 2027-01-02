use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[cfg(unix)]
#[path = "../../ruca-sessions/tests/fixtures/program.rs"]
mod program;

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ruca"))
        .current_dir(root)
        .env("RUCA_HOME", root.join("profile"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("empty-config"))
        .env("GIT_AUTHOR_NAME", "ruca test")
        .env("GIT_AUTHOR_EMAIL", "ruca@example.invalid")
        .env("GIT_COMMITTER_NAME", "ruca test")
        .env("GIT_COMMITTER_EMAIL", "ruca@example.invalid")
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}
fn ok(root: &Path, args: &[&str]) -> Value {
    let out = run(root, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"].clone()
}
#[test]
fn old_chat_inventory_keeps_the_empty_profile_absent_and_hides_unmanaged_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let read = || ok(root, &["cleanup", "old-chats"])["inventory"].clone();
    let empty = read();
    assert_eq!(
        empty["counts"],
        json!({"unregistered":0,"protected":0,"unknown":0})
    );
    assert!(!root.join("profile").exists());
    let cwd = root.join("private location");
    fs::create_dir(&cwd).unwrap();
    let chats = ruca_sessions::Store::at(&root.join("profile"))
        .unwrap()
        .chats()
        .unwrap();
    let id = chats
        .create(&cwd, ruca_sessions::chat::Provider::Claude)
        .unwrap();
    let result = read();
    assert_eq!(result["groups"], json!([{"reason":"recent","chats":1}]));
    assert!(!result.to_string().contains(&id.to_string()));
    assert!(!result.to_string().contains("private location"));
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "user.name=ruca",
            "-c",
            "user.email=user@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_numbered_review_fetches_only_its_head_before_creating_a_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    ok(root, &["repo", "create", "--path", "upstream"]);
    ok(
        root,
        &["repo", "clone", "--url", "upstream", "--path", "checkout"],
    );
    let source = root.join("upstream");
    let checkout = root.join("checkout");
    let original = git(&checkout, &["rev-parse", "HEAD"]);
    git(&source, &["commit", "--allow-empty", "-m", "review one"]);
    let pull = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["update-ref", "refs/pull/7/head", &pull]);
    git(&source, &["commit", "--allow-empty", "-m", "review two"]);
    let merge = git(&source, &["rev-parse", "HEAD"]);
    git(
        &source,
        &["update-ref", "refs/merge-requests/7/head", &merge],
    );
    git(&source, &["tag", "unrelated"]);
    let prepare = |kind| {
        ok(
            root,
            &[
                "review",
                "--worktree",
                "checkout",
                "prepare-base",
                kind,
                "7",
            ],
        )["base"]
            .clone()
    };
    let pr = prepare("pr");
    let mr = prepare("mr");
    assert_eq!(pr["commit"], pull);
    assert_eq!(mr["commit"], merge);
    assert_ne!(pr["reference"], mr["reference"]);
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), original);
    assert_eq!(git(&checkout, &["tag", "--list", "unrelated"]), "");
    assert!(!checkout.join(".git/FETCH_HEAD").exists());
    let created = ok(
        root,
        &[
            "worktree",
            "create",
            "--repo",
            "checkout",
            "--name",
            "review-seven",
            "--path",
            "review-seven",
            "--base",
            &pull,
        ],
    );
    assert_eq!(created["worktree"]["head"], pull);
    git(&source, &["update-ref", "refs/pull/7/head", &original]);
    assert_eq!(prepare("pr")["commit"], original);
    git(&source, &["update-ref", "-d", "refs/pull/7/head"]);
    assert!(
        !run(
            root,
            &[
                "review",
                "--worktree",
                "checkout",
                "prepare-base",
                "pr",
                "7"
            ]
        )
        .status
        .success()
    );
    assert_eq!(
        git(&checkout, &["rev-parse", mr["reference"].as_str().unwrap()]),
        merge
    );
    assert!(
        !run(
            root,
            &[
                "review",
                "--worktree",
                "checkout",
                "prepare-base",
                "mr",
                "0"
            ]
        )
        .status
        .success()
    );
}

#[test]
fn refreshing_a_creation_base_updates_only_the_requested_ref_and_keeps_an_offline_tip() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    ok(root, &["repo", "create", "--path", "publisher"]);
    ok(
        root,
        &["repo", "clone", "--url", "publisher", "--path", "checkout"],
    );
    let publish = root.join("publisher");
    let checkout = root.join("checkout");
    git(&publish, &["checkout", "-b", "ready"]);
    git(&publish, &["commit", "--allow-empty", "-m", "next"]);
    let tip = git(&publish, &["rev-parse", "HEAD"]);
    git(&publish, &["branch", "untouched"]);
    let before = git(&checkout, &["rev-parse", "HEAD"]);
    let fetch = |base| {
        ok(
            root,
            &[
                "worktree",
                "prepare-base",
                "--repo",
                "checkout",
                "--base",
                base,
                "--refresh",
            ],
        )["base"]
            .clone()
    };
    let reference = "refs/remotes/origin/ready";
    assert_eq!(
        fetch("origin/ready"),
        json!({"reference":reference,"commit":tip,"refresh":"fetched"})
    );
    assert!(git(&checkout, &["branch", "-r", "--list", "origin/untouched"]).is_empty());
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), before);
    git(
        &publish,
        &["commit", "--allow-empty", "-m", "another update"],
    );
    let tip = git(&publish, &["rev-parse", "HEAD"]);
    let created = ok(
        root,
        &[
            "worktree",
            "create",
            "--repo",
            "checkout",
            "--name",
            "inspect-ready",
            "--path",
            "review",
            "--base",
            "origin/ready",
            "--refresh-base",
        ],
    );
    assert_eq!(created["worktree"]["head"], tip);
    assert_eq!(git(&root.join("review"), &["rev-parse", "HEAD"]), tip);
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), before);
    git(
        &checkout,
        &["symbolic-ref", "refs/remotes/origin/HEAD", reference],
    );
    assert_eq!(fetch("origin/HEAD")["commit"], tip);
    assert_eq!(fetch(&before)["refresh"], "local");
    git(&checkout, &["branch", "origin/mine"]);
    assert_eq!(fetch("origin/mine")["reference"], "refs/heads/origin/mine");
    fs::rename(&publish, root.join("offline")).unwrap();
    assert_eq!(
        fetch(reference),
        json!({"reference":reference,"commit":tip,"refresh":"cached"})
    );
    assert!(
        !run(
            root,
            &[
                "worktree",
                "prepare-base",
                "--repo",
                "checkout",
                "--base",
                "origin/missing",
                "--refresh"
            ]
        )
        .status
        .success()
    );
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), before);
    let cached = run(
        root,
        &[
            "worktree",
            "create",
            "--repo",
            "checkout",
            "--name",
            "offline-review",
            "--path",
            "offline-review",
            "--base",
            "origin/ready",
            "--refresh-base",
        ],
    );
    assert!(
        cached.status.success() && String::from_utf8_lossy(&cached.stderr).contains("Using cached")
    );
    assert_eq!(
        git(&root.join("offline-review"), &["rev-parse", "HEAD"]),
        tip
    );
    assert!(
        !run(
            root,
            &[
                "worktree",
                "create",
                "--repo",
                "checkout",
                "--name",
                "absent",
                "--path",
                "absent",
                "--base",
                "origin/missing",
                "--refresh-base"
            ]
        )
        .status
        .success()
    );
    assert!(
        !root.join("absent").exists() && git(&checkout, &["branch", "--list", "absent"]).is_empty()
    );
}

#[test]
fn clone_destinations_report_conflicts_and_reuse_the_suggested_path() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let parent = home.join("projects");
    fs::create_dir(&parent).unwrap();
    let dest = parent.to_str().unwrap();
    let check = |url, extra: &[&str]| {
        let mut args = vec![
            "repo",
            "check-clone-target",
            "--url",
            url,
            "--destination",
            dest,
        ];
        args.extend_from_slice(extra);
        ok(home, &args)["target"].clone()
    };
    let git_url = "git@host.invalid:team/lib.git";
    assert_eq!(
        check(git_url, &[]),
        json!({"status":"free","folderName":"lib"})
    );
    fs::create_dir(parent.join("lib")).unwrap();
    assert_eq!(
        check(git_url, &[]),
        json!({"status":"taken","folderName":"lib","reason":"destination-exists","suggestedFolderName":"lib-team"})
    );
    fs::write(parent.join("lib-team"), "keep").unwrap();
    assert_eq!(
        check("https://example.invalid/team/lib.git?auth=private", &[])["suggestedFolderName"],
        "lib-2"
    );
    for i in 2..=21 {
        fs::create_dir(parent.join(format!("lib-{i}"))).unwrap();
    }
    assert!(check(git_url, &[])["suggestedFolderName"].is_null());
    assert_eq!(fs::read(parent.join("lib-team")).unwrap(), b"keep");
    fs::create_dir(home.join("team")).unwrap();
    ok(home, &["repo", "create", "--path", "team/own.git"]);
    let clone = [
        "repo",
        "clone",
        "--url",
        "team/own.git",
        "--destination",
        dest,
    ];
    assert_eq!(ok(home, &clone), ok(home, &clone));
    assert_eq!(check("team/own.git", &[])["status"], "free");
    assert_eq!(
        check(git_url, &["--folder-name", "own"])["reason"],
        "other-repository"
    );
    assert!(parent.join("own/.git").is_dir());
    for invalid in ["..", ".Git", "a/b", "x\\y", "NUL", "git~1", "a:*"] {
        assert!(
            !run(
                home,
                &[
                    "repo",
                    "check-clone-target",
                    "--url",
                    git_url,
                    "--destination",
                    dest,
                    "--folder-name",
                    invalid
                ]
            )
            .status
            .success(),
            "{invalid}"
        );
    }
    assert!(
        !run(
            home,
            &[
                "repo",
                "check-clone-target",
                "--url",
                git_url,
                "--destination",
                "projects"
            ]
        )
        .status
        .success()
    );
}

#[test]
fn cloning_again_reuses_only_the_completed_registered_origin() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let args = ["repo", "clone", "--url", "upstream", "--path", "local"];
    ok(root, &["repo", "create", "--path", "upstream"]);
    let ready = std::sync::Barrier::new(2);
    let first = std::thread::scope(|race| {
        let one = race.spawn(|| {
            ready.wait();
            ok(root, &args)
        });
        ready.wait();
        let other = ok(root, &args);
        assert_eq!(one.join().unwrap(), other);
        other
    });
    fs::write(root.join("local/unsaved"), [0, 255, 42]).unwrap();
    assert_eq!(ok(root, &args), first);
    let git = |path: &str, args: &[&str]| {
        let result = Command::new("git")
            .arg("-C")
            .arg(root.join(path))
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    git(
        "local",
        &["config", "--add", "remote.origin.url", "second-origin"],
    );
    assert!(!run(root, &args).status.success());
    assert_eq!(fs::read(root.join("local/unsaved")).unwrap(), [0, 255, 42]);
    git(
        "local",
        &["config", "--replace-all", "remote.origin.url", "elsewhere"],
    );
    assert!(!run(root, &args).status.success());
    fs::create_dir(root.join("empty")).unwrap();
    git("empty", &["init", "-q", "-b", "trunk"]);
    let empty = ["repo", "clone", "--url", "empty", "--path", "empty-copy"];
    assert_eq!(ok(root, &empty), ok(root, &empty));
    let branch = git("empty-copy", &["symbolic-ref", "--short", "HEAD"]);
    git(
        "empty-copy",
        &["config", "--unset", &format!("branch.{branch}.merge")],
    );
    assert!(!run(root, &empty).status.success());
}

#[test]
fn create_clone_and_group_operations_use_the_shared_catalog() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    fs::create_dir(r.join("sources")).unwrap();
    ok(r, &["repo", "check-target", "--path", "sources/first"]);
    ok(r, &["repo", "create", "--path", "sources/first"]);
    ok(
        r,
        &[
            "repo",
            "clone",
            "--url",
            "sources/first",
            "--path",
            "sources/second",
        ],
    );
    ok(r, &["repo", "create", "--kind", "folder", "--path", "docs"]);
    assert!(
        !run(r, &["repo", "create", "--path", "sources/second"])
            .status
            .success()
    );
    assert!(
        !run(
            r,
            &["repo", "clone", "--url", "ext::false", "--path", "bad"]
        )
        .status
        .success()
    );
    assert!(!r.join("bad").exists());
    ok(
        r,
        &[
            "repo",
            "rename",
            "--repo",
            "sources/second",
            "--name",
            "second display",
        ],
    );
    let list = ok(r, &["repo", "list"]);
    assert!(list.to_string().contains("second display"));
    fs::write(r.join("sources/.gitignore"), "second/\n").unwrap();
    let rows = ok(r, &["project", "group", "scan", "sources"]);
    assert_eq!(rows["scan"]["repositories"].as_array().unwrap().len(), 1);
    assert!(
        !run(
            r,
            &[
                "project", "group", "import", "--root", "sources", "--group", "apps", "second"
            ]
        )
        .status
        .success()
    );
    ok(
        r,
        &[
            "project", "group", "import", "--root", "sources", "--group", "apps", "first",
        ],
    );
    let groups = ok(r, &["project", "group", "list"]);
    let id = groups["groups"][0]["id"].as_str().unwrap();
    ok(
        r,
        &[
            "project", "group", "import", "--root", "sources", "--group", "apps", "first",
        ],
    );
    ok(
        r,
        &[
            "project",
            "group",
            "move",
            "--repo",
            "sources/second",
            "--group",
            id,
            "--position",
            "0",
        ],
    );
    let updates = json!([{"groupId":id,"name":"new label"},{"groupId":"missing","name":"bad"}]);
    fs::write(r.join("batch.json"), updates.to_string()).unwrap();
    assert!(
        !run(r, &["project", "group", "update-many", "batch.json"])
            .status
            .success()
    );
    let groups = ok(r, &["project", "group", "list"]);
    assert_eq!(groups["groups"][0]["name"], "apps");
    assert_eq!(groups["groups"][0]["projects"].as_array().unwrap().len(), 2);
    ok(r, &["project", "group", "create", "child", "--parent", id]);
    ok(r, &["repo", "remove", "--repo", "sources/second"]);
    assert_eq!(
        ok(r, &["project", "group", "list"])["groups"][0]["projects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    ok(r, &["project", "group", "delete", id]);
    assert_eq!(ok(r, &["project", "group", "list"])["groups"], json!([]));
    assert!(r.join("sources/second/.git").exists());
}
#[test]
fn new_worktrees_go_into_the_folder_chosen_for_their_project() {
    let t = tempfile::tempdir().unwrap();
    let r = &ruca_workspace::canonical_path(t.path()).unwrap();
    ok(r, &["repo", "create", "--path", "main"]);
    let folder = |args: &[&str]| {
        let mut all = vec!["repo", "settings", "--repo", "main", "worktree-folder"];
        all.extend(args);
        run(r, &all)
    };
    let chosen = |out: Output| {
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["worktreeFolder"].clone()
    };
    assert_eq!(chosen(folder(&[])), Value::Null);
    // Relative to the project, wherever the command runs.
    assert_eq!(chosen(folder(&["../trees"])), "../trees");
    let settings = ok(r, &["repo", "settings", "--repo", "main", "show"]);
    assert_eq!(settings["settings"]["worktreeFolder"], "../trees");
    let create = |name: &[&str]| {
        let mut all = vec!["worktree", "create", "--repo", "main"];
        all.extend(name);
        Path::new(ok(r, &all)["worktree"]["path"].as_str().unwrap()).to_owned()
    };
    let place = r.join("trees").join("main");
    assert_eq!(create(&["--name", "fix"]), place.join("fix"));
    assert_eq!(create(&[]).parent(), Some(place.as_path()));
    assert_eq!(create(&["--name", "own", "--path", "own"]), r.join("own"));
    assert!(!folder(&["."]).status.success());
    assert_eq!(chosen(folder(&[])), "../trees");
    assert_eq!(chosen(folder(&["--clear"])), Value::Null);
    assert!(!create(&["--name", "later"]).starts_with(r.join("trees")));
    assert!(place.join("fix/.git").exists());
}
#[test]
fn sparse_worktrees_use_a_pinned_base_and_keep_other_projects_unchanged() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    ok(r, &["repo", "create", "--path", "main"]);
    ok(r, &["repo", "create", "--path", "other"]);
    let repo = r.join("main");
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=ruca test",
                "-c",
                "user.email=ruca@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    for dir in ["src", "old"] {
        fs::create_dir(repo.join(dir)).unwrap();
        fs::write(repo.join(dir).join("file"), dir).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-m", "two directories"]);
    git(&["tag", "baseline"]);
    let base = git(&["rev-parse", "HEAD"]);
    fs::write(repo.join("src/file"), "later").unwrap();
    git(&["commit", "-am", "later"]);
    ok(
        r,
        &["repo", "settings", "--repo", "main", "set-base", "baseline"],
    );
    ok(
        r,
        &[
            "repo",
            "settings",
            "--repo",
            "main",
            "save-preset",
            "code",
            "src",
        ],
    );
    assert!(
        !run(
            r,
            &[
                "repo",
                "settings",
                "--repo",
                "main",
                "save-preset",
                "code",
                "../outside"
            ]
        )
        .status
        .success()
    );
    assert_eq!(
        ok(
            r,
            &["repo", "settings", "--repo", "main", "refs", "baseline"]
        )["refs"],
        json!(["refs/tags/baseline"])
    );
    assert_eq!(
        ok(r, &["worktree", "prepare-base", "--repo", "main"])["base"]["commit"],
        base
    );
    git(&["branch", "offered", &base]);
    let original_head = git(&["rev-parse", "HEAD"]);
    git(&["remote", "add", "fixture", "."]);
    let fetched = ok(
        r,
        &[
            "worktree",
            "prepare-base",
            "--repo",
            "main",
            "--remote",
            "fixture",
            "--base",
            "offered",
        ],
    );
    assert_eq!(fetched["base"]["reference"], "refs/remotes/fixture/offered");
    assert_eq!(fetched["base"]["commit"], base);
    assert_eq!(git(&["rev-parse", "HEAD"]), original_head);
    assert!(
        !run(
            r,
            &[
                "worktree",
                "prepare-base",
                "--repo",
                "main",
                "--remote",
                "missing",
                "--base",
                "offered"
            ]
        )
        .status
        .success()
    );
    let w = ok(
        r,
        &[
            "worktree",
            "create",
            "--repo",
            "main",
            "--name",
            "topic",
            "--path",
            "new",
            "--sparse-preset",
            "code",
        ],
    );
    assert_eq!(w["worktree"]["head"], base);
    assert_eq!(fs::read_to_string(r.join("new/src/file")).unwrap(), "src");
    assert!(!r.join("new/old").exists());
    assert!(repo.join("old/file").is_file());
    assert!(
        !run(
            r,
            &[
                "worktree",
                "create",
                "--repo",
                "main",
                "--name",
                "bad",
                "--path",
                "bad",
                "--sparse-preset",
                "missing"
            ]
        )
        .status
        .success()
    );
    assert!(!r.join("bad").exists());
    ok(r, &["repo", "reorder", "other", "main"]);
    assert!(
        !run(r, &["repo", "reorder", "main", "main"])
            .status
            .success()
    );
    assert!(
        ok(r, &["repo", "list"])["repos"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("/other")
            || ok(r, &["repo", "list"])["repos"][0]["path"]
                .as_str()
                .unwrap()
                .ends_with("\\other")
    );
}
#[test]
fn references_are_canonical_and_scoped_to_registered_workspaces() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    ok(r, &["repo", "create", "--path", "main"]);
    ok(
        r,
        &[
            "worktree", "create", "--repo", "main", "--name", "fix", "--path", "fix",
        ],
    );
    let attach = |tree: &str, url: &str| ok(r, &["references", "add", url, "--worktree", tree]);
    attach(
        "main",
        "https://github.com/RUCA/demo/pull/0007/files#comment",
    );
    attach("main", "https://github.com/ruca/Demo/pull/7");
    attach("fix", "https://linear.app/ruca/issue/qa-19/fix");
    attach("main", "https://ruca.atlassian.net/browse/QA-19");
    let data = ok(r, &["references", "list", "--worktree", "main"]);
    assert_eq!(data["references"].as_array().unwrap().len(), 2);
    assert_eq!(
        data["references"][0]["url"],
        "https://github.com/RUCA/demo/pull/7"
    );
    let url = "https://github.com/ruca/DEMO/pull/7";
    let changed = ok(r, &["reference", "select", url, "--worktree", "main"]);
    assert_eq!(changed["references"][0]["selected"], true);
    assert_eq!(changed["references"].as_array().unwrap().len(), 2);
    let found = ok(r, &["reference", "find", url, "--repo", "main"]);
    assert_eq!(
        found["references"]["matches"][0]["reference"]["selected"],
        true
    );
    let kept = ok(r, &["reference", "deselect", url, "--worktree", "main"]);
    assert!(kept["references"][0].get("selected").is_none());
    assert_eq!(kept["references"].as_array().unwrap().len(), 2);
    assert!(
        !run(
            r,
            &[
                "reference",
                "add",
                "https://user:pass@github.com/a/b/issues/12",
                "--worktree",
                "main"
            ]
        )
        .status
        .success()
    );
    assert_eq!(
        ok(r, &["reference", "find", "qa-19", "--limit", "1"])["references"]["truncated"],
        true
    );
    ok(r, &["worktree", "archive", "--worktree", "fix"]);
    assert_eq!(
        ok(r, &["reference", "find", "QA-19"])["references"]["matches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        ok(r, &["reference", "find", "QA-19", "--include-archived"])["references"]["matches"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        ok(r, &["reference", "find", "QA-19", "--worktree", "fix"])["references"]["matches"][0]["archived"],
        true
    );
    assert_eq!(
        ok(
            r,
            &[
                "reference",
                "find",
                "https://github.com/ruca/DEMO/pull/7?source=x"
            ]
        )["references"]["matches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    ok(r, &["repo", "remove", "--repo", "main"]);
    ok(r, &["repo", "add", "--path", "main"]);
    assert_eq!(
        ok(r, &["reference", "find", "QA-19", "--include-archived"])["references"]["matches"],
        json!([])
    );
}

#[test]
fn workspace_selection_and_metadata_follow_registration_and_archive_state() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(
        root,
        &["repo", "create", "--kind", "folder", "--path", "docs"],
    );
    assert!(
        !run(
            root,
            &["repo", "create", "--kind", "folder", "--path", "docs/.git"]
        )
        .status
        .success()
    );
    let meta = ok(
        root,
        &[
            "worktree",
            "metadata",
            "--worktree",
            "docs",
            "--name",
            "Manual",
            "--comment",
            "draft",
            "--pinned",
            "true",
            "--order",
            "3",
        ],
    );
    assert_eq!(meta["metadata"]["name"], "Manual");
    assert_eq!(meta["metadata"]["order"], 3);
    ok(root, &["worktree", "activate", "--worktree", "docs"]);
    assert_eq!(
        ok(root, &["worktree", "metadata", "--worktree", "selected"])["metadata"]["comment"],
        "draft"
    );
    ok(root, &["worktree", "archive", "--worktree", "docs"]);
    assert!(
        ok(root, &["worktree", "list"])["worktrees"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        !run(root, &["worktree", "show", "--worktree", "selected"])
            .status
            .success()
    );
    ok(root, &["worktree", "restore", "--worktree", "docs"]);
    assert_eq!(
        ok(root, &["worktree", "metadata", "--worktree", "docs"])["metadata"]["pinned"],
        true
    );
    ok(root, &["repo", "remove", "--repo", "docs"]);
    ok(root, &["repo", "add", "--kind", "folder", "--path", "docs"]);
    assert_eq!(
        ok(root, &["worktree", "metadata", "--worktree", "docs"])["metadata"]["comment"],
        ""
    );
}

#[test]
fn doctor_reads_the_selected_registered_workspace() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(
        root,
        &["repo", "create", "--kind", "folder", "--path", "app"],
    );
    fs::write(root.join("app/Cargo.toml"), "").unwrap();
    let d = ok(root, &["doctor", "--worktree", "app"]);
    assert_eq!(d["doctor"]["workspace"]["manifests"], json!(["Cargo.toml"]));
    let checks = d["doctor"]["workspace"]["checks"].as_array().unwrap();
    assert!(
        checks.iter().any(|row| row["id"] == "tool.cargo"
            && row["message"].as_str().unwrap().contains("Cargo.toml"))
    );
    assert_eq!(d["doctor"]["registeredProjects"], 1);
    assert!(d["doctor"]["tools"]["git"].is_string());
    assert!(
        !run(root, &["agent", "version", "nonexistent-ruca-test-agent"])
            .status
            .success()
    );
}

#[test]
fn removing_a_worktree_checks_the_tip_local_files_and_children_and_retains_the_branch() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    let create = |name: &str| {
        ok(
            root,
            &[
                "worktree", "create", "--repo", "main", "--name", name, "--path", name,
            ],
        )
    };
    let a = create("alpha");
    create("beta");
    let head = a["worktree"]["head"].as_str().unwrap();
    let removable = || {
        ok(
            root,
            &["worktree", "preview-removal", "--worktree", "alpha"],
        )["removal"]["removable"]
            .clone()
    };
    ok(
        root,
        &[
            "worktree",
            "set-parent",
            "--worktree",
            "beta",
            "--parent",
            "alpha",
        ],
    );
    assert!(
        !run(
            root,
            &[
                "worktree",
                "set-parent",
                "--worktree",
                "alpha",
                "--parent",
                "beta"
            ]
        )
        .status
        .success()
    );
    assert_eq!(removable(), false);
    ok(
        root,
        &["worktree", "set-parent", "--worktree", "beta", "--clear"],
    );
    assert_eq!(removable(), true);
    fs::write(root.join("main/.git/info/exclude"), "local.log\n").unwrap();
    fs::write(root.join("alpha/local.log"), "keep").unwrap();
    assert_eq!(removable(), false);
    assert!(
        !run(
            root,
            &[
                "worktree",
                "remove",
                "--worktree",
                "alpha",
                "--expect-head",
                head
            ]
        )
        .status
        .success()
    );
    assert_eq!(
        fs::read_to_string(root.join("alpha/local.log")).unwrap(),
        "keep"
    );
    fs::remove_file(root.join("alpha/local.log")).unwrap();
    fs::write(
        root.join("main/orca.yaml"),
        "scripts:\n  archive: touch ../ran\n",
    )
    .unwrap();
    assert!(
        !run(
            root,
            &[
                "worktree",
                "remove",
                "--worktree",
                "alpha",
                "--expect-head",
                "abcdef"
            ]
        )
        .status
        .success()
    );
    let alpha = root.join("alpha");
    let remove = [
        "worktree",
        "remove",
        "--worktree",
        "alpha",
        "--expect-head",
        head,
    ];
    // A commit that only its own log has goes only once something else has it.
    git(&alpha, &["checkout", "-q", "--detach"]);
    git(&alpha, &["commit", "-q", "--allow-empty", "-m", "left"]);
    let left = git(&alpha, &["rev-parse", "HEAD"]);
    git(&alpha, &["checkout", "-q", "alpha"]);
    let refused = run(root, &remove);
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && why.contains("git log -g"),
        "{why}"
    );
    assert!(alpha.exists());
    git(&alpha, &["branch", "left", &left]);
    // It names a script of the desktop's own settings as well.
    fs::remove_file(root.join("main/orca.yaml")).unwrap();
    let main = ruca_workspace::canonical_path(&root.join("main")).unwrap();
    let local = serde_json::json!({"local_archive": {main.to_str().unwrap(): "touch ../ran"}});
    let saved = serde_json::json!({ "settings": local }).to_string();
    fs::write(root.join("profile/desktop.json"), saved).unwrap();
    let removed = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .current_dir(root)
        .env("RUCA_HOME", root.join("profile"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("empty-config"))
        .args(remove)
        .output()
        .unwrap();
    let told = String::from_utf8_lossy(&removed.stderr);
    assert!(removed.status.success(), "{told}");
    assert!(told.contains("archive script did not run"), "{told}");
    assert!(!alpha.exists());
    // Nobody was shown the script here.
    assert!(!root.join("ran").exists());
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(root.join("main"))
            .args(["show-ref", "--verify", "--quiet", "refs/heads/alpha"])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn cleanup_reports_only_archived_checkouts_and_retained_history() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    ok(
        root,
        &[
            "worktree", "create", "--repo", "main", "--name", "past", "--path", "past",
        ],
    );
    assert!(
        ok(root, &["cleanup", "scan"])["candidates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    ok(root, &["worktree", "archive", "--worktree", "past"]);
    let candidates = ok(root, &["cleanup", "scan", "--repo", "main"]);
    assert_eq!(candidates["candidates"][0]["plan"]["removable"], true);
    assert_eq!(candidates["candidates"][0]["size"]["truncated"], false);
    fs::create_dir_all(root.join("codex/sessions/date")).unwrap();
    fs::write(root.join("codex/sessions/date/test.jsonl"), "1234567").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("main"), root.join("codex/sessions/alias")).unwrap();
    let usage = ok(root, &["cleanup", "history-usage", "--codex-home", "codex"]);
    assert_eq!(usage["usage"]["sessions"]["bytes"], 7);
    assert_eq!(usage["usage"]["sessions"]["files"], 1);
    assert_eq!(usage["usage"]["archivedSessions"]["files"], 0);
}

#[test]
fn operator_and_legacy_issue_command_overrides_have_distinct_sources() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    ok(r, &["repo", "create", "--path", "main"]);
    let repo = r.join("main");
    fs::write(
        repo.join("orca.yaml"),
        "issueCommand: shared\nscripts:\n  setup: echo setup\n  archive: |\n    echo archive\n",
    )
    .unwrap();
    let query =
        || ok(r, &["repo", "settings", "--repo", "main", "issue-command"])["issueCommand"].clone();
    assert_eq!(query()["content"], "shared");
    fs::create_dir(repo.join(".orca")).unwrap();
    fs::write(repo.join(".orca/issue-command"), "legacy").unwrap();
    assert_eq!(query()["source"], ".orca/issue-command");
    fs::write(r.join("command"), "fixed {{artifact_url}}").unwrap();
    ok(
        r,
        &[
            "repo",
            "settings",
            "--repo",
            "main",
            "issue-command",
            "--file",
            "command",
        ],
    );
    assert_eq!(query()["content"], "fixed {{artifact_url}}");
    ok(
        r,
        &[
            "repo",
            "settings",
            "--repo",
            "main",
            "issue-command",
            "--clear",
        ],
    );
    assert_eq!(query()["content"], "legacy");
    let hooks = ok(r, &["repo", "settings", "--repo", "main", "hooks"]);
    assert_eq!(hooks["hooks"]["setup"]["content"], "echo setup");
    assert_eq!(hooks["hooks"]["archive"]["content"], "echo archive");
}

#[cfg(unix)]
#[test]
fn workspace_listeners_only_probe_a_listed_local_server() {
    use std::{
        io::Write,
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };
    if std::env::var_os("RUCA_PORT_TEST_FIXTURE").is_some() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        fs::write("port", listener.local_addr().unwrap().port().to_string()).unwrap();
        let (mut incoming, _) = listener.accept().unwrap();
        let mut request = [0; 256];
        std::io::Read::read(&mut incoming, &mut request).unwrap();
        incoming
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .unwrap();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        thread::sleep(Duration::from_secs(30));
        return;
    }
    if Command::new("lsof").arg("-v").output().is_err() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    ok(r, &["repo", "create", "--kind", "folder", "--path", "app"]);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    ok(
        r,
        &["repo", "create", "--kind", "folder", "--path", "other"],
    );
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "workspace_listeners_only_probe_a_listed_local_server",
        ])
        .current_dir(r.join("app"))
        .env("RUCA_PORT_TEST_FIXTURE", "1")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let file = r.join("app/port");
        let port = loop {
            if let Ok(s) = fs::read_to_string(&file)
                && s.parse::<u16>().is_ok()
            {
                break s;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(25));
        };
        let data = ok(r, &["worktree", "ps", "--worktree", "app"]);
        let rows = data["processes"].as_array().unwrap();
        assert!(rows.iter().any(|row| row["pid"] == child.id()));
        assert!(!rows.iter().any(|row| row["pid"] == std::process::id()));
        let data = ok(r, &["ports", "list", "--worktree", "app"]);
        assert!(
            data["listeners"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["pid"] == child.id() && v["port"] == port.parse::<u16>().unwrap()),
            "{data}"
        );
        assert_eq!(
            ok(
                r,
                &[
                    "ports",
                    "check",
                    "--worktree",
                    "app",
                    "--pid",
                    &child.id().to_string(),
                    "--port",
                    &port
                ]
            )["http"]["status"],
            204
        );
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use std::os::unix::process::ExitStatusExt;
            let pid = child.id().to_string();
            assert!(
                !run(
                    r,
                    &[
                        "ports",
                        "stop",
                        "--worktree",
                        "other",
                        "--pid",
                        &pid,
                        "--port",
                        &port
                    ]
                )
                .status
                .success()
            );
            assert!(child.try_wait().unwrap().is_none());
            let stopped = ok(
                r,
                &[
                    "ports",
                    "stop",
                    "--worktree",
                    "app",
                    "--pid",
                    &pid,
                    "--port",
                    &port,
                ],
            );
            assert_eq!(stopped["stop"]["signal"], "SIGTERM");
            assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
        }
    }));
    let _ = child.kill();
    let _ = child.wait();
    if let Err(p) = result {
        std::panic::resume_unwind(p);
    }
}

#[test]
fn git_drafts_send_only_the_selected_diff_to_the_loopback_model() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    let repo = root.join("main");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=ruca",
                "-c",
                "user.email=ruca@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let base = git(&["rev-parse", "HEAD"]);
    fs::write(repo.join("file"), "picked-context\n").unwrap();
    fs::write(repo.join("local"), "untracked-secret\n").unwrap();
    git(&["add", "file"]);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let mock = thread::spawn(move || {
        for (i, stream) in listener.incoming().take(4).enumerate() {
            let mut stream = stream.unwrap();
            let mut r = BufReader::new(&stream);
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((key, v)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("content-length")
                {
                    len = v.trim().parse::<usize>().unwrap();
                }
            }
            let response=if i==0{
                assert!(first.contains("GET /api/tags "));json!({"models":[{"name":"demo:1"}]})
            }else{
                assert!(first.contains("POST /api/generate "));
                let mut body=vec![0;len];r.read_exact(&mut body).unwrap();
                let data:Value=serde_json::from_slice(&body).unwrap();
                assert_eq!(data["model"],"demo:1");
                assert_eq!(data["stream"],i==2);
                assert!(data["prompt"].as_str().unwrap().contains("picked-context"));
                assert!(!data["prompt"].as_str().unwrap().contains("untracked-secret"));
                json!({"done":true,"response":json!({"title":"Document the change","body":"Describe behavior."}).to_string()})
            }.to_string();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
        }
    });
    assert_eq!(
        ok(
            root,
            &["git", "--worktree", "main", "models", "--port", &port]
        )["models"],
        json!(["demo:1"])
    );
    let draft = || {
        vec![
            "git",
            "--worktree",
            "main",
            "draft",
            "--model",
            "demo:1",
            "--port",
            &port,
        ]
    };
    assert_eq!(ok(root, &draft())["draft"]["title"], "Document the change");
    let mut streaming = draft();
    streaming.push("--stream");
    let reply = run(root, &streaming);
    assert!(reply.status.success());
    let event: Value = serde_json::from_slice(&reply.stderr).unwrap();
    assert!(
        event["delta"]
            .as_str()
            .unwrap()
            .contains("Document the change")
    );
    let final_reply: Value = serde_json::from_slice(&reply.stdout).unwrap();
    assert_eq!(
        final_reply["result"]["draft"]["title"],
        "Document the change"
    );
    assert_eq!(git(&["rev-parse", "HEAD"]), base);
    git(&["commit", "-m", "add fixture"]);
    let mut request = draft();
    request.extend(["--review-base", &base]);
    assert_eq!(ok(root, &request)["draft"]["body"], "Describe behavior.");
    mock.join().unwrap();
}

#[test]
fn hosted_review_plans_compare_each_pair_and_refuse_unpublished_branches_before_network() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    ok(r, &["repo", "create", "--path", "main"]);
    let repo = r.join("main");
    let git = |a: &[&str]| {
        let result = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=ruca",
                "-c",
                "user.email=ruca@example.invalid",
            ])
            .args(a)
            .output()
            .unwrap();
        assert!(result.status.success());
    };
    git(&[
        "remote",
        "add",
        "origin",
        "git@gitlab.com:engineering/ruca.git",
    ]);
    git(&["branch", "-M", "base"]);
    git(&["checkout", "-b", "part-one"]);
    git(&["commit", "--allow-empty", "-m", "one"]);
    git(&["checkout", "-b", "part-two"]);
    git(&["commit", "--allow-empty", "-m", "two"]);
    let plan = ok(
        r,
        &[
            "review",
            "plan",
            "--worktree",
            "main",
            "--base",
            "base",
            "part-one",
            "part-two",
        ],
    );
    let rows = plan["stack"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["repository"], "engineering/ruca");
    assert_eq!(rows[1]["commitsAhead"], 1);
    assert_eq!(rows[1]["base"], "part-one");
    assert_eq!(rows[0]["branchesPublished"], false);
    assert!(
        !run(
            r,
            &[
                "review",
                "create",
                "--worktree",
                "main",
                "--base",
                "base",
                "--head",
                "part-one",
                "--title",
                "test"
            ]
        )
        .status
        .success()
    );
    for branch in ["base", "part-one", "part-two"] {
        git(&[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            &format!("refs/heads/{branch}"),
        ]);
    }
    assert_eq!(
        ok(
            r,
            &[
                "review",
                "plan",
                "--worktree",
                "main",
                "--base",
                "base",
                "part-one"
            ]
        )["stack"][0]["branchesPublished"],
        true
    );
    assert!(
        !run(
            r,
            &[
                "review",
                "plan",
                "--worktree",
                "main",
                "--base",
                "base",
                "part-two",
                "base"
            ]
        )
        .status
        .success()
    );
}

#[test]
fn saved_folder_list_and_path_status_survive_archival_and_missing_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    ok(
        root,
        &["repo", "create", "--kind", "folder", "--path", "docs"],
    );
    ok(root, &["repo", "create", "--path", "git-only"]);
    let folders = || ok(root, &["folder", "list"])["folderWorkspaces"].clone();
    let rows = folders();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    let id = rows[0]["id"].as_str().unwrap();
    let name = rows[0]["folderPath"].as_str().unwrap();
    let leading_dash = run(root, &["folder", "path-status", "--id", "-absent"]);
    assert!(String::from_utf8_lossy(&leading_dash.stderr).contains("Unknown registered folder"));
    let status = || ok(root, &["folder", "path-status", "--id", id])["status"].clone();
    assert_eq!(status(), json!({"path":name,"exists":true}));
    ok(root, &["worktree", "archive", "--worktree", name]);
    fs::remove_dir(name).unwrap();
    assert_eq!(folders()[0]["isArchived"], true);
    assert_eq!(
        status(),
        json!({"path":name,"exists":false,"reason":"missing"})
    );
    fs::write(name, "ordinary file").unwrap();
    assert_eq!(
        ok(root, &["folder", "path-status", "--path", name])["status"]["reason"],
        "not-directory"
    );
    assert!(
        !run(root, &["folder", "path-status", "--id", id, "--path", name])
            .status
            .success()
    );
    assert!(
        !run(root, &["folder", "path-status", "--id", "unknown"])
            .status
            .success()
    );
}

#[test]
fn reads_hooks_only_from_the_registered_group_root() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    fs::create_dir(r.join("umbrella")).unwrap();
    let group = ok(
        r,
        &[
            "project", "group", "create", "Umbrella", "--path", "umbrella",
        ],
    );
    let id = group["group"]["id"].as_str().unwrap();
    let args = ["project", "group", "check-hooks", id];
    assert!(ok(r, &args)["hooks"]["setup"].is_null());
    let yaml = r.join("umbrella/orca.yaml");
    fs::write(&yaml,"scripts:\n  setup: touch should-not-run\n  archive: echo archive\nissueCommand: echo issue\n").unwrap();
    let hooks = &ok(r, &args)["hooks"];
    assert_eq!(hooks["setup"]["content"], "touch should-not-run");
    assert_eq!(hooks["archive"]["content"], "echo archive");
    assert_eq!(hooks["issueCommand"]["content"], "echo issue");
    assert!(!r.join("umbrella/should-not-run").exists() && !r.join("should-not-run").exists());
    let effective = ok(r, &["project", "group", "check-hooks", id, "--effective"]);
    assert_eq!(effective["hooks"]["setupConfig"]["source"], "yaml");
    fs::write(r.join("policy.json"),r#"{"mode":"override","commandSourcePolicy":"local-only","setupRunPolicy":"skip-by-default","scripts":{"setup":"echo local","archive":""}}"#).unwrap();
    ok(
        r,
        &[
            "project",
            "group",
            "update",
            id,
            "--hook-settings",
            "policy.json",
        ],
    );
    let effective = ok(r, &["project", "group", "check-hooks", id, "--effective"]);
    assert_eq!(effective["hooks"]["setupRunPolicy"], "skip-by-default");
    assert_eq!(effective["hooks"]["setupConfig"]["command"], "echo local");
    let unbound = ok(r, &["project", "group", "create", "Logical"]);
    assert!(
        !run(
            r,
            &[
                "project",
                "group",
                "check-hooks",
                unbound["group"]["id"].as_str().unwrap()
            ]
        )
        .status
        .success()
    );
    #[cfg(unix)]
    {
        fs::rename(r.join("umbrella"), r.join("moved")).unwrap();
        std::os::unix::fs::symlink(r.join("moved"), r.join("umbrella")).unwrap();
        assert!(!run(r, &args).status.success());
    }
}

#[test]
fn scanning_a_json_path_on_stdin_preserves_its_literal_name() {
    use std::io::Write;
    use std::process::Stdio;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("group $(literal) 한글");
    fs::create_dir(&root).unwrap();
    let child_repo = root.join("child");
    assert!(
        Command::new("git")
            .args(["init", "--quiet"])
            .arg(&child_repo)
            .status()
            .unwrap()
            .success()
    );
    let call = |input: &[u8]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca"))
            .current_dir(t.path())
            .env("RUCA_HOME", t.path().join("profile"))
            .args(["--json", "project", "group", "scan", "--path-stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        cmd.stdin.take().unwrap().write_all(input).unwrap();
        cmd.wait_with_output().unwrap()
    };
    let output = call(&serde_json::to_vec(&root).unwrap());
    assert!(output.status.success());
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        data["result"]["scan"]["repositories"],
        json!([ruca_workspace::canonical_path(&child_repo).unwrap()])
    );
    for input in [b"null".as_slice(), br#""""#, br#""x" "y""#] {
        assert!(!call(input).status.success());
    }
}

#[cfg(unix)]
#[test]
fn a_post_checkout_hook_creates_another_worktree_of_the_repository_being_added_to() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    ok(r, &["repo", "create", "--path", "main"]);
    let hook = r.join("main/.git/hooks/post-checkout");
    // The outer add waits on this hook; a nested create still waiting after 30 s is a deadlock.
    let script = r#"#!/bin/sh
cd "$ROOT" && test ! -e nested || exit 0
touch nested
"$RUCA" --json worktree create --repo main --name inner --path inner & nested=$!
i=0
while kill -0 "$nested" 2>/dev/null && test "$i" -lt 300; do i=$((i+1)); sleep .1; done
if kill -0 "$nested" 2>/dev/null; then kill "$nested"; echo "nested create hung" >&2; exit 1; fi
wait "$nested"
"#;
    let script = script
        .replace("$ROOT", &r.display().to_string())
        .replace("$RUCA", env!("CARGO_BIN_EXE_ruca"));
    fs::write(&hook, script).unwrap();
    crate::program::executable(&hook).unwrap();
    ok(
        r,
        &[
            "worktree", "create", "--repo", "main", "--name", "outer", "--path", "outer",
        ],
    );
    assert!(r.join("outer").is_dir() && r.join("inner").is_dir());
}

#[test]
fn visibility_filters_lists_without_unregistering_the_project() {
    let root = tempfile::tempdir().unwrap();
    let r = root.path();
    for name in ["visible", "hidden"] {
        fs::create_dir(r.join(name)).unwrap();
        ok(r, &["repo", "add", "--path", name, "--kind", "folder"]);
    }
    let hide = ["repo", "visibility", "--repo", "hidden", "--hide"];
    let result = ok(r, &hide);
    assert_eq!(result["visibility"]["hidden"], true);
    assert!(result["visibility"]["hiddenAt"].is_number());
    assert_eq!(ok(r, &hide), result);
    assert_eq!(
        ok(r, &["repo", "list"])["repos"].as_array().unwrap().len(),
        2
    );
    let list = ["repo", "list", "--visible-only"];
    let filtered = ok(r, &list);
    assert_eq!(filtered["repos"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["repos"][0]["name"], "visible");
    assert_eq!(
        ok(r, &["repo", "visibility", "--repo", "hidden", "--show"])["visibility"]["hidden"],
        false
    );
    assert_eq!(ok(r, &list)["repos"].as_array().unwrap().len(), 2);
}

/// A session record of a worker that lives while the returned lock is held.
fn running_session(root: &Path, id: &str, cwd: &Path) -> (fs::File, rusqlite::Connection) {
    let sessions = root.join("profile/sessions");
    ruca_sessions::owner_directory(&sessions).unwrap();
    let dir = ruca_sessions::owner_directory(&sessions.join(id)).unwrap();
    let db = rusqlite::Connection::open(dir.join("session.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE session(id INTEGER PRIMARY KEY, cwd BLOB NOT NULL, title TEXT NOT NULL,
         created INTEGER NOT NULL, state TEXT NOT NULL, code INTEGER, error TEXT,
         stop INTEGER NOT NULL DEFAULT 0)",
    )
    .unwrap();
    let cwd = serde_json::to_vec(fs::canonicalize(cwd).unwrap().as_os_str()).unwrap();
    db.execute(
        "INSERT INTO session(id,cwd,title,created,state) VALUES(1,?,'shell',1,'running')",
        [cwd],
    )
    .unwrap();
    let lock = fs::File::create(dir.join("owner.lock")).unwrap();
    lock.lock().unwrap();
    (lock, db)
}

#[test]
fn removing_a_worktree_stops_only_the_sessions_that_ran_in_it() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    let create = |name: &str| {
        ok(
            root,
            &[
                "worktree", "create", "--repo", "main", "--name", name, "--path", name,
            ],
        )["worktree"]["head"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let head = create("alpha");
    create("alpha-two");
    let inside = running_session(
        root,
        "00000000-0000-4000-8000-000000000001",
        &root.join("alpha"),
    );
    let beside = running_session(
        root,
        "00000000-0000-4000-8000-000000000002",
        &root.join("alpha-two"),
    );
    let stopped = |(_, db): &(fs::File, rusqlite::Connection)| {
        db.query_row("SELECT stop FROM session", [], |r| r.get::<_, bool>(0))
            .unwrap()
    };
    let remove = |head: &str| {
        run(
            root,
            &[
                "worktree",
                "remove",
                "--worktree",
                "alpha",
                "--expect-head",
                head,
            ],
        )
    };
    assert!(!remove("abcdef").status.success());
    assert!(!stopped(&inside));
    let out = remove(&head);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!root.join("alpha").exists());
    assert!(stopped(&inside));
    assert!(!stopped(&beside));
}

#[test]
fn an_import_that_leaves_a_file_out_fails_but_still_reports_every_source() {
    let t = tempfile::tempdir().unwrap();
    // Imports refuse a path through a link, as the system's temporary folder can be.
    let root = &ruca_workspace::canonical_path(t.path()).unwrap();
    ok(root, &["repo", "create", "--path", "main"]);
    fs::write(root.join("one file.txt"), "one").unwrap();
    let present = root.join("one file.txt");
    let missing = root.join("missing.txt");
    let import = |sources: &[&Path]| {
        let work = root.join("main");
        let mut args = vec![
            "files",
            "import",
            "--worktree",
            work.to_str().unwrap(),
            "--dest",
            ".",
        ];
        for source in sources {
            args.extend(["--source", source.to_str().unwrap()]);
        }
        let out = run(root, &args);
        let rows = serde_json::from_slice::<Value>(&out.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)))["result"]
            ["results"]
            .clone();
        (out.status.code(), rows)
    };
    let (code, rows) = import(&[&missing, &present]);
    assert_eq!(code, Some(1), "{rows}");
    assert_eq!(rows[0]["status"], "skipped");
    assert_eq!(rows[1]["status"], "imported");
    assert_eq!(
        fs::read_to_string(root.join("main/one file.txt")).unwrap(),
        "one"
    );
    assert_eq!(import(&[&present]).0, Some(0));
}

#[test]
fn a_broken_project_does_not_hide_the_worktrees_of_the_others() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "broken"]);
    ok(root, &["repo", "create", "--path", "good"]);
    fs::rename(root.join("broken/.git"), root.join("moved")).unwrap();
    let out = run(root, &["worktree", "list"]);
    let warning = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{warning}");
    assert!(warning.contains("broken"), "{warning}");
    let rows = serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["worktrees"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert!(rows[0]["path"].as_str().unwrap().ends_with("good"));
    assert!(
        !run(root, &["worktree", "list", "--repo", "broken"])
            .status
            .success()
    );
}

#[test]
fn git_failures_name_their_reason_in_the_json_error_alone() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    let work = root.join("main");
    fs::write(work.join("value"), "base\n").unwrap();
    git(&work, &["add", "value"]);
    git(&work, &["commit", "-qm", "base"]);
    git(&work, &["checkout", "-qb", "topic"]);
    fs::write(work.join("value"), "topic\n").unwrap();
    git(&work, &["commit", "-qam", "topic"]);
    let topic = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["checkout", "-q", "-"]);
    fs::write(work.join("value"), "main\n").unwrap();
    git(&work, &["commit", "-qam", "main"]);
    let message = |args: &[&str]| {
        let out = run(root, args);
        assert!(!out.status.success(), "{args:?}");
        let error: Value = serde_json::from_slice(&out.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
        error["error"]["message"].as_str().unwrap().to_owned()
    };
    let blame = message(&["git", "--worktree", "main", "blame", "absent"]);
    assert!(blame.contains("absent"), "{blame}");
    let merge = message(&["git", "--worktree", "main", "merge", &topic]);
    assert!(merge.contains("CONFLICT"), "{merge}");
}

/// The tests' usual command, with its output and errors as text.
fn text(root: &Path, args: &[&str]) -> (bool, String, String) {
    let out = run(root, args);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

#[test]
fn a_reference_search_names_the_projects_it_could_not_search() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let url = "https://github.com/example/demo/pull/7";
    for name in ["broken", "missing", "good"] {
        ok(root, &["repo", "create", "--path", name]);
        ok(root, &["reference", "add", url, "--worktree", name]);
    }
    fs::rename(root.join("broken/.git"), root.join("moved")).unwrap();
    fs::rename(root.join("missing"), root.join("elsewhere")).unwrap();
    let (success, found, warning) = text(root, &["reference", "find", url]);
    assert!(success, "{warning}");
    let found: Value = serde_json::from_str(&found).unwrap();
    let matches = found["result"]["references"]["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["repo"]["name"], "good");
    let named: Vec<_> = warning.lines().collect();
    assert_eq!(named.len(), 2, "{warning}");
    assert!(named[0].contains("broken"), "{warning}");
    assert!(named[1].contains("missing"), "{warning}");
    // The projects beside the chosen one do not matter, and the chosen one must be searched.
    let (success, _, warning) = text(root, &["reference", "find", url, "--worktree", "good"]);
    assert!(success && warning.is_empty(), "{warning}");
    for name in ["broken", "missing"] {
        let (success, _, error) = text(root, &["reference", "find", url, "--repo", name]);
        assert!(!success && error.contains(name), "{error}");
    }
}

#[test]
fn a_closed_standard_output_ends_a_command_without_a_message() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    for args in [
        &["repo", "list"][..],
        &["repo", "list", "--json"],
        &["worktree", "list"],
        &["worktree", "lineage-list", "--repo", "main"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = Command::new(env!("CARGO_BIN_EXE_ruca"))
            .current_dir(root)
            .env("RUCA_HOME", root.join("profile"))
            .args(args)
            .stdout(writer)
            .stderr(std::process::Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{args:?}");
        assert_eq!(out.status.code(), Some(141), "{args:?}");
    }
}

#[test]
fn a_worktree_order_with_a_duplicate_is_refused_and_names_it() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    ok(
        root,
        &[
            "worktree", "create", "--repo", "main", "--name", "fix", "--path", "fix",
        ],
    );
    let reorder = |rows: &[&str]| {
        let mut args = vec!["worktree", "reorder"];
        args.extend(rows.iter().flat_map(|row| ["--worktree", row]));
        text(root, &args)
    };
    let (success, _, error) = reorder(&["main", "fix", "./fix"]);
    assert!(!success);
    assert!(error.contains("fix is given more than once"), "{error}");
    let (success, updated, error) = reorder(&["fix", "main"]);
    assert!(success, "{error}");
    let updated: Value = serde_json::from_str(&updated).unwrap();
    assert_eq!(updated["result"]["updated"], 2, "the refusal saved nothing");
}

#[cfg(unix)]
#[test]
fn an_interrupted_clone_removes_only_its_own_folder() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fs::create_dir_all(root.join(".ruca-project-other/.git")).unwrap();
    let staged = || -> Vec<_> {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(".ruca-project-") && name != ".ruca-project-other")
            .collect()
    };
    for signal in [libc::SIGINT, libc::SIGTERM] {
        let child = Command::new(env!("CARGO_BIN_EXE_ruca"))
            .current_dir(root)
            .env("RUCA_HOME", root.join("profile"))
            // A server that never answers.
            .env("GIT_SSH_COMMAND", "sleep 60 #")
            .env("GIT_SSH_VARIANT", "simple")
            .args(["repo", "clone", "--path", "copy"])
            .args(["--url", "ssh://example.invalid/demo.git"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while !staged()
            .iter()
            .any(|name| root.join(name).join(".git/config").exists())
        {
            assert!(std::time::Instant::now() < until, "the clone never started");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Only to Ruca, unlike Ctrl+C in a terminal: it has to stop Git itself.
        assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
        let out = child.wait_with_output().unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{error}");
        assert!(error.contains("Interrupted"), "{error}");
        assert_eq!(staged(), Vec::<String>::new());
        assert!(!root.join("copy").exists());
        assert!(root.join(".ruca-project-other/.git").exists());
    }

    // Asked while it waits for the catalog, with the folder ready.
    let catalog = fs::File::create(root.join("profile/projects.lock")).unwrap();
    catalog.lock().unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .current_dir(root)
        .env("RUCA_HOME", root.join("profile"))
        .args(["repo", "create", "--path", "copy", "--kind", "folder"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
    while staged().is_empty() {
        assert!(std::time::Instant::now() < until, "nothing was prepared");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    catalog.unlock().unwrap();
    let out = child.wait_with_output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("Interrupted"), "{error}");
    assert_eq!(staged(), Vec::<String>::new());
    assert!(!root.join("copy").exists());
}

#[cfg(unix)]
#[test]
fn an_interrupted_worktree_leaves_no_folder_branch_or_lock() {
    use std::time::{Duration, Instant};
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    let main = root.join("main");
    fs::write(main.join("slow"), "text").unwrap();
    fs::write(main.join(".gitattributes"), "slow filter=slow\n").unwrap();
    git(&main, &["add", "."]);
    git(
        &main,
        &["-c", "commit.gpgSign=false", "commit", "-qm", "slow"],
    );
    git(
        &main,
        &["remote", "add", "origin", "ssh://example.invalid/demo.git"],
    );
    // Whatever Git calls the first branch here.
    git(&main, &["branch", "-M", "main"]);
    git(&main, &["update-ref", "refs/remotes/origin/main", "main"]);
    // A terminal interrupt can reach the filter before Git. With an optional
    // filter Git can then finish the checkout using the unfiltered file.
    git(&main, &["config", "filter.slow.required", "true"]);
    let begun = |what: &str| format!("echo > '{}'; sleep 600", root.join(what).display());
    let ssh = format!("{} #", begun("asked"));
    // With no signal it is Ctrl+C at a terminal, where Git can also ask the user something.
    let interrupt = |args: &[&str], sign: &str, signal: Option<i32>, shim: Option<&Path>| {
        use std::{
            io::Write,
            os::{fd::FromRawFd, unix::process::CommandExt},
        };
        let _ = fs::remove_file(root.join(sign));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca"));
        if let Some(bin) = shim {
            let path = std::env::var_os("PATH").unwrap();
            let dirs = std::iter::once(bin.to_owned()).chain(std::env::split_paths(&path));
            cmd.env("PATH", std::env::join_paths(dirs).unwrap())
                .env("ORIGINAL_PATH", path)
                .env("SIGNALS", root);
        }
        let mut keys = None;
        if signal.is_none() || shim.is_some() {
            let (mut ours, mut its, none) = (0, 0, std::ptr::null_mut());
            // SAFETY: both are open and belong to nobody else once this succeeds. The hook calls
            // only what a child may call before it becomes another program.
            unsafe {
                let made = libc::openpty(&mut ours, &mut its, none, none.cast(), none.cast());
                assert_eq!(made, 0);
                // Nobody reads what is echoed, and macOS lets the command end only after that.
                let mut mode = std::mem::zeroed();
                assert_eq!(libc::tcgetattr(its, &mut mode), 0);
                mode.c_lflag &= !libc::ECHO;
                assert_eq!(libc::tcsetattr(its, libc::TCSANOW, &mode), 0);
                keys = Some(fs::File::from_raw_fd(ours));
                cmd.stdin(fs::File::from_raw_fd(its)).pre_exec(|| {
                    if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let ssh = if let Some(keys) = &mut keys {
            keys.write_all(b"yes\n").unwrap();
            format!("read answer </dev/tty; {ssh}")
        } else {
            ssh.clone()
        };
        let child = cmd
            .current_dir(root)
            .env("RUCA_HOME", root.join("profile"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("empty-config"))
            // A server that never answers.
            .env("GIT_SSH_COMMAND", &ssh)
            .env("GIT_SSH_VARIANT", "simple")
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(90);
        while !root.join(sign).exists() {
            assert!(Instant::now() < until, "{args:?} never began");
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(signal) = signal {
            // Only to Ruca: it has to stop Git itself.
            assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
        } else {
            keys.as_mut().unwrap().write_all(b"\x03").unwrap();
        }
        let asked = Instant::now();
        let out = child.wait_with_output().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(30), "{args:?}");
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let clean = |signal: Option<i32>, error: &str| {
        assert_eq!(
            git(&main, &["branch", "--format=%(refname:short)"]),
            "main",
            "{signal:?}: {error}"
        );
        assert_eq!(git(&main, &["worktree", "list"]).lines().count(), 1);
        assert!(!root.join("copy").exists());
        for lock in [
            "index.lock",
            "HEAD.lock",
            "packed-refs.lock",
            "shallow.lock",
        ] {
            assert!(!main.join(".git").join(lock).exists(), "{lock}");
        }
    };
    let create = [
        "worktree", "create", "--repo", "main", "--name", "copy", "--path", "copy",
    ];
    let refreshed = [&create[..], &["--base", "origin/main", "--refresh-base"]].concat();
    for signal in [Some(libc::SIGINT), Some(libc::SIGTERM), None] {
        for args in [
            &refreshed[..],
            &[
                "worktree",
                "prepare-base",
                "--repo",
                "main",
                "--base",
                "main",
                "--remote",
                "origin",
            ],
            &["review", "--worktree", "main", "prepare-base", "pr", "7"],
        ] {
            let error = interrupt(args, "asked", signal, None);
            assert!(error.contains("The fetch was stopped."), "{error}");
            clean(signal, &error);
        }
        git(&main, &["config", "filter.slow.smudge", &begun("writes")]);
        let error = interrupt(&create, "writes", signal, None);
        assert!(error.contains("cancelled"), "{error}");
        clean(signal, &error);
    }

    // Keep Git's signal handler busy long enough for Ruca to see the interrupt.
    // All cases have a terminal. Only Ctrl+C also reaches the checkout directly.
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let shim = bin.join("git");
    fs::write(
        &shim,
        r#"#!/bin/sh
case " $* " in
    *" worktree add "*)
        trap 'echo TERM >> "$SIGNALS/received"; exit 143' TERM
        if test -f "$SIGNALS/ignore-int"; then
            trap '' INT
        else
            trap 'trap "" INT; echo INT >> "$SIGNALS/received"; sleep 0.25; echo done >> "$SIGNALS/received"; exit 130' INT
        fi
        echo > "$SIGNALS/ready"
        while :; do sleep 0.05; done
        ;;
esac
PATH="$ORIGINAL_PATH"
exec git "$@"
"#,
    )
    .unwrap();
    program::executable(&shim).unwrap();
    let received = root.join("received");
    for (signal, ignore_int, expected) in [
        (None, false, "INT\ndone\n"),
        (Some(libc::SIGINT), false, "INT\ndone\n"),
        (Some(libc::SIGTERM), false, "TERM\n"),
        (Some(libc::SIGINT), true, "TERM\n"),
    ] {
        if ignore_int {
            fs::write(root.join("ignore-int"), "").unwrap();
        }
        fs::write(&received, "").unwrap();
        let error = interrupt(&create, "ready", signal, Some(&bin));
        assert!(error.contains("cancelled"), "{error}");
        assert_eq!(
            fs::read_to_string(&received).unwrap(),
            expected,
            "{signal:?}"
        );
        clean(signal, &error);
    }

    // A hook that hangs ends too. All files are there by then, and Ruca says so.
    git(&main, &["config", "filter.slow.smudge", "cat"]);
    git(&main, &["config", "core.hooksPath", ".git/hooks"]);
    let hook = main.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, format!("#!/bin/sh\n{}\n", begun("hook"))).unwrap();
    fs::set_permissions(hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    for (name, signal) in [("copy", Some(libc::SIGINT)), ("other", None)] {
        let create = create.map(|arg| if arg == "copy" { name } else { arg });
        let error = interrupt(&create, "hook", signal, None);
        assert!(error.contains("remains on disk"), "{error}");
        assert_eq!(
            fs::read_to_string(root.join(name).join("slow")).unwrap(),
            "text"
        );
    }
}

/// Linux lets a folder have such a name. macOS does not, but Git can still have it on record,
/// for a worktree that is gone by now.
#[cfg(unix)]
#[test]
fn a_worktree_with_an_undecodable_path_does_not_hide_the_others() {
    use std::os::unix::ffi::OsStrExt;
    let t = tempfile::tempdir().unwrap();
    let root = &ruca_workspace::canonical_path(t.path()).unwrap();
    ok(root, &["repo", "create", "--path", "main"]);
    for path in ["outer", "beside", "outer/odd"] {
        let name = path.replace('/', "-");
        ok(
            root,
            &[
                "worktree", "create", "--repo", "main", "--name", &name, "--path", path,
            ],
        );
    }
    let odd = root
        .join("outer")
        .join(std::ffi::OsStr::from_bytes(b"odd-\xff"));
    let moved = fs::rename(root.join("outer/odd"), &odd).is_ok();
    let record = root.join("main/.git/worktrees/odd");
    let mut line = odd.as_os_str().as_bytes().to_vec();
    line.extend(b"/.git\n");
    fs::write(record.join("gitdir"), line).unwrap();
    // Git leaves a worktree that it cannot find in the list as long as it is locked.
    fs::write(record.join("locked"), "").unwrap();

    for args in [
        &["worktree", "list"][..],
        &["worktree", "list", "--repo", "main"],
    ] {
        let (success, listed, warning) = text(root, args);
        assert!(success, "{warning}");
        let listed: Value = serde_json::from_str(&listed).unwrap();
        let paths: Vec<_> = listed["result"]["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| Path::new(row["path"].as_str().unwrap()).to_owned())
            .collect();
        assert_eq!(paths.len(), 3, "{paths:?}");
        for name in ["main", "outer", "beside"] {
            assert!(paths.contains(&root.join(name)), "{paths:?}");
        }
        assert_eq!(
            warning.contains("odd-\u{fffd}: its path"),
            moved,
            "{warning}"
        );
    }
    ok(
        root,
        &["worktree", "preview-removal", "--worktree", "beside"],
    );
    if moved {
        // A removal of the worktree around it would take it along.
        let (success, _, error) = text(
            root,
            &["worktree", "preview-removal", "--worktree", "outer"],
        );
        assert!(!success && error.contains("odd-\u{fffd}"), "{error}");
        // From inside it, "active" must not fall back to the worktree around it.
        let out = Command::new(env!("CARGO_BIN_EXE_ruca"))
            .current_dir(&odd)
            .env("RUCA_HOME", root.join("profile"))
            .args(["worktree", "current"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success());
        assert!(error.contains("not valid UTF-8"), "{error}");
    }
}

#[cfg(unix)]
#[test]
fn a_project_out_of_reach_does_not_hide_the_worktrees_of_the_others() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fs::create_dir(root.join("shut")).unwrap();
    ok(root, &["repo", "create", "--path", "shut/hidden"]);
    ok(root, &["repo", "create", "--path", "good"]);
    let mode = |mode| {
        fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o000);
    let listed = text(root, &["worktree", "list"]);
    mode(0o700);
    let (success, listed, warning) = listed;
    assert!(success, "{warning}");
    assert!(warning.contains("hidden"), "{warning}");
    assert!(listed.contains("good"), "{listed}");
}

#[cfg(unix)]
#[test]
fn unstaging_an_undecodable_name_succeeds_in_json_too() {
    use std::os::unix::ffi::OsStrExt;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    let work = root.join("main");
    fs::write(work.join("value"), "x").unwrap();
    let blob = git(&work, &["hash-object", "-w", "value"]);
    let raw = std::ffi::OsStr::from_bytes(b"odd-\xff");
    let mut entry = format!("100644,{blob},").into_bytes();
    entry.extend(raw.as_bytes());
    let added = Command::new("git")
        .arg("-C")
        .arg(&work)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(std::ffi::OsStr::from_bytes(&entry))
        .status()
        .unwrap();
    assert!(added.success());
    let out = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .current_dir(root)
        .env("RUCA_HOME", root.join("profile"))
        .args(["--json", "git", "--worktree", "main", "unstage"])
        .arg(raw)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(shown["result"]["unstaged"][0], "odd-\u{fffd}");
    assert_eq!(git(&work, &["ls-files"]), "");
}

#[test]
fn a_file_that_cannot_be_opened_is_named() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    for args in [
        &["repo", "import", "--file", "absent.json"][..],
        &["profile", "import", "--file", "absent.json"],
        &["cleanup", "rules", "--file", "absent.json"],
        &["project", "group", "update-many", "absent.json"],
        &["worktree", "show", "--worktree", "absent.json"],
    ] {
        let (success, _, error) = text(root, args);
        assert!(!success && error.contains("absent.json"), "{error}");
    }
}

#[test]
fn one_session_that_cannot_be_stopped_does_not_keep_the_others_running() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    ok(root, &["repo", "create", "--path", "main"]);
    let made = ok(
        root,
        &[
            "worktree", "create", "--repo", "main", "--name", "fix", "--path", "fix",
        ],
    );
    let head = made["worktree"]["head"].as_str().unwrap();
    let ids = [1, 2, 3].map(|n| format!("00000000-0000-4000-8000-00000000000{n}"));
    let sessions = ids
        .each_ref()
        .map(|id| running_session(root, id, &root.join("fix")));
    // The second in every order of the list.
    sessions[1]
        .1
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE ON session BEGIN SELECT RAISE(ABORT,'no'); END",
        )
        .unwrap();
    let (success, _, error) = text(
        root,
        &[
            "worktree",
            "remove",
            "--worktree",
            "fix",
            "--expect-head",
            head,
        ],
    );
    assert!(!success && error.contains("may still run"), "{error}");
    let stopped = sessions.each_ref().map(|(_, db)| {
        db.query_row("SELECT stop FROM session", [], |r| r.get::<_, bool>(0))
            .unwrap()
    });
    assert_eq!(stopped, [true, false, true]);
}
