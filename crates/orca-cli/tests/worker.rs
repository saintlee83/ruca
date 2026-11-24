use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn call(profile: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_orca"))
        .env("ORCA_RUST_HOME", profile)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}
fn result(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["worker"].clone()
}
fn write_plugin(path: &Path, caps: Value) {
    let manifest = json!({"manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
        "id":"counter","name":"Counter","version":"1.0","main":"main.mjs","capabilities":caps,
        "contributes":{"commands":[{"id":"read","title":"Read"},{"id":"fail","title":"Fail"},{"id":"busy","title":"Busy"}],
        "events":[{"on":"workspace.created"}]}});
    fs::write(path.join("orca-plugin.json"), manifest.to_string()).unwrap();
    fs::write(path.join("main.mjs"),r#"
        export default function activate(orca) {
          orca.events.on('workspace.created', async value => { await orca.storage.set('path',value.path); });
          orca.commands.register('read', async () => [await orca.storage.get('path'),typeof process,typeof fetch]);
          orca.commands.register('fail', async () => { await orca.storage.set('path','wrong'); throw Error('fixture rollback'); });
          orca.commands.register('busy', () => { while(true) {} });
        }
    "#).unwrap();
}

#[test]
fn installed_workers_use_the_snapshot_and_commit_only_successful_private_storage_calls() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("profile");
    let pkg = temp.path().join("plugin");
    fs::create_dir(&pkg).unwrap();
    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    let worker = |args: &[&str]| {
        let mut a = vec!["plugin", "worker"];
        a.extend_from_slice(args);
        call(&profile, &a)
    };
    result(worker(&["install", "--path", pkg.to_str().unwrap()]));
    fs::write(pkg.join("main.mjs"), "throw Error('edited after install')").unwrap();
    result(worker(&[
        "emit",
        "counter",
        "workspace.created",
        "--payload",
        r#"{"path":"한글/a"}"#,
    ]));
    assert!(!worker(&["run", "counter", "fail"]).status.success());
    assert_eq!(
        result(worker(&["run", "counter", "read"]))["value"],
        json!(["한글/a", "undefined", "undefined"])
    );
    assert!(!worker(&["emit", "counter", "undeclared"]).status.success());
    assert!(!worker(&["run", "counter", "busy"]).status.success());
    let other = temp.path().join("other");
    fs::create_dir(&other).unwrap();
    write_plugin(&other, json!([]));
    assert!(
        !worker(&["install", "--path", other.to_str().unwrap()])
            .status
            .success()
    );
    write_plugin(&pkg, json!([]));
    result(worker(&["install", "--path", pkg.to_str().unwrap()]));
    let denied = worker(&["run", "counter", "read"]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("Missing capability"));
    result(worker(&["remove", "counter"]));
    assert_eq!(result(worker(&["list"])), json!([]));
}

#[test]
fn worktree_creation_dispatches_to_capability_scoped_installed_workers() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let pkg = temp.path().join("plugin");
    fs::create_dir(&pkg).unwrap();
    let profile = temp.path().join("profile");
    write_plugin(
        &pkg,
        json!([{"kind":"storage:own"},{"kind":"workspace:read"}]),
    );
    result(call(
        &profile,
        &[
            "plugin",
            "worker",
            "install",
            "--path",
            pkg.to_str().unwrap(),
        ],
    ));
    let added = call(&profile, &["repo", "add", "--path", repo.to_str().unwrap()]);
    assert!(added.status.success());
    let tree = temp.path().join("tree");
    let created = call(
        &profile,
        &[
            "worktree",
            "create",
            "--repo",
            repo.to_str().unwrap(),
            "--name",
            "feature-fixture",
            "--path",
            tree.to_str().unwrap(),
        ],
    );
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let read = || {
        result(call(
            &profile,
            &["plugin", "worker", "run", "counter", "read"],
        ))["value"][0]
            .clone()
    };
    assert_eq!(
        read().as_str().unwrap(),
        orca_workspace::canonical_path(&tree)
            .unwrap()
            .to_str()
            .unwrap()
    );
    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    result(call(
        &profile,
        &[
            "plugin",
            "worker",
            "install",
            "--path",
            pkg.to_str().unwrap(),
        ],
    ));
    let other = temp.path().join("other");
    assert!(
        call(
            &profile,
            &[
                "worktree",
                "create",
                "--repo",
                repo.to_str().unwrap(),
                "--name",
                "second",
                "--path",
                other.to_str().unwrap()
            ]
        )
        .status
        .success()
    );
    assert_eq!(
        read().as_str().unwrap(),
        orca_workspace::canonical_path(&tree)
            .unwrap()
            .to_str()
            .unwrap()
    );
}
