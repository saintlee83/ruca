use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
fn cli(profile: &Path, args: &[&str], success: bool) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .env("RUCA_HOME", profile)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(if success { &out.stdout } else { &out.stderr }).unwrap()
}
#[test]
fn owner_folder_updates_preserve_legacy_order_and_reject_ambiguous_ids() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("folder");
    let profile = temp.path().join("profile");
    fs::create_dir(&root).unwrap();
    cli(
        &profile,
        &[
            "repo",
            "add",
            "--kind",
            "folder",
            "--path",
            root.to_str().unwrap(),
        ],
        true,
    );
    let row = cli(&profile, &["folder", "list"], true)["result"]["folderWorkspaces"][0].clone();
    let id = row["id"].as_str().unwrap();
    let update = |args: &str, ok: bool| {
        cli(
            &profile,
            &["folder", "update", "--id", id, "--updates", args],
            ok,
        )
    };
    let r = update(
        r#"{"name":"동료","sortOrder":2.5,"manualOrder":3,"isUnread":true}"#,
        true,
    );
    assert_eq!(r["result"]["folderWorkspace"]["name"], "동료");
    let store = ruca_workspace::Store::new(profile.clone());
    let project = store.get(&root).unwrap();
    let workspace = store.workspaces(&project, false).unwrap().remove(0);
    store
        .workspace_metadata(
            &project,
            &workspace,
            ruca_workspace::workspace_meta::Patch {
                order: Some(9),
                ..Default::default()
            },
        )
        .unwrap();
    let saved = update("{}", true)["result"]["folderWorkspace"].clone();
    assert_eq!(saved["sortOrder"], 9);
    assert_eq!(saved["manualOrder"], 3);
    let catalog = profile.join("projects.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&catalog).unwrap()).unwrap();
    let duplicate = data["projects"][0].clone();
    data["projects"].as_array_mut().unwrap().push(duplicate);
    fs::write(&catalog, serde_json::to_vec(&data).unwrap()).unwrap();
    let unchanged = fs::read(&catalog).unwrap();
    assert!(
        update(&json!({"name":"wrong"}).to_string(), false)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("uniquely")
    );
    cli(&profile, &["folder", "delete", "--id", id], false);
    assert_eq!(fs::read(catalog).unwrap(), unchanged);
}

#[test]
fn owner_forgets_a_missing_folder_without_destroying_its_contents() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("folder");
    let profile = temp.path().join("profile");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("keep"), "draft bytes").unwrap();
    let store = ruca_workspace::Store::new(profile.clone());
    store
        .add_as(&root, ruca_workspace::ProjectKind::Folder)
        .unwrap();
    let id = store.folders().unwrap().rows.remove(0).id;
    let moved = temp.path().join("new-name");
    fs::rename(&root, &moved).unwrap();
    let failed = cli(
        &profile,
        &["folder", "delete", "--id", &id, "--run-hooks"],
        false,
    );
    assert!(failed.to_string().contains("archive hooks"));
    for want in [true, false] {
        assert_eq!(
            cli(&profile, &["folder", "delete", "--id", &id], true)["result"],
            json!({"deleted":want})
        );
    }
    assert_eq!(fs::read(moved.join("keep")).unwrap(), b"draft bytes");
}

#[test]
fn owner_registers_an_existing_plain_folder_in_a_group_and_cannot_replace_it() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ruca_workspace::canonical_path(tmp.path()).unwrap();
    let profile = base.join("profile");
    let root = base.join("existing");
    fs::create_dir(&root).unwrap();
    let store = ruca_workspace::Store::new(profile.clone());
    let group = store
        .create_group("Owner group", None, Some(&root))
        .unwrap();
    let create = || {
        cli(
            &profile,
            &["folder", "create", "--group", &group.id, "--name", "Local"],
            true,
        )["result"]["folderWorkspace"]
            .clone()
    };
    let created = create();
    assert_eq!(created["name"], "Local");
    assert_eq!(created["folderPath"], json!(root));
    assert_eq!(create(), created);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    let foreign = base.join("outside");
    fs::create_dir(&foreign).unwrap();
    cli(
        &profile,
        &[
            "folder",
            "create",
            "--group",
            &group.id,
            "--path",
            foreign.to_str().unwrap(),
        ],
        false,
    );
    let missing = root.join("does-not-exist");
    cli(
        &profile,
        &[
            "folder",
            "create",
            "--group",
            &group.id,
            "--path",
            missing.to_str().unwrap(),
        ],
        false,
    );
    assert!(!missing.exists());
    let registered = root.join("already-registered");
    fs::create_dir(&registered).unwrap();
    store
        .add_as(&registered, ruca_workspace::ProjectKind::Folder)
        .unwrap();
    cli(
        &profile,
        &[
            "folder",
            "create",
            "--group",
            &group.id,
            "--path",
            registered.to_str().unwrap(),
        ],
        false,
    );
    assert_eq!(store.groups().unwrap()[0].projects.len(), 1);
    let git = root.join("git-project");
    fs::create_dir_all(git.join(".git")).unwrap();
    cli(
        &profile,
        &[
            "folder",
            "create",
            "--group",
            &group.id,
            "--path",
            git.to_str().unwrap(),
        ],
        false,
    );
    #[cfg(unix)]
    {
        let link = root.join("redirected");
        std::os::unix::fs::symlink(&foreign, &link).unwrap();
        cli(
            &profile,
            &[
                "folder",
                "create",
                "--group",
                &group.id,
                "--path",
                link.to_str().unwrap(),
            ],
            false,
        );
    }
}
