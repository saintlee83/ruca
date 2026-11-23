use orca_workspace::canonical_path;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn orca(root: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_orca"))
        .args(args)
        .env("ORCA_RUST_HOME", root.join("profile"))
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
            env!("CARGO_BIN_EXE_orca"),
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
            env!("CARGO_BIN_EXE_orca"),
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
    let output = Command::new(env!("CARGO_BIN_EXE_orca"))
        .args(["agent", "launch", "--agent", "codex", "--prompt", prompt])
        .current_dir(&root)
        .env("PATH", &root)
        .env("ORCA_RUST_HOME", root.join("profile"))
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
