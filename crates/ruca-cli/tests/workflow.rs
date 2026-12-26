use ruca_workspace::canonical_path;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn orca(root: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ruca"))
        .args(args)
        .env("RUCA_HOME", root.join("profile"))
        .current_dir(cwd)
        .output()
        .unwrap()
}

fn json(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn default_project_parent_is_persisted_and_named_creation_never_clobbers() {
    let tmp = tempdir().unwrap();
    let run = |args: &[&str]| orca(tmp.path(), tmp.path(), args);
    let parent = tmp.path().join("new projects");
    let path = parent.to_str().unwrap();
    let get = ["repo", "default-create-parent", "--json"];
    let default = json(run(&get))["result"]["parentPath"].clone();
    assert!(Path::new(default.as_str().unwrap()).ends_with("ruca/projects"));
    json(run(&[
        "repo",
        "default-create-parent",
        "--set",
        path,
        "--json",
    ]));
    assert_eq!(json(run(&get))["result"]["parentPath"], path);
    assert!(
        !run(&["repo", "default-create-parent", "--set", "."])
            .status
            .success()
    );
    for name in ["", "..", ".git", "outside/child", r"..\escape"] {
        assert!(
            !run(&["repo", "create", "--name", name, "--kind", "folder"])
                .status
                .success()
        );
    }
    assert!(!parent.exists());
    let create = [
        "repo", "create", "--name", " demo ", "--kind", "folder", "--json",
    ];
    json(run(&create));
    let marker = parent.join("demo/marker");
    fs::write(&marker, b"keep").unwrap();
    assert!(!run(&create).status.success());
    assert_eq!(fs::read(marker).unwrap(), b"keep");
    assert_eq!(
        json(run(&["repo", "default-create-parent", "--reset", "--json"]))["result"]["parentPath"],
        default
    );
}

#[test]
fn ruca_home_takes_precedence_and_previous_profile_remains_readable() {
    let tmp = tempdir().unwrap();
    let old = tmp.path().join("old");
    let new = tmp.path().join("new");
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let call = |profile: Option<&Path>, args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ruca"));
        c.env_remove("RUCA_HOME").env("ORCA_RUST_HOME", &old);
        if let Some(path) = profile {
            c.env("RUCA_HOME", path);
        }
        c.args(args).output().unwrap()
    };
    json(call(
        None,
        &[
            "repo",
            "add",
            "--kind",
            "folder",
            "--path",
            repo.to_str().unwrap(),
            "--json",
        ],
    ));
    let list = ["repo", "list", "--json"];
    assert_eq!(
        json(call(None, &list))["result"]["repos"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        json(call(Some(&new), &list))["result"]["repos"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!call(Some(Path::new("relative")), &list).status.success());
}

#[test]
fn current_and_exec_select_the_innermost_registered_workspace_after_a_project_moves() {
    let temp = tempdir().unwrap();
    let root = canonical_path(temp.path()).unwrap();
    let nested = root.join("nested");
    let removed = root.join("unavailable");
    fs::create_dir_all(nested.join("subdir")).unwrap();
    fs::create_dir(&removed).unwrap();
    for path in [&root, &nested, &removed] {
        let data = json(orca(
            &root,
            &root,
            &[
                "repo",
                "add",
                "--kind",
                "folder",
                "--path",
                path.to_str().unwrap(),
                "--json",
            ],
        ));
        assert_eq!(data["result"]["repo"]["path"], path.to_str().unwrap());
    }
    fs::rename(removed, root.join("moved")).unwrap();
    let from = nested.join("subdir");
    let data = json(orca(&root, &from, &["worktree", "current", "--json"]));
    assert_eq!(data["result"]["worktree"]["path"], nested.to_str().unwrap());
    // The child uses the same isolated profile, with its working directory set by the parent CLI.
    let data = json(orca(
        &root,
        &from,
        &[
            "exec",
            "--",
            env!("CARGO_BIN_EXE_ruca"),
            "worktree",
            "current",
            "--json",
        ],
    ));
    assert_eq!(data["result"]["worktree"]["path"], nested.to_str().unwrap());
    let unknown = orca(
        &root,
        &from,
        &[
            "exec",
            "--worktree",
            root.join("moved").to_str().unwrap(),
            "--",
            env!("CARGO_BIN_EXE_ruca"),
            "--version",
        ],
    );
    assert!(!unknown.status.success());
}

#[cfg(unix)]
#[test]
fn agent_prompt_is_a_single_literal_argument_and_exit_status_reaches_the_caller() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir().unwrap();
    let root = canonical_path(temp.path()).unwrap();
    let agent = root.join("codex");
    fs::write(
        &agent,
        "#!/bin/sh\n[ \"$#\" -eq 2 ] && [ \"$1\" = -- ] || exit 99\nprintf '%s' \"$2\"\nexit 37\n",
    )
    .unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    json(orca(
        &root,
        &root,
        &["repo", "add", "--kind", "folder", "--path", ".", "--json"],
    ));
    let prompt = "-a test 'single quotes'\n$HOME";
    let output = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .args(["agent", "launch", "--agent", "codex", "--prompt", prompt])
        .current_dir(&root)
        .env("PATH", &root)
        .env("RUCA_HOME", root.join("profile"))
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(37),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, prompt.as_bytes());
}

#[test]
fn stale_git_metadata_only_blocks_the_workspace_that_uses_it() {
    let temp = tempdir().unwrap();
    let root = canonical_path(temp.path()).unwrap();
    let stale = root.join("stale-repo");
    let good = root.join("folder");
    fs::create_dir(&stale).unwrap();
    fs::create_dir(&good).unwrap();
    assert!(
        Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&stale)
            .status()
            .unwrap()
            .success()
    );
    json(orca(
        &root,
        &stale,
        &["repo", "add", "--path", ".", "--json"],
    ));
    for path in [&root, &good] {
        json(orca(
            &root,
            path,
            &["repo", "add", "--path", ".", "--kind", "folder", "--json"],
        ));
    }
    fs::rename(stale.join(".git"), root.join("old-metadata")).unwrap();
    let row = json(orca(&root, &good, &["worktree", "current", "--json"]));
    assert_eq!(row["result"]["worktree"]["path"], good.to_str().unwrap());
    let error = orca(&root, &stale, &["worktree", "current"]);
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains(stale.to_str().unwrap()));
}

#[test]
fn index_commands_preserve_literal_paths_working_changes_and_git_hooks() {
    let temp = tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.name", "Fixture"],
        vec!["config", "user.email", "fixture@example.invalid"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        assert!(git(&args).status.success());
    }
    json(orca(
        temp.path(),
        &repo,
        &["repo", "add", "--path", ".", "--json"],
    ));
    let literal = "bracket[12].txt";
    fs::write(repo.join(literal), "staged content").unwrap();
    fs::write(repo.join("bracket1.txt"), "untracked").unwrap();
    let run = |args: &[&str]| orca(temp.path(), &repo, args);
    json(run(&["git", "stage", "--json", "--", literal]));
    assert_eq!(
        String::from_utf8(git(&["ls-files"]).stdout).unwrap().trim(),
        literal
    );
    json(run(&["git", "unstage", "--json", "--", literal]));
    assert!(git(&["ls-files"]).stdout.is_empty());
    assert!(!run(&["git", "stage", "../escape"]).status.success());
    json(run(&["git", "stage", "--json", "--", literal]));
    fs::write(repo.join(literal), "working changes").unwrap();
    let body = temp.path().join("message");
    fs::write(&body, "subject\n\nbody line\n").unwrap();
    json(run(&[
        "git",
        "commit",
        "--json",
        "-F",
        body.to_str().unwrap(),
    ]));
    assert_eq!(
        git(&["show", &format!("HEAD:{literal}")]).stdout,
        b"staged content"
    );
    assert_eq!(fs::read(repo.join(literal)).unwrap(), b"working changes");
    assert!(
        String::from_utf8(git(&["log", "-1", "--format=%B"]).stdout)
            .unwrap()
            .contains("subject\n\nbody line")
    );
    let hash = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout).unwrap();
    let sha = hash.trim();
    for (command, key, expected) in [
        (vec!["git", "branches", "--json"], "branches", sha),
        (
            vec!["git", "history", "--path", literal, "--json"],
            "history",
            sha,
        ),
        (
            vec!["git", "commit-diff", sha, "--path", literal, "--json"],
            "diff",
            "+staged content",
        ),
        (
            vec![
                "git", "blame", literal, "--start", "1", "--end", "1", "--json",
            ],
            "blame",
            "1)",
        ),
    ] {
        let output = json(run(&command));
        assert!(
            output["result"][key]["text"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{command:?}: {output}"
        );
    }
    assert!(!run(&["git", "blame", "../outside"]).status.success());
    assert!(
        !run(&["git", "commit-diff", "--help-malformed-revision"])
            .status
            .success()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hooks = repo.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        assert!(
            git(&["config", "core.hooksPath", hooks.to_str().unwrap()])
                .status
                .success()
        );
        let hook = hooks.join("pre-commit");
        fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        json(run(&["git", "stage", "--json", literal]));
        assert!(!run(&["git", "commit", "-m", "must fail"]).status.success());
        assert_eq!(git(&["rev-list", "--count", "HEAD"]).stdout, b"1\n");
        assert!(!git(&["diff", "--cached", "--name-only"]).stdout.is_empty());
    }
    fs::remove_file(repo.join(literal)).unwrap();
    fs::write(repo.join("new-file"), "new").unwrap();
    fs::write(repo.join("skip.tmp"), "ignored").unwrap();
    fs::write(repo.join(".git/info/exclude"), "*.tmp\n").unwrap();
    assert!(
        !run(&["git", "stage", "--scope", "all", "new-file"])
            .status
            .success()
    );
    assert_eq!(
        json(run(&["git", "stage", "--json", "--scope", "tracked"]))["result"]["stagedScope"],
        "tracked"
    );
    assert!(git(&["ls-files"]).stdout.is_empty());
    assert_eq!(
        json(run(&["git", "stage", "--json", "--scope", "all"]))["result"]["stagedScope"],
        "all"
    );
    let staged = String::from_utf8(git(&["ls-files"]).stdout).unwrap();
    assert!(staged.lines().any(|name| name == "new-file"));
    assert!(!staged.lines().any(|name| name == "skip.tmp"));
}

#[test]
fn local_branch_changes_protect_unrelated_work_and_recover_conflicted_picks() {
    let tmp = tempdir().unwrap();
    let work = tmp.path().join("repo");
    fs::create_dir(&work).unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .current_dir(&work)
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    let action = |args: &[&str], success: bool| {
        let mut command = vec!["git", "--json"];
        command.extend(args);
        let o = orca(tmp.path(), &work, &command);
        assert_eq!(
            o.status.success(),
            success,
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        if success {
            json(o)["result"]["git"]["commit"]
                .as_str()
                .unwrap()
                .to_owned()
        } else {
            String::new()
        }
    };
    git(&["init", "-q", "-b", "main"]);
    // The byte-for-byte assertions below include files restored by Git.
    git(&["config", "core.autocrlf", "false"]);
    git(&["config", "user.name", "Owner"]);
    git(&["config", "user.email", "owner@example.invalid"]);
    fs::write(work.join("value"), "base\n").unwrap();
    git(&["add", "value"]);
    git(&["commit", "-qm", "base"]);
    let base = git(&["rev-parse", "HEAD"]);
    json(orca(
        tmp.path(),
        &work,
        &["repo", "add", "--path", ".", "--json"],
    ));
    assert_eq!(
        action(&["branch-create", "topic", "--start", &base], true),
        base
    );
    assert_eq!(git(&["branch", "--show-current"]), "main");
    action(&["branch-create", "topic", "--start", &base], false);
    git(&["tag", "-a", "branch-start", "-m", "release", &base]);
    let tag = git(&["rev-parse", "branch-start"]);
    assert_eq!(
        action(&["branch-create", "from-tag", "--start", &tag], true),
        base
    );
    let tree = git(&["rev-parse", "HEAD^{tree}"]);
    action(&["branch-create", "from-tree", "--start", &tree], false);
    action(&["branch-create", "bad..name", "--start", &base], false);
    action(&["detach", "HEAD~1"], false);
    action(&["switch", "topic"], true);
    fs::write(work.join("value"), "topic\n").unwrap();
    git(&["commit", "-qam", "topic change"]);
    let topic = git(&["rev-parse", "HEAD"]);
    action(&["switch", "main"], true);
    fs::write(work.join("value"), "dirty\n").unwrap();
    action(&["switch", "topic"], false);
    assert_eq!(fs::read_to_string(work.join("value")).unwrap(), "dirty\n");
    git(&["add", "value"]);
    git(&["commit", "-qm", "diverged"]);
    let main = git(&["rev-parse", "HEAD"]);
    action(&["fast-forward", &topic], false);
    action(&["cherry-pick", &topic], false);
    assert_eq!(git(&["rev-parse", "CHERRY_PICK_HEAD"]), topic);
    git(&["branch", "REVERT_HEAD", &main]);
    action(&["sequencer", "revert", "abort"], false);
    assert_eq!(git(&["rev-parse", "CHERRY_PICK_HEAD"]), topic);
    assert_eq!(action(&["sequencer", "cherry-pick", "abort"], true), main);
    action(&["cherry-pick", &topic], false);
    fs::write(work.join("value"), "resolved\n").unwrap();
    git(&["add", "value"]);
    let picked = action(&["sequencer", "cherry-pick", "continue"], true);
    assert_eq!(git(&["rev-parse", "HEAD"]), picked);
    action(&["revert", &picked], true);
    assert_eq!(fs::read_to_string(work.join("value")).unwrap(), "dirty\n");
    assert_eq!(action(&["detach", &base], true), base);
    assert!(git(&["branch", "--show-current"]).is_empty());
    action(&["switch", "topic"], true);
    action(&["branch-create", "ff", "--start", &base], true);
    action(&["switch", "ff"], true);
    assert_eq!(action(&["fast-forward", &topic], true), topic);
    action(&["merge", &main], false);
    assert_eq!(git(&["rev-parse", "MERGE_HEAD"]), main);
    action(&["sequencer", "merge", "abort"], true);
    assert_eq!(git(&["rev-parse", "HEAD"]), topic);
    action(&["rebase", &main], false);
    action(&["sequencer", "rebase", "abort"], true);
    assert_eq!(git(&["branch", "--show-current"]), "ff");
    assert_eq!(git(&["rev-parse", "HEAD"]), topic);
    action(&["merge", &main], false);
    fs::write(work.join("value"), "merged both\n").unwrap();
    git(&["add", "value"]);
    let merged = action(&["sequencer", "merge", "continue"], true);
    assert_eq!(git(&["rev-parse", "HEAD^1"]), topic);
    assert_eq!(git(&["rev-parse", "HEAD^2"]), main);
    assert_eq!(action(&["rebase", &merged], true), merged);
    action(&["branch-create", "replay", "--start", &topic], true);
    action(&["switch", "replay"], true);
    action(&["rebase", &main], false);
    fs::write(work.join("value"), "rebased resolution\n").unwrap();
    git(&["add", "value"]);
    let rebased = action(&["sequencer", "rebase", "continue"], true);
    assert_eq!(git(&["rev-parse", "HEAD"]), rebased);
    assert_eq!(git(&["rev-parse", "HEAD^"]), main);
    assert_eq!(git(&["branch", "--show-current"]), "replay");
    assert_eq!(git(&["status", "--porcelain"]), "");
    // Git refuses to continue or abort a stopped `git am` as a rebase.
    git(&["format-patch", "-1", "-o", "../patches", &topic]);
    let am = || {
        let out = Command::new("git")
            .current_dir(&work)
            .args(["am", "-3", "../patches/0001-topic-change.patch"])
            .output()
            .unwrap();
        assert!(!out.status.success());
    };
    action(&["sequencer", "am", "abort"], false);
    am();
    action(&["sequencer", "rebase", "abort"], false);
    assert_eq!(action(&["sequencer", "am", "abort"], true), rebased);
    am();
    fs::write(work.join("value"), "patched\n").unwrap();
    git(&["add", "value"]);
    let patched = action(&["sequencer", "am", "continue"], true);
    assert_eq!(git(&["rev-parse", "HEAD"]), patched);
    assert_eq!(git(&["rev-parse", "HEAD^"]), rebased);
    assert_eq!(git(&["log", "-1", "--format=%s"]), "topic change");
}

#[test]
fn sha256_branches_and_prefixes_cannot_replace_pinned_commit_ids() {
    let tmp = tempdir().unwrap();
    let work = tmp.path().join("repo");
    fs::create_dir(&work).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(&work)
            .args(args)
            .output()
            .unwrap()
    };
    let init = git(&["init", "-q", "--object-format=sha256", "-b", "main"]);
    if !init.status.success() {
        let message = String::from_utf8_lossy(&init.stderr);
        assert!(
            message.contains("unknown option")
                || message.contains("unsupported")
                || message.contains("not supported"),
            "{message}"
        );
        return;
    }
    assert!(
        git(&[
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=owner@example.invalid",
            "commit",
            "-qm",
            "base",
            "--allow-empty"
        ])
        .status
        .success()
    );
    let fixture = git(&["rev-parse", "HEAD"]);
    assert!(fixture.status.success());
    let oid = std::str::from_utf8(&fixture.stdout).unwrap().trim();
    assert_eq!(oid.len(), 64);
    let numeric_branch = "f".repeat(40);
    assert!(git(&["branch", &numeric_branch]).status.success());
    json(orca(
        tmp.path(),
        &work,
        &["repo", "add", "--path", ".", "--json"],
    ));
    for alias in [&oid[..40], &numeric_branch] {
        assert!(
            !orca(
                tmp.path(),
                &work,
                &["git", "branch-create", "copy", "--start", alias]
            )
            .status
            .success()
        );
        assert!(
            !orca(tmp.path(), &work, &["git", "commit-diff", alias])
                .status
                .success()
        );
        assert!(
            !git(&["show-ref", "--verify", "refs/heads/copy"])
                .status
                .success()
        );
    }
    let reply = json(orca(
        tmp.path(),
        &work,
        &["git", "branch-create", "pinned", "--start", oid, "--json"],
    ));
    assert_eq!(reply["result"]["git"]["commit"], oid);
}

#[cfg(unix)]
#[test]
fn scoped_stage_uses_owner_shared_paths_and_keeps_unmerged_index_entries() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let t = tempdir().unwrap();
    let repo = t.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=user@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init", "-qb", "main"]).status.success());
    fs::write(repo.join("conflict"), "base").unwrap();
    fs::write(
        repo.join("orca.yaml"),
        "worktree:\n  sharedDirectories: [yaml-link, regular]\n",
    )
    .unwrap();
    for args in [
        vec!["add", "."],
        vec!["commit", "-qm", "base"],
        vec!["switch", "-qc", "topic"],
    ] {
        assert!(git(&args).status.success());
    }
    fs::write(repo.join("conflict"), "topic").unwrap();
    assert!(git(&["commit", "-qam", "topic"]).status.success());
    assert!(git(&["switch", "-q", "main"]).status.success());
    fs::write(repo.join("conflict"), "main").unwrap();
    assert!(git(&["commit", "-qam", "main"]).status.success());
    assert!(!git(&["merge", "--no-edit", "topic"]).status.success());
    let conflict = git(&["ls-files", "-u"]).stdout;
    assert!(!conflict.is_empty());
    let run = |args: &[&str]| orca(t.path(), &repo, args);
    json(run(&["repo", "add", "--json", "--path", "."]));
    json(run(&[
        "repo",
        "settings",
        "--repo",
        ".",
        "shared-links",
        "--path",
        "./owner-link/",
        "--json",
    ]));
    assert!(
        !run(&[
            "repo",
            "settings",
            "--repo",
            ".",
            "shared-links",
            "--path",
            "../forbidden"
        ])
        .status
        .success()
    );
    for name in ["owner-link", "yaml-link", "normal-link"] {
        symlink("missing", repo.join(name)).unwrap();
    }
    fs::write(repo.join("regular"), "yes").unwrap();
    let raw = std::ffi::OsStr::from_bytes(b"entry-\xff");
    let literal = match fs::write(repo.join(raw), "literal") {
        Ok(()) => raw,
        Err(e) if e.raw_os_error() == Some(libc::EILSEQ) => {
            // APFS rejects undecodable names at creation. Keep a literal pathspec on this volume.
            let name = std::ffi::OsStr::new("entry-[🦀]");
            fs::write(repo.join(name), "literal").unwrap();
            name
        }
        Err(e) => panic!("could not create the Git path fixture: {e}"),
    };
    json(run(&["git", "stage", "--scope", "all", "--json"]));
    assert_eq!(git(&["ls-files", "-u"]).stdout, conflict);
    let names = git(&["ls-files", "-z"]).stdout;
    let names: Vec<_> = names.split(|&b| b == 0).collect();
    for name in [b"normal-link".as_slice(), b"regular", literal.as_bytes()] {
        assert!(names.contains(&name));
    }
    for name in [b"yaml-link".as_slice(), b"owner-link"] {
        assert!(!names.contains(&name));
    }
}
