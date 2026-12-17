use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use ruca_workspace::cleanup_policy::{Override, Rules};
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, path::PathBuf, time::UNIX_EPOCH};

fn git(cwd: &Path, args: &[&str], home: &Path) -> Result<()> {
    let result = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home)
        .env("GIT_AUTHOR_DATE", "2020-01-01T12:00:00Z")
        .env("GIT_COMMITTER_DATE", "2020-01-01T12:00:00Z")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    anyhow::ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}
#[track_caller]
fn row<'a>(reply: &'a Value, kind: &str, id: &str) -> &'a Value {
    reply["result"][kind]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["worktreeId"] == id)
        .unwrap()
}
#[tokio::test]
async fn workspace_cleanup_scopes_git_activity_policy_and_editor_reports() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tempdir()?;
    let home = profile.path();
    fs::set_permissions(home, fs::Permissions::from_mode(0o700))?;
    let root = tmp.path().join("main");
    fs::create_dir(&root)?;
    let gitcmd = |path: &Path, args: &[&str]| git(path, args, home);
    gitcmd(&root, &["init", "-q", "-b", "main"])?;
    gitcmd(&root, &["config", "user.name", "Fixture"])?;
    gitcmd(&root, &["config", "user.email", "fixture@localhost"])?;
    fs::write(root.join(".gitignore"), ".env\n")?;
    fs::write(root.join("tracked"), "kept\n")?;
    gitcmd(&root, &["add", "--", ".gitignore", "tracked"])?;
    gitcmd(&root, &["commit", "-qm", "base"])?;
    let store = Store::new(home.to_owned());
    let project = store.add_as(&root, ProjectKind::Git)?;
    let wt = |name: &str| -> Result<PathBuf> {
        let dir = tmp.path().join(name);
        gitcmd(
            &root,
            &["worktree", "add", "-q", "-b", name, dir.to_str().unwrap()],
        )?;
        Ok(dir)
    };
    let clean = wt("clean")?;
    let issued = wt("dirty")?;
    let outside = wt("unshared")?;
    fs::write(issued.join("tracked"), "changed\n")?;
    fs::write(issued.join(".env"), "never returned")?;
    let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::open(&clean)?.set_modified(old)?;
    fs::File::open(&issued)?.set_modified(old)?;
    store.set_archived(&project, &clean, true)?;
    let id = |p: &Path| {
        format!(
            "{}::{}",
            project.runtime_id(),
            ruca_workspace::canonical_path(p).unwrap().display()
        )
    };
    let a = id(&clean);
    let b = id(&issued);
    let unknown = id(&outside);
    let default = Rules::default();
    let mut custom = default.clone();
    custom.unchanged.enabled = true;
    store.set_cleanup_policy(
        None,
        Some(Override::Custom {
            rules: custom.clone(),
        }),
    )?;
    let runtime = home.join("runtime-link");
    let mobile = home.join("mobile-link");
    let _host = start(
        home,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--share-cleanup-worktree", &root),
            ("--share-cleanup-worktree", &clean),
            ("--share-cleanup-worktree", &issued),
        ],
    )?;
    let scan = "workspaceCleanup.scan";
    let preview = "workspaceCleanup.preview";
    let report = "workspaceCleanup.reportUnsavedEditors";
    let mut peer = Peer::open(&runtime).await?;
    let mut editor = Peer::open(&runtime).await?;
    let first = peer
        .call(scan, json!({"includeAllWorkspaces":true}))
        .await?;
    assert_eq!(first["result"]["errors"], json!([]), "{first}");
    assert!(!first.to_string().contains("never returned") && !first.to_string().contains(&unknown));
    let c = row(&first, "candidates", &a);
    assert_eq!(c["git"]["clean"], true, "{c}");
    assert!(
        c["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("archived")),
        "{c}"
    );
    let dirty = row(&first, "candidates", &b);
    assert_eq!(dirty["git"]["clean"], false);
    assert!(
        dirty["blockers"]
            .as_array()
            .unwrap()
            .contains(&json!("dirty-files"))
    );
    assert_eq!(dirty["git"]["atRiskLocalFiles"]["count"], 1);
    let run = peer.call(preview, json!({})).await?;
    assert_eq!(
        row(&run, "rows", &a)["evaluation"],
        json!({"action":"delete","reason":"unchanged"}),
        "{run}"
    );
    assert_eq!(
        row(&run, "rows", &b)["evaluation"]["cause"],
        "uncommitted-changes"
    );
    assert_eq!(
        row(&run, "rows", &id(&root))["evaluation"]["cause"],
        "not-removable"
    );
    assert_eq!(
        row(
            &peer.call(preview, json!({"rules":default})).await?,
            "rows",
            &a
        )["evaluation"]["cause"],
        "rules-off"
    );
    assert_eq!(
        peer.call(report, json!({"reporterId":"tab","worktreeIds":[unknown]}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        editor
            .call(report, json!({"reporterId":"tab","worktreeIds":[a]}))
            .await?["result"]["recorded"],
        true
    );
    peer.call(report, json!({"reporterId":"tab","worktreeIds":[]}))
        .await?;
    assert_eq!(
        row(&peer.call(preview, json!({})).await?, "rows", &a)["evaluation"]["cause"],
        "unsaved-editor-changes"
    );
    drop(editor);
    let wait = Instant::now();
    loop {
        let r = peer.call(preview, json!({})).await?;
        // Dropping the editor removes its report on the host. A preview that
        // overlaps that removal is explicitly invalidated and has no rows.
        match r.get("error") {
            Some(error) => anyhow::ensure!(
                error["code"] == "cleanup_changed",
                "Unexpected preview failure after editor disconnect: {error}"
            ),
            None if row(&r, "rows", &a)["evaluation"]["action"] == "delete" => break,
            None => {}
        }
        anyhow::ensure!(wait.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let skipped = peer
        .call(
            scan,
            json!({"includeAllWorkspaces":true,"skipGitWorktreeIds":[a]}),
        )
        .await?;
    assert_eq!(skipped["result"]["candidates"].as_array().unwrap().len(), 3);
    assert!(row(&skipped, "candidates", &a)["git"]["checkedAt"].is_null());
    assert_eq!(
        peer.call(scan, json!({"worktreeIds":[unknown]})).await?["error"]["code"],
        "permission_denied"
    );
    let wide = peer
        .call(
            scan,
            json!({"includeAllWorkspaces":true,"skipGitWorktreeIds":vec![a.as_str();1600]}),
        )
        .await?;
    assert!(row(&wide, "candidates", &a)["git"]["checkedAt"].is_null());
    let mut device = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        device.call(preview, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let sessions = ruca_sessions::Store::at(home)?;
    let session = sessions.start(
        &issued,
        &["/bin/sleep".into(), "12".into()],
        Path::new(env!("CARGO_BIN_EXE_ruca-host")),
    )?;
    let live = peer.call(scan, json!({"worktreeIds":[b]})).await?;
    session.stop()?;
    assert!(
        row(&live, "candidates", &b)["blockers"]
            .as_array()
            .unwrap()
            .contains(&json!("running-terminal")),
        "{live}"
    );
    gitcmd(&issued, &["add", "--", "tracked"])?;
    gitcmd(&issued, &["commit", "-qm", "local only"])?;
    let changed = peer.call(scan, json!({"worktreeIds":[b]})).await?;
    assert!(
        row(&changed, "candidates", &b)["blockers"]
            .as_array()
            .unwrap()
            .contains(&json!("unpushed-commits")),
        "{changed}"
    );
    let selected = store
        .workspaces(&project, false)?
        .into_iter()
        .find(|w| w.path == ruca_workspace::canonical_path(&issued).unwrap())
        .unwrap();
    store.select_workspace(&project, &selected)?;
    store.workspace_metadata(
        &project,
        &selected,
        ruca_workspace::workspace_meta::Patch {
            pinned: Some(true),
            ..Default::default()
        },
    )?;
    let pinned = peer
        .call(scan, json!({"worktreeIds":[b],"skipGitWorktreeIds":[b]}))
        .await?;
    let row_b = row(&pinned, "candidates", &b);
    assert!(row_b["git"]["checkedAt"].is_number());
    for blocker in ["active-workspace", "pinned"] {
        assert!(
            row_b["blockers"]
                .as_array()
                .unwrap()
                .contains(&json!(blocker))
        );
    }
    let displaced = tmp.path().join("displaced");
    fs::rename(&issued, &displaced)?;
    fs::create_dir(&issued)?;
    let swapped = peer.call(scan, json!({"worktreeIds":[b]})).await?;
    fs::remove_dir(&issued)?;
    fs::rename(&displaced, &issued)?;
    assert_eq!(swapped["error"]["code"], "permission_denied");
    store.set_cleanup_policy(Some(&root), Some(Override::Off))?;
    assert_eq!(
        row(
            &peer.call(preview, json!({"rules":custom})).await?,
            "rows",
            &a
        )["evaluation"]["cause"],
        "project-off"
    );
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Git)?;
    assert_eq!(
        peer.call(scan, json!({"worktreeIds":[a]})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read(issued.join(".env"))?, b"never returned");
    assert!(clean.join("tracked").is_file());
    Ok(())
}
