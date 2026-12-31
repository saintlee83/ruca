use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn call(profile: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ruca"))
        .env("RUCA_HOME", profile)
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
fn worker_and_owner_share_declared_settings_and_keep_private_data_separate() {
    let temp = tempfile::tempdir().unwrap();
    let pkg = temp.path().join("plugin");
    let profile = temp.path().join("profile");
    fs::create_dir(&pkg).unwrap();
    write_plugin(
        &pkg,
        json!([{"kind":"settings:own"},{"kind":"storage:own"}]),
    );
    let manifest_path = pkg.join("orca-plugin.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["contributes"]["settings"] = json!([
        {"key":"mode","title":"Order","type":"string","enum":["first","last"],"default":"first"},
        {"key":"count","title":"Count","type":"integer","minimum":1,"maximum":3},
        {"key":"symbol","title":"Symbol","type":"string","maxLength":2}
    ]);
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    fs::write(pkg.join("main.mjs"),r#"
        export default function(orca) {
          orca.commands.register('read', async args => {
            const changed = [];
            const watch = orca.settings.onDidChange(e => changed.push(e.key));
            if (args) await orca.settings.set(args.key, args.value);
            watch.dispose();
            return [await orca.settings.get(), await orca.storage.get('mode'), changed, orca.grantedCapabilities];
          });
          orca.commands.register('fail', async () => {
            await orca.settings.set('mode','first');
            await orca.storage.set('mode','partial');
            await orca.settings.set('count',3.5);
          });
        }
    "#).unwrap();
    let run = |args: &[&str]| worker(&profile, args);
    result(run(&["install", "--path", pkg.to_str().unwrap()]));
    assert_eq!(
        result(run(&["setting", "counter"])),
        json!({"mode":"first"})
    );
    assert_eq!(
        result(run(&["setting", "counter", "count", "--value", "2"])),
        json!(2)
    );
    assert!(
        !run(&["setting", "counter", "count", "--value", "4"])
            .status
            .success()
    );
    let out = result(run(&[
        "run",
        "counter",
        "read",
        "--args",
        r#"{"key":"mode","value":"last"}"#,
    ]));
    assert_eq!(
        out["value"],
        json!([{"mode":"last","count":2},null,["mode"],["settings:own","storage:own"]])
    );
    assert!(!run(&["run", "counter", "fail"]).status.success());
    assert_eq!(
        result(run(&["run", "counter", "read"]))["value"][0]["mode"],
        "last"
    );
    assert_eq!(
        result(run(&["run", "counter", "read"]))["value"][1],
        Value::Null
    );
    assert!(
        !run(&[
            "run",
            "counter",
            "read",
            "--args",
            r#"{"key":"symbol","value":"🔥a"}"#
        ])
        .status
        .success()
    );
    assert!(
        !run(&[
            "run",
            "counter",
            "read",
            "--args",
            r#"{"key":"__proto__","value":42}"#
        ])
        .status
        .success()
    );
    result(run(&[
        "run",
        "counter",
        "read",
        "--args",
        r#"{"key":"private","value":{"x":2}}"#,
    ]));
    assert!(
        result(run(&["setting", "counter"]))
            .get("private")
            .is_none()
    );
    assert!(
        !run(&["setting", "counter", "private", "--value", "3"])
            .status
            .success()
    );
    manifest["contributes"]["settings"][0]["default"] = json!("last");
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    update(&profile, &pkg);
    assert_eq!(result(run(&["setting", "counter", "count"])), 2);
    assert_eq!(
        result(run(&["setting", "counter", "count", "--reset"])),
        Value::Null
    );
    assert_eq!(
        result(run(&["setting", "counter", "mode", "--reset"])),
        "last"
    );
    manifest["capabilities"] = json!([]);
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    assert!(
        !run(&["install", "--path", pkg.to_str().unwrap()])
            .status
            .success()
    );
    assert!(run(&["run", "counter", "read"]).status.success());
    manifest["contributes"]["settings"] = json!([]);
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    update(&profile, &pkg);
    assert!(!run(&["run", "counter", "read"]).status.success());
    result(run(&["remove", "counter"]));
    let db = rusqlite::Connection::open(profile.join("plugin-workers.sqlite3")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM worker_settings", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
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
    update(&profile, &pkg);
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
    let create = |branch: &str| {
        let path = temp.path().join(branch);
        let out = call(
            &profile,
            &[
                "worktree",
                "create",
                "--repo",
                repo.to_str().unwrap(),
                "--name",
                branch,
                "--path",
                path.to_str().unwrap(),
            ],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        ruca_workspace::canonical_path(&path).unwrap()
    };
    let tree = create("feature-fixture");
    let read = || {
        result(call(
            &profile,
            &["plugin", "worker", "run", "counter", "read"],
        ))["value"][0]
            .clone()
    };
    assert_eq!(read(), tree.to_str().unwrap());
    assert!(system(&profile, &[]));
    assert!(!system(&profile, &["disable"]));
    assert!(!system(&profile, &["status"]));
    assert!(system(&temp.path().join("other-profile"), &[]));
    for args in [
        vec!["run", "counter", "read"],
        vec![
            "emit",
            "counter",
            "workspace.created",
            "--payload",
            r#"{"path":"denied"}"#,
        ],
    ] {
        let out = worker(&profile, &args);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Plugin system is disabled"));
    }
    create("globally-disabled");
    assert!(system(&profile, &["enable"]));
    assert_eq!(read(), tree.to_str().unwrap());
    let tree = create("resumed");
    assert_eq!(read(), tree.to_str().unwrap());

    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    update(&profile, &pkg);
    create("no-workspace-capability");
    assert_eq!(read(), tree.to_str().unwrap());
}

fn worker(profile: &Path, args: &[&str]) -> Output {
    let mut argv = vec!["plugin", "worker"];
    argv.extend_from_slice(args);
    call(profile, &argv)
}

#[test]
fn a_local_worker_panel_previews_only_the_supported_installed_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let package = tmp.path().join("plugin");
    fs::create_dir(&package).unwrap();
    write_plugin(&package, json!([]));
    let manifest = package.join("orca-plugin.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    raw["contributes"]["panels"] = json!([
        {"id":"overview","title":"Project checklist","ui":"components","entry":"static.mjs"},
        {"id":"web","title":"Browser","entry":"page.html"}
    ]);
    fs::write(manifest, raw.to_string()).unwrap();
    fs::write(
        package.join("static.mjs"),
        r#"import {h} from "orca"; export default () => h("Text",null,"Ready");"#,
    )
    .unwrap();
    let install =
        ruca_plugins::install_folder(&ruca_workspace::Store::new(profile.clone()), &package)
            .unwrap();
    let list = result(worker(&profile, &["panels", "counter"]));
    assert_eq!(list["approvalFingerprint"], install["snapshotId"]);
    assert_eq!(list["unsupported"], 1);
    assert_eq!(
        list["panels"],
        json!([{"panelId":"overview","title":"Project checklist"}])
    );
    let preview = result(worker(&profile, &["panel", "counter", "overview"]));
    assert_eq!(
        preview,
        json!({"panelId":"overview","title":"Project checklist","content":{"type":"Text","text":"Ready"}})
    );
    let refused = worker(&profile, &["panel", "counter", "web"]);
    assert!(!refused.status.success());
    assert!(!String::from_utf8_lossy(&refused.stdout).contains("page.html"));
}

#[test]
fn package_snapshots_resolve_static_cycles_directory_indexes_and_dynamic_imports() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("profile");
    let pkg = temp.path().join("pkg");
    fs::create_dir_all(pkg.join("src/lib")).unwrap();
    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    let manifest = pkg.join("orca-plugin.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    raw["main"] = json!("src/main.mjs");
    fs::write(manifest, raw.to_string()).unwrap();
    fs::remove_file(pkg.join("main.mjs")).unwrap();
    fs::write(
        pkg.join("src/main.mjs"),
        r#"
        import {value} from './lib';
        export default orca => orca.commands.register('read',async name => {
            const {suffix} = await import(name);
            const n = (await orca.storage.get('runs') ?? 0) + 1;
            await orca.storage.set('runs',n);
            return [value(),suffix,n];
        });
    "#,
    )
    .unwrap();
    fs::write(pkg.join("src/lib/index.js"), "import {two} from '../../counter'; export function one(){return 1} export function value(){return two()}").unwrap();
    fs::write(
        pkg.join("counter.mjs"),
        "import {one} from './src/lib/'; export function two(){return one()+1}",
    )
    .unwrap();
    fs::write(pkg.join("lazy.mjs"), "export const suffix='from snapshot'").unwrap();
    let install = || worker(&profile, &["install", "--path", pkg.to_str().unwrap()]);
    let run = |name: &str| {
        worker(
            &profile,
            &["run", "counter", "read", "--args", &json!(name).to_string()],
        )
    };
    let original = result(install());
    let id = original["snapshotId"].as_str().unwrap();
    assert!(id.starts_with("sha256:") && id.len() == 71);
    assert_eq!(original["moduleCount"], 4);
    assert_eq!(
        result(worker(&profile, &["show", "counter", "--snapshot"])),
        json!({"id":"counter","snapshotId":id,"moduleCount":4})
    );
    assert_eq!(result(install())["snapshotId"], id);
    assert_eq!(
        result(run("../lazy.mjs"))["value"],
        json!([2, "from snapshot", 1])
    );
    fs::write(pkg.join("counter.js"), "export function two(){return 3}").unwrap();
    fs::write(pkg.join("lazy.mjs"), "export const suffix='replacement'").unwrap();
    assert_eq!(
        result(run("../lazy.mjs"))["value"],
        json!([2, "from snapshot", 2])
    );
    for forbidden in [
        "node:fs",
        "../outside.js",
        "../../outside.js",
        "/tmp/x.js",
        "https://example.invalid/p.js",
        "file:///tmp/p.js",
        "../.git/HEAD",
        "../node_modules/pkg/index.js",
        "../%2e%2e/a.js",
        "lib",
        "..\\outside.js",
        "../lazy.mjs?x",
    ] {
        assert!(!run(forbidden).status.success(), "{forbidden}");
    }
    let changed = install();
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("ruca plugin refresh counter"));
    assert_eq!(
        result(run("../lazy.mjs"))["value"],
        json!([2, "from snapshot", 3])
    );
    assert_ne!(update(&profile, &pkg)["snapshotId"], id);
    fs::remove_dir_all(&pkg).unwrap();
    assert_eq!(
        result(run("../lazy.mjs"))["value"],
        json!([3, "replacement", 4])
    );
}

#[test]
fn failed_static_resolution_and_limits_leave_the_previous_bundle_installed() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("profile");
    let pkg = temp.path().join("plugin");
    fs::create_dir(&pkg).unwrap();
    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    fs::write(temp.path().join("outside.js"), "export default 9").unwrap();
    let install = || worker(&profile, &["install", "--path", pkg.to_str().unwrap()]);
    result(install());
    result(worker(
        &profile,
        &[
            "emit",
            "counter",
            "workspace.created",
            "--payload",
            r#"{"path":"preserved"}"#,
        ],
    ));
    for spec in [
        "../outside.js",
        "./missing.mjs",
        "node:fs",
        "bare",
        "https://example.invalid/x.js",
    ] {
        fs::write(
            pkg.join("main.mjs"),
            format!("import {}; export default () => {{}}", json!(spec)),
        )
        .unwrap();
        assert!(!install().status.success(), "{spec}");
    }
    fs::write(pkg.join("main.mjs"), "import './bad.mjs';").unwrap();
    fs::write(pkg.join("bad.mjs"), "export * this is not JavaScript").unwrap();
    assert!(!install().status.success());
    fs::write(pkg.join("main.mjs"), "throw Error('only at execution')").unwrap();
    fs::write(pkg.join("bad.mjs"), vec![b' '; 1024 * 1024 + 1]).unwrap();
    assert!(!install().status.success());
    fs::remove_file(pkg.join("bad.mjs")).unwrap();
    for i in 0..128 {
        fs::write(pkg.join(format!("{i}.mjs")), "").unwrap();
    }
    assert!(!install().status.success());
    assert_eq!(
        result(worker(&profile, &["run", "counter", "read"]))["value"][0],
        "preserved"
    );
    fs::remove_file(pkg.join("127.mjs")).unwrap();
    update(&profile, &pkg); // Installation compiles the static graph without executing its top level.
    assert!(
        !worker(&profile, &["run", "counter", "read"])
            .status
            .success()
    );
}

#[cfg(unix)]
#[test]
fn package_links_cannot_reach_other_directories_or_supply_a_manifest() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("profile");
    let pkg = temp.path().join("plugin");
    let other = temp.path().join("other");
    fs::create_dir(&pkg).unwrap();
    fs::create_dir(&other).unwrap();
    write_plugin(&pkg, json!([]));
    write_plugin(&other, json!([]));
    let install = |dir: &Path| worker(&profile, &["install", "--path", dir.to_str().unwrap()]);
    symlink(&other, pkg.join("helpers")).unwrap();
    assert!(!install(&pkg).status.success());
    fs::remove_file(pkg.join("helpers")).unwrap();
    symlink(other.join("main.mjs"), pkg.join("helpers.js")).unwrap();
    assert!(!install(&pkg).status.success());
    fs::remove_file(pkg.join("helpers.js")).unwrap();
    let root_link = temp.path().join("root-link");
    symlink(&pkg, &root_link).unwrap();
    assert!(!install(&root_link).status.success());
    fs::remove_file(pkg.join("orca-plugin.json")).unwrap();
    symlink(other.join("orca-plugin.json"), pkg.join("orca-plugin.json")).unwrap();
    assert!(!install(&pkg).status.success());
    assert_eq!(result(worker(&profile, &["list"])), json!([]));
}

#[test]
fn original_single_file_database_runs_offline_and_upgrades_without_losing_storage() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("profile");
    let pkg = temp.path().join("plugin");
    fs::create_dir(&pkg).unwrap();
    fs::create_dir(&profile).unwrap();
    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    let db_path = profile.join("plugin-workers.sqlite3");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute_batch("CREATE TABLE workers(id TEXT PRIMARY KEY,origin TEXT NOT NULL,manifest TEXT NOT NULL,source TEXT NOT NULL,state TEXT NOT NULL DEFAULT '{}');").unwrap();
    db.execute(
        "INSERT INTO workers VALUES('counter',?1,?2,?3,?4)",
        rusqlite::params![
            ruca_workspace::canonical_path(&pkg).unwrap().to_str(),
            fs::read_to_string(pkg.join("orca-plugin.json")).unwrap(),
            fs::read_to_string(pkg.join("main.mjs")).unwrap(),
            r#"{"path":"legacy state"}"#,
        ],
    )
    .unwrap();
    fs::remove_file(pkg.join("main.mjs")).unwrap();
    let read = || worker(&profile, &["run", "counter", "read"]);
    assert_eq!(
        result(worker(&profile, &["show", "counter", "--snapshot"])),
        json!({"id":"counter","snapshotId":null,"moduleCount":1})
    );
    assert_eq!(result(read())["value"][0], "legacy state");
    let legacy = lifecycle(&profile, &["inspect", "counter"]);
    assert_eq!(legacy["enabled"], true);
    lifecycle(&profile, &["disable", "counter"]);
    assert!(!read().status.success());
    lifecycle(
        &profile,
        &[
            "enable",
            "counter",
            "--approve",
            legacy["approvalFingerprint"].as_str().unwrap(),
        ],
    );
    assert_eq!(result(read())["value"][0], "legacy state");
    fs::write(pkg.join("main.mjs"),"import {load} from './load.js'; export default orca=>orca.commands.register('read',()=>load(orca))").unwrap();
    fs::write(
        pkg.join("load.js"),
        "export const load=orca=>orca.storage.get('path')",
    )
    .unwrap();
    update(&profile, &pkg);
    assert_eq!(result(read())["value"], "legacy state");
    db.execute(
        "UPDATE worker_packages SET dependencies='{}' WHERE worker_id='counter'",
        [],
    )
    .unwrap();
    let damaged = read();
    assert!(!damaged.status.success());
    assert!(String::from_utf8_lossy(&damaged.stderr).contains("checksum mismatch"));
    update(&profile, &pkg);
    assert_eq!(result(read())["value"], "legacy state");
    db.execute("UPDATE workers SET manifest='{' WHERE id='counter'", [])
        .unwrap();
    let refused = worker(&profile, &["install", "--path", pkg.to_str().unwrap()]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("ruca plugin refresh counter"));
    update(&profile, &pkg);
    assert_eq!(result(read())["value"], "legacy state");
    result(worker(&profile, &["remove", "counter"]));
    assert_eq!(
        db.query_row("SELECT count(*) FROM worker_packages", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn snapshot_limits_total_bytes_and_walk_depth_and_skips_unshipped_sources() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("profile");
    let pkg = temp.path().join("plugin");
    fs::create_dir(&pkg).unwrap();
    write_plugin(&pkg, json!([]));
    for ignored in [".git", "node_modules"] {
        fs::create_dir(pkg.join(ignored)).unwrap();
        fs::write(pkg.join(ignored).join("huge.mjs"), vec![0; 1024 * 1024 + 1]).unwrap();
    }
    let install = || worker(&profile, &["install", "--path", pkg.to_str().unwrap()]);
    assert_eq!(result(install())["moduleCount"], 1);
    let bytes = vec![b' '; 1024 * 1024];
    for i in 0..4 {
        fs::write(pkg.join(format!("large{i}.js")), &bytes).unwrap();
    }
    let oversized = install();
    assert!(!oversized.status.success());
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("exceed 4 MiB"));
    fs::remove_file(pkg.join("large3.js")).unwrap();
    let mut nested = pkg.clone();
    for _ in 0..25 {
        nested.push("d");
    }
    fs::create_dir_all(&nested).unwrap();
    let deep = install();
    assert!(!deep.status.success());
    assert!(String::from_utf8_lossy(&deep.stderr).contains("24 directory levels"));
}

fn system(profile: &Path, args: &[&str]) -> bool {
    let out = call(profile, &[&["plugin", "system"], args].concat());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["enabled"]
        .as_bool()
        .unwrap()
}

fn lifecycle(profile: &Path, args: &[&str]) -> Value {
    let out = call(profile, &[&["plugin"], args].concat());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["plugin"].clone()
}

/// Takes in the changed code of a worker that is on, as its owner does after a review.
fn update(profile: &Path, pkg: &Path) -> Value {
    let next = lifecycle(profile, &["inspect", pkg.to_str().unwrap()]);
    let approval = next["approvalFingerprint"].as_str().unwrap();
    lifecycle(profile, &["refresh", "counter", "--approve", approval])
}

#[test]
fn lifecycle_blocks_commands_events_and_stale_approvals_without_erasing_state() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let pkg = tmp.path().join("pkg");
    fs::create_dir(&pkg).unwrap();
    write_plugin(
        &pkg,
        json!([{"kind":"storage:own"},{"kind":"workspace:read"},{"kind":"settings:own"}]),
    );
    let path = pkg.join("orca-plugin.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["contributes"]["settings"] =
        json!([{"key":"mode","type":"string","title":"Mode","default":"normal"}]);
    fs::write(&path, manifest.to_string()).unwrap();
    let install = || {
        result(worker(
            &profile,
            &["install", "--path", pkg.to_str().unwrap()],
        ))
    };
    let folder = lifecycle(&profile, &["inspect", pkg.to_str().unwrap()]);
    assert_eq!(folder["source"], "directory");
    let first = install();
    assert_eq!(folder["approvalFingerprint"], first["snapshotId"]);
    result(worker(
        &profile,
        &[
            "emit",
            "counter",
            "workspace.created",
            "--payload",
            r#"{"path":"before"}"#,
        ],
    ));
    result(worker(
        &profile,
        &["setting", "counter", "mode", "--value", r#""custom""#],
    ));
    assert_eq!(
        lifecycle(&profile, &["disable", "counter"])["enabled"],
        false
    );
    assert_eq!(
        lifecycle(&profile, &["inspect", "counter"])["enabled"],
        false
    );
    assert!(
        !worker(&profile, &["run", "counter", "read"])
            .status
            .success()
    );
    assert!(
        !worker(
            &profile,
            &[
                "emit",
                "counter",
                "workspace.created",
                "--payload",
                r#"{"path":"after"}"#
            ]
        )
        .status
        .success()
    );

    let repo = tmp.path().join("repo");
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
    assert!(
        call(&profile, &["repo", "add", "--path", repo.to_str().unwrap()])
            .status
            .success()
    );
    assert!(
        call(
            &profile,
            &[
                "worktree",
                "create",
                "--repo",
                repo.to_str().unwrap(),
                "--name",
                "fixture",
                "--path",
                tmp.path().join("linked").to_str().unwrap()
            ]
        )
        .status
        .success()
    );

    fs::write(pkg.join("helper.mjs"), "export const n = 42;").unwrap();
    let after = install();
    assert_ne!(first["snapshotId"], after["snapshotId"]);
    assert_eq!(
        lifecycle(&profile, &["inspect", "counter"])["enabled"],
        false
    );
    assert!(!system(&profile, &["disable"]));
    assert!(system(&profile, &["enable"]));
    assert_eq!(
        lifecycle(&profile, &["status", "counter"])["enabled"],
        false
    );
    assert!(
        !worker(&profile, &["run", "counter", "read"])
            .status
            .success()
    );
    assert!(
        !call(&profile, &["plugin", "enable", "counter"])
            .status
            .success()
    );
    assert!(
        !call(
            &profile,
            &[
                "plugin",
                "enable",
                "counter",
                "--approve",
                first["snapshotId"].as_str().unwrap()
            ]
        )
        .status
        .success()
    );
    let enabled = lifecycle(
        &profile,
        &[
            "enable",
            "counter",
            "--approve",
            after["snapshotId"].as_str().unwrap(),
        ],
    );
    assert_eq!(enabled["enabled"], true);
    assert_eq!(
        result(worker(&profile, &["run", "counter", "read"]))["value"][0],
        "before"
    );
    assert_eq!(
        result(worker(&profile, &["setting", "counter", "mode"])),
        "custom"
    );
    lifecycle(&profile, &["disable", "counter"]);
    result(worker(&profile, &["remove", "counter"]));
    install();
    assert_eq!(
        lifecycle(&profile, &["inspect", "counter"])["enabled"],
        true
    );
    assert_eq!(
        result(worker(&profile, &["run", "counter", "read"]))["value"][0],
        Value::Null
    );
}

#[test]
fn lifecycle_preserves_legacy_theme_state_and_disambiguates_an_existing_worker_key() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let pkg = tmp.path().join("worker");
    let data = tmp.path().join("theme");
    fs::create_dir(&pkg).unwrap();
    fs::create_dir(&data).unwrap();
    write_plugin(&pkg, json!([]));
    let manifest = json!({"manifestVersion":2,"execution":"data","id":"counter","name":"Palette","version":"1.0","contributes":{"themes":[{"id":"dawn","title":"Dawn","path":"theme.json"}]}});
    fs::write(data.join("orca-plugin.json"), manifest.to_string()).unwrap();
    fs::write(
        data.join("theme.json"),
        json!({"schemaVersion":1,"base":"light","tokens":{"--foreground":"#123456"}}).to_string(),
    )
    .unwrap();
    assert_eq!(
        lifecycle(&profile, &["inspect", data.to_str().unwrap()])["approvalRequired"],
        false
    );
    let install = || {
        call(
            &profile,
            &["plugin", "install", "--path", data.to_str().unwrap()],
        )
    };
    assert!(install().status.success());
    result(worker(
        &profile,
        &["install", "--path", pkg.to_str().unwrap()],
    ));
    assert!(
        !call(&profile, &["plugin", "disable", "counter"])
            .status
            .success()
    );
    let store = ruca_workspace::Store::new(profile.clone());
    assert!(store.select_theme(Some("counter/dawn")).is_ok());
    let list_themes = || {
        let out = call(&profile, &["theme", "list"]);
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["themes"].clone()
    };
    assert!(system(&profile, &[]));
    assert!(!system(&profile, &["disable"]));
    assert_eq!(list_themes(), json!([]));
    assert!(store.appearance().unwrap().selected_theme().is_none());
    assert!(store.select_theme(Some("counter/dawn")).is_err());
    assert_eq!(
        lifecycle(&profile, &["status", "counter", "--kind", "theme"])["enabled"],
        true
    );
    assert!(system(&profile, &["enable"]));
    assert_eq!(list_themes()[0]["selected"], true);
    assert!(store.appearance().unwrap().selected_theme().is_some());
    assert!(!system(&profile, &["disable"]));
    assert!(call(&profile, &["theme", "reset"]).status.success());
    assert!(system(&profile, &["enable"]));
    assert_eq!(list_themes()[0]["selected"], false);
    store.select_theme(Some("counter/dawn")).unwrap();
    assert_eq!(
        lifecycle(&profile, &["disable", "counter", "--kind", "theme"])["enabled"],
        false
    );
    assert_eq!(
        lifecycle(&profile, &["inspect", "counter", "--kind", "worker"])["enabled"],
        true
    );
    assert!(install().status.success());
    assert!(!store.appearance().unwrap().packs.contains_key("counter"));
    assert!(store.select_theme(Some("counter/dawn")).is_err());
    assert!(store.appearance().unwrap().selected.is_none());
    assert_eq!(
        lifecycle(&profile, &["enable", "counter", "--kind", "theme"])["enabled"],
        true
    );
    assert!(
        store
            .select_theme(Some("counter/dawn"))
            .unwrap()
            .selected_theme()
            .is_some()
    );
}

#[test]
fn retained_worker_outcomes_are_bounded_redacted_and_seekable_across_clear() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let pkg = tmp.path().join("pkg");
    fs::create_dir(&pkg).unwrap();
    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    fs::write(pkg.join("main.mjs"), r#"export default function activate(orca) {
        orca.commands.register("read", args => { orca.log(args); return args; });
        orca.commands.register("fail", async args => { await orca.storage.set('bad', args); throw Error(args); });
    }"#).unwrap();
    result(worker(
        &profile,
        &["install", "--path", pkg.to_str().unwrap()],
    ));
    let logs = |flags: &[&str]| {
        let out = call(&profile, &[&["plugin", "logs", "counter"], flags].concat());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["logs"].clone()
    };
    let empty = logs(&[]);
    assert_eq!(empty["lines"], json!([]));
    let secret = r#""test-credential-not-in-diagnostics""#;
    result(worker(
        &profile,
        &["run", "counter", "read", "--args", secret],
    ));
    assert!(
        !worker(&profile, &["run", "counter", "fail", "--args", secret])
            .status
            .success()
    );
    assert!(
        !worker(&profile, &["run", "counter", "private-undeclared-command"])
            .status
            .success()
    );
    let after = logs(&["--after", empty["cursor"].as_str().unwrap()]);
    let lines = after["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["line"], "command read completed");
    assert_eq!(lines[1]["level"], "error");
    assert_eq!(lines[2]["line"], "command failed");
    for row in lines {
        assert!(row["ts"].as_i64().unwrap() > 0);
    }
    assert!(!after.to_string().contains("test-credential"));
    assert!(!after.to_string().contains("private-undeclared"));
    assert_eq!(
        logs(&["--after", after["cursor"].as_str().unwrap()])["lines"],
        json!([])
    );
    let db = rusqlite::Connection::open(profile.join("plugin-workers.sqlite3")).unwrap();
    assert_eq!(
        db.query_row("SELECT state FROM workers", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "{}"
    );
    // Seed a nearly full ring; the next actual invocation evicts its oldest rows.
    db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<200)
        INSERT INTO worker_logs(worker_id,ts,level,line) SELECT 'counter',123,'info','seed' FROM n;").unwrap();
    result(worker(&profile, &["run", "counter", "read"]));
    assert_eq!(logs(&[])["lines"].as_array().unwrap().len(), 200);
    let cleared = logs(&["--clear"]);
    assert_eq!(cleared["lines"], json!([]));
    lifecycle(&profile, &["disable", "counter"]);
    assert!(
        !worker(&profile, &["run", "counter", "read"])
            .status
            .success()
    );
    assert_eq!(
        logs(&["--after", cleared["cursor"].as_str().unwrap()])["lines"][0]["level"],
        "warn"
    );
    result(worker(&profile, &["remove", "counter"]));
    assert_eq!(
        db.query_row("SELECT count(*) FROM worker_logs", [], |r| r
            .get::<_, usize>(0))
            .unwrap(),
        0
    );
}

#[test]
fn refreshing_an_active_worker_pins_source_id_and_grants_and_preserves_disabled_status() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let pkg = tmp.path().join("pkg");
    fs::create_dir(&pkg).unwrap();
    write_plugin(&pkg, json!([{"kind":"storage:own"}]));
    let installed = result(worker(
        &profile,
        &["install", "--path", pkg.to_str().unwrap()],
    ));
    assert_eq!(
        lifecycle(&profile, &["refresh", "counter"])["snapshotId"],
        installed["snapshotId"]
    );
    fs::write(pkg.join("helper.mjs"), "export const n=1;").unwrap();
    let next = lifecycle(&profile, &["inspect", pkg.to_str().unwrap()]);
    assert!(
        !call(&profile, &["plugin", "refresh", "counter"])
            .status
            .success()
    );
    assert_eq!(
        lifecycle(&profile, &["status", "counter"])["approvalFingerprint"],
        installed["snapshotId"]
    );
    assert_eq!(
        lifecycle(
            &profile,
            &[
                "refresh",
                "counter",
                "--approve",
                next["approvalFingerprint"].as_str().unwrap()
            ]
        )["snapshotId"],
        next["approvalFingerprint"]
    );
    lifecycle(&profile, &["disable", "counter"]);
    fs::write(pkg.join("helper.mjs"), "export const n=2;").unwrap();
    let refreshed = lifecycle(&profile, &["refresh", "counter"]);
    let current = lifecycle(&profile, &["status", "counter"]);
    assert_eq!(current["enabled"], false);
    assert_eq!(current["approvalFingerprint"], refreshed["snapshotId"]);
    let manifest = pkg.join("orca-plugin.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    raw["id"] = json!("other");
    fs::write(manifest, raw.to_string()).unwrap();
    assert!(
        !call(&profile, &["plugin", "refresh", "counter"])
            .status
            .success()
    );
    assert_eq!(result(worker(&profile, &["list"])), json!(["counter"]));
}

#[test]
fn offline_catalog_installs_only_a_reviewed_release_and_does_not_enable_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let profile = root.join("profile");
    let package = root.join("counter");
    let directory = root.join("catalog");
    for path in [&directory, &package] {
        fs::create_dir(path).unwrap();
    }
    write_plugin(&package, json!([{"kind":"storage:own"}]));
    let manifest = package.join("orca-plugin.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    raw["publisher"] = "tools".into();
    raw["version"] = "1.2.0".into();
    fs::write(&manifest, raw.to_string()).unwrap();
    let catalog = |args: &[&str]| {
        let mut command = vec!["plugin", "catalog"];
        command.extend_from_slice(args);
        call(&profile, &command)
    };
    let valid = |args: &[&str]| {
        let out = catalog(args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["catalog"].clone()
    };
    let folder = directory.to_str().unwrap();
    let worker = package.to_str().unwrap();
    let inspected = valid(&["verify", worker]);
    let key = inspected["approvalFingerprint"].as_str().unwrap();
    let entry = json!({"id":"tools.counter","source":{"kind":"git","url":"https://github.com/tools/counter.git","ref":"v1.2.0"},
        "releases":[{"version":"1.2.0","contentHash":inspected["contentHash"],"execution":"trusted-worker","commit":"1".repeat(40),"minimumOrca":"1.4.245"}]});
    let path = directory.join("orca-catalog.json");
    let mut doc = json!({"catalogVersion":2,"owner":"tools","name":"Local","plugins":[entry]});
    for (k, bad) in [
        ("url", "https://github.com/other/wrong.git"),
        ("path", "../outside"),
    ] {
        let mut broken = doc.clone();
        broken["plugins"][0]["source"][k] = bad.into();
        fs::write(&path, broken.to_string()).unwrap();
        assert!(!catalog(&["inspect", folder]).status.success());
    }
    doc["plugins"][0]["releases"][0]["commit"] = "short".into();
    fs::write(&path, doc.to_string()).unwrap();
    assert!(!catalog(&["inspect", folder]).status.success());
    doc["plugins"][0]["releases"][0]["commit"] = "1".repeat(40).into();
    fs::write(&path, doc.to_string()).unwrap();
    let offer = valid(&["inspect", folder]);
    let digest = offer["approvalFingerprint"].as_str().unwrap();
    assert!(
        !catalog(&["add", "work", folder, "--fingerprint", "old"])
            .status
            .success()
    );
    valid(&["add", "work", folder, "--fingerprint", digest]);
    assert_eq!(valid(&["list"])["catalogs"][0]["catalog"], "work");
    assert_eq!(
        valid(&["list", "work"])["plugins"][0]["id"],
        "tools.counter"
    );
    assert_eq!(valid(&["verify", worker, "--catalog", "work"]), inspected);
    let args = ["install", "work", worker, "--fingerprint", key];
    fs::write(package.join("extra.txt"), "changed").unwrap();
    assert!(!catalog(&args).status.success());
    fs::remove_file(package.join("extra.txt")).unwrap();
    assert_eq!(valid(&args)["enabled"], false);
    assert!(!catalog(&args).status.success());
    valid(&["remove", "work", "--fingerprint", digest]);
    assert!(valid(&["list"])["catalogs"].as_array().unwrap().is_empty());
    assert!(
        !call(
            &profile,
            &["plugin", "worker", "run", "tools.counter", "read"]
        )
        .status
        .success()
    );
    assert!(path.is_file() && manifest.is_file());
}
