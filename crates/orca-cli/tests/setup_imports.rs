use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
fn cli(dir: &Path, args: &[&str]) -> Value {
    let r = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .current_dir(dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("GIT_AUTHOR_NAME", "Ruca test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Ruca test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(
        r.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&r.stderr)
    );
    serde_json::from_slice::<Value>(&r.stdout).unwrap()["result"].clone()
}
fn imports(dir: &Path) -> Value {
    cli(
        dir,
        &["repo", "settings", "--repo", "project", "setup-imports"],
    )["candidates"]
        .clone()
}
fn put(repo: &Path, path: &str, data: impl AsRef<[u8]>) {
    let p = repo.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}
#[test]
fn owner_cli_inspects_all_nine_providers_without_running_their_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    cli(root, &["repo", "create", "--path", "project"]);
    let r = root.join("project");
    put(
        &r,
        ".superset/config.json",
        r#"{"setup":["base"],"teardown":"end","cwd":"skip"}"#,
    );
    put(
        &r,
        ".superset/config.local.json",
        r#"{"setup":{"before":"first","after":"last","extra":true}}"#,
    );
    put(
        &r,
        ".conductor/settings.toml",
        "[scripts]\nsetup='shared'\nrun='server'\narchive='remove'\n",
    );
    put(
        &r,
        ".conductor/settings.local.toml",
        "[scripts]\nsetup = ['local','setup']\n",
    );
    put(&r, "conductor.json", r#"{"scripts":{"setup":"legacy"}}"#);
    put(
        &r,
        ".codex/environments/environment.toml",
        "[setup]\nscript = '''\ntouch SHOULD_NOT_EXIST\n'''\n[cleanup]\nscript='tidy'\n[actions.build]\ncommand='skip'\n",
    );
    put(
        &r,
        "cmux.json",
        r#"{"commands":[{"title":"Workspace Setup","command":"root cmux"}]}"#,
    );
    put(
        &r,
        ".cmux/cmux.json",
        r#"{"commands":[{"name":"other","command":"echo other"},{"title":"prepare setup","keywords":["init"],"command":"cmux setup","cwd":"skip"}]}"#,
    );
    put(
        &r,
        ".cursor/environment.json",
        "\u{feff}{/*test*/\"install\":[\"a\",\"b\",],\"terminals\":[1],}",
    );
    put(
        &r,
        ".capy/setup.json",
        r#"{"scripts":{"initialize":["init","go"],"refresh":"later"},"commands":[]}"#,
    );
    put(&r, "package.json", r#"{"packageManager":"pnpm@10"}"#);
    put(
        &r,
        ".github/workflows/copilot-setup-steps.yml",
        r#"reuse: &defaults
  shell: bash
jobs:
  copilot-setup-steps:
    defaults:
      run:
        <<: *defaults
    steps:
      - uses: actions/checkout@v4
      - run: echo "$GITHUB_WORKSPACE"
      - run: echo two
        working-directory: sub
      - run: sudo echo runner-only
      - uses: vendor/action@v1
      - run: echo optional
        if: false
      - run: echo outside
        working-directory: ../sibling
"#,
    );
    put(
        &r,
        ".devcontainer/devcontainer.json",
        r#"{"onCreateCommand":{"z":"pwd","a":"echo ${containerWorkspaceFolder}"},"updateContentCommand":["go","get"],"postCreateCommand":["echo","with space"],"features":{"x":{}}}"#,
    );
    let rows = imports(root);
    let rows = rows.as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["provider"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "superset",
            "conductor",
            "codex",
            "cmux",
            "cursor",
            "capy",
            "package-manager",
            "copilot",
            "devcontainer"
        ]
    );
    assert_eq!(rows[0]["setup"], "first\nbase\nlast");
    assert_eq!(rows[0]["archive"], "end");
    assert_eq!(
        rows[0]["unsupportedFields"],
        json!(["cwd", "config.local.setup.extra"])
    );
    assert_eq!(rows[1]["setup"], "local\nsetup");
    assert_eq!(rows[1]["archive"], "remove");
    assert_eq!(rows[1]["files"].as_array().unwrap().len(), 2);
    assert_eq!(rows[1]["unsupportedFields"], json!(["scripts.run"]));
    assert_eq!(rows[2]["setup"], "touch SHOULD_NOT_EXIST");
    assert_eq!(rows[2]["archive"], "tidy");
    assert_eq!(rows[2]["unsupportedFields"], json!(["[actions.build]"]));
    assert_eq!(rows[3]["setup"], "cmux setup");
    assert_eq!(rows[3]["unsupportedFields"], json!(["commands.1.cwd"]));
    assert_eq!(rows[4]["setup"], "a\nb");
    assert_eq!(rows[4]["unsupportedFields"], json!(["terminals"]));
    assert_eq!(rows[5]["unsupportedFields"], json!(["scripts.refresh"]));
    assert_eq!(rows[6]["setup"], "pnpm install");
    assert_eq!(
        rows[7]["setup"],
        "(\necho \"${ORCA_WORKTREE_PATH}\"\n)\n(\ncd sub || exit 1\necho two\n)"
    );
    assert_eq!(
        rows[7]["unsupportedFields"],
        json!([
            "steps.3.run",
            "steps.4.uses",
            "steps.5.if",
            "steps.6.working-directory"
        ])
    );
    assert_eq!(rows[8]["setup"], "pwd\necho ${ORCA_WORKTREE_PATH}\ngo get");
    assert_eq!(
        rows[8]["unsupportedFields"],
        json!(["features", "postCreateCommand"])
    );
    assert!(!r.join("SHOULD_NOT_EXIST").exists() && !root.join("SHOULD_NOT_EXIST").exists());
    fs::remove_file(r.join(".conductor/settings.toml")).unwrap();
    fs::remove_file(r.join(".conductor/settings.local.toml")).unwrap();
    assert_eq!(imports(root)[1]["setup"], "legacy");
}

#[test]
fn malformed_private_or_nested_files_do_not_hide_independent_candidates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    cli(root, &["repo", "create", "--path", "project"]);
    let r = root.join("project");
    put(
        &r,
        ".capy/setup.json",
        r#"{"scripts":{"initialize":"keep"}}"#,
    );
    put(&r, ".conductor/settings.toml", "[scripts]\nrun='only'");
    put(&r, "conductor.json", r#"{"scripts":{"setup":"inactive"}}"#);
    put(&r, ".cursor/environment.json", [0xff, 0xab]);
    put(&r, ".superset/config.json", vec![b'x'; 256 * 1024 + 1]);
    put(&r, "package.json", [0xff]);
    put(
        &r,
        ".cmux/cmux.json",
        r#"{"commands":[{"title":"Setup","command":"nested"}]}"#,
    );
    cli(
        root,
        &["repo", "add", "--kind", "folder", "--path", "project/.cmux"],
    );
    put(&r, ".devcontainer/.git", "gitdir: /elsewhere");
    put(
        &r,
        ".devcontainer/devcontainer.json",
        r#"{"onCreateCommand":"nested git"}"#,
    );
    #[cfg(unix)]
    {
        let foreign = root.join("outside");
        put(&foreign, "environment.toml", "[setup]\nscript='secret'");
        fs::create_dir(r.join(".codex")).unwrap();
        std::os::unix::fs::symlink(&foreign, r.join(".codex/environments")).unwrap();
        fs::create_dir_all(r.join(".github/workflows")).unwrap();
        let external = foreign.join("copilot.yml");
        fs::write(
            &external,
            "jobs: {copilot-setup-steps: {steps: [{run: private}]}}",
        )
        .unwrap();
        fs::hard_link(
            external,
            r.join(".github/workflows/copilot-setup-steps.yml"),
        )
        .unwrap();
    }
    let rows = imports(root);
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(rows[0]["setup"], "keep");
}
