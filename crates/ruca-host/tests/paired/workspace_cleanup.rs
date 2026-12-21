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

#[tokio::test]
async fn cleanup_runs_only_the_saved_archive_policy_and_never_rehides_a_restored_checkout()
-> Result<()> {
    use ruca_remote::RuntimeRequest;
    use uuid::Uuid;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    fs::create_dir(&home)?;
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    let root = tmp.path().join("main");
    fs::create_dir(&root)?;
    let cmd = |args: &[&str]| git(&root, args, &home);
    cmd(&["init", "-qb", "main"])?;
    cmd(&["config", "user.name", "Test"])?;
    cmd(&["config", "user.email", "test@example.invalid"])?;
    fs::write(root.join("note"), "keep contents\n")?;
    cmd(&["add", "note"])?;
    cmd(&["commit", "-qm", "initial"])?;
    let store = Store::new(home.clone());
    let project = store.add_as(&root, ProjectKind::Git)?;
    let checkout = |name: &str| -> Result<ruca_workspace::Workspace> {
        let path = tmp.path().join(name);
        cmd(&["worktree", "add", "-q", "-b", name, path.to_str().unwrap()])?;
        fs::File::open(&path)?.set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))?;
        Ok(store
            .workspaces(&project, false)?
            .into_iter()
            .find(|w| w.branch.as_deref() == Some(name))
            .unwrap())
    };
    let first = checkout("first")?;
    let second = checkout("second")?;
    let other = checkout("other")?;
    let id =
        |w: &ruca_workspace::Workspace| format!("{}::{}", project.runtime_id(), w.path.display());
    let mut rules = Rules::default();
    rules.inactive.enabled = true;
    store.set_cleanup_policy(
        None,
        Some(Override::Custom {
            rules: rules.clone(),
        }),
    )?;
    let key = home.join("link");
    let mobile = home.join("phone");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for w in [&first, &second, &other] {
        command.arg("--share-cleanup-worktree").arg(&w.path);
    }
    for w in [&first, &second] {
        command
            .arg("--allow-cleanup-archive")
            .arg(&w.path)
            .arg(w.head.as_ref().unwrap());
    }
    let _host = start_command(command, &home, "127.0.0.1:0", &key, Some(&mobile), &[])?;
    let read = home.join("scan");
    let _read = start(
        &home,
        "127.0.0.1:0",
        &read,
        None,
        false,
        &[("--share-cleanup-worktree", &first.path)],
    )?;
    let mut peer = Peer::open(&key).await?;
    let mut readonly = Peer::open(&read).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let run = "workspaceCleanup.runNow";
    let report = "workspaceCleanup.report";
    let request = || json!({"requestId":Uuid::new_v4(),"trigger":"cli"});
    for p in [&mut phone, &mut readonly] {
        assert_eq!(
            p.call(run, request()).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            p.call(report, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call(report, json!({})).await?["result"]["report"],
        Value::Null
    );
    let mut invalid = request();
    invalid["rules"] = json!(rules);
    assert_eq!(
        peer.call(run, invalid).await?["error"]["code"],
        "invalid_params"
    );
    let view = peer.call("workspaceCleanup.preview", json!({})).await?;
    assert_eq!(
        row(&view, "rows", &id(&first))["evaluation"]["action"],
        "archive",
        "{view}"
    );
    assert_eq!(
        row(&view, "rows", &id(&other))["evaluation"]["action"],
        "keep"
    );
    let archived = || store.workspaces(&project, true);
    assert!(archived()?.is_empty());
    store.set_cleanup_policy(Some(&project.path), Some(Override::Off))?;
    let off = peer.call(run, request()).await?;
    assert_eq!(off["result"]["archived"], 0, "{off}");
    assert_eq!(row(&off, "rows", &id(&first))["cause"], "project-off");
    let mut delete = rules.clone();
    delete.inactive.action = ruca_workspace::cleanup_policy::Action::Delete;
    store.set_cleanup_policy(
        Some(&project.path),
        Some(Override::Custom { rules: delete }),
    )?;
    let no_delete = peer.call(run, request()).await?;
    assert_eq!(
        row(&no_delete, "rows", &id(&first))["cause"],
        "deletion-not-authorized"
    );
    assert!(archived()?.is_empty());
    store.set_cleanup_policy(Some(&project.path), None)?;
    let patch = |state| {
        store.workspace_metadata(
            &project,
            &second,
            ruca_workspace::workspace_meta::Patch {
                pinned: Some(state),
                ..Default::default()
            },
        )
    };
    // A recently cached clean review is never an archive authorization.
    let warm = peer
        .call(SCAN, json!({"includeAllWorkspaces":true}))
        .await?;
    assert_eq!(warm["ok"], true, "{warm}");
    assert_eq!(peer.call(CACHE, json!({})).await?["result"], warm["result"]);
    patch(true)?;
    let blocked = inspect(
        Offer::read_file(&key)?,
        RuntimeRequest::CleanupRun {
            request_id: Uuid::new_v4(),
            unsaved: vec![id(&first)],
        },
    )
    .await?;
    assert_eq!(blocked["result"]["archived"], 0, "{blocked}");
    assert_eq!(
        row(&blocked, "rows", &id(&first))["cause"],
        "unsaved-editor-changes"
    );
    assert_eq!(row(&blocked, "rows", &id(&second))["cause"], "pinned");
    assert!(archived()?.is_empty());
    assert!(peer.call(CACHE, json!({})).await?["result"].is_null());
    patch(false)?;
    let request_id = Uuid::new_v4();
    let send = || {
        inspect(
            Offer::read_file(&key).unwrap(),
            RuntimeRequest::CleanupRun {
                request_id,
                unsaved: vec![],
            },
        )
    };
    let result = send().await?;
    assert_eq!(result["result"]["archived"], 2, "{result}");
    assert!(result["result"]["filesRetained"] == true);
    assert!(!result.to_string().contains(&id(&other)));
    assert_eq!(archived()?.len(), 2);
    assert_eq!(store.workspaces(&project, false)?.len(), 2);
    for w in [&first, &second, &other] {
        assert_eq!(fs::read_to_string(w.path.join("note"))?, "keep contents\n");
        git(&w.path, &["diff", "--exit-code"], &home)?;
    }
    let latest = inspect(Offer::read_file(&key)?, RuntimeRequest::CleanupReport).await?;
    assert_eq!(latest["result"]["report"], result["result"], "{latest}");
    store.set_archived(&project, &first.path, false)?;
    assert_eq!(send().await?["result"], result["result"]);
    assert_eq!(archived()?.len(), 1);
    let later = peer.call(run, request()).await?;
    assert_eq!(row(&later, "rows", &id(&first))["cause"], "approval-used");
    assert_eq!(
        row(&later, "rows", &id(&second))["cause"],
        "already-archived"
    );
    assert_eq!(archived()?.len(), 1);
    let local = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
        .env("RUCA_HOME", &home)
        .arg("--share-cleanup-worktree")
        .arg(&other.path)
        .arg("--allow-cleanup-archive")
        .arg(&other.path)
        .arg(other.head.as_ref().unwrap())
        .args(["cleanup", "run"])
        .output()?;
    assert!(
        local.status.success(),
        "{}",
        String::from_utf8_lossy(&local.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&local.stdout)?["archived"],
        1
    );
    assert!(other.path.join("note").exists());
    store.remove(&project.path)?;
    store.add_as(&root, ProjectKind::Git)?;
    assert_eq!(
        peer.call(report, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

const CACHE: &str = "workspaceCleanup.getCachedScan";
const STREAM: &str = "workspaceCleanup.scanStream";
const SCAN: &str = "workspaceCleanup.scan";

#[tokio::test]
async fn cleanup_stream_and_cache_share_only_a_completed_full_review() -> Result<()> {
    use ruca_remote::{RuntimeRequest, cleanup, terminal_follow::Route};
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let work = tmp.path().join("approved");
    let excluded = tmp.path().join("private-workspace");
    fs::create_dir(&work)?;
    fs::create_dir(&excluded)?;
    let store = Store::new(home.clone());
    let project = store.add_as(&work, ProjectKind::Folder)?;
    store.add_as(&excluded, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let invite = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&invite),
        false,
        &[("--share-cleanup-worktree", &work)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut device = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(invite)?, "mobile")?,
        false,
    )
    .await?;
    for method in [CACHE, STREAM] {
        assert_eq!(
            device.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call(STREAM, json!({"worktreeIds":["unknown"]}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(CACHE, json!({"scanId":"x"})).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(STREAM, json!({"scanId":"😀".repeat(65)})).await?["error"]["code"],
        "invalid_params"
    );
    assert!(peer.call(CACHE, json!({})).await?["result"].is_null());
    let mut frames = Vec::new();
    cleanup::stream(
        Offer::read_file(&link)?,
        Route::Direct,
        cleanup::Scan {
            ids: vec![],
            skip_git: vec![],
            all: true,
            refresh_activity: true,
        },
        Some("one".into()),
        |frame| {
            frames.push(frame);
            Ok(())
        },
    )
    .await?;
    let final_frame = frames.pop().unwrap();
    assert_eq!(final_frame["kind"], "result");
    let scan = &final_frame["result"];
    assert_eq!(scan["candidates"].as_array().unwrap().len(), 1);
    assert!(!scan.to_string().contains("private-workspace"));
    let id = scan["candidates"][0]["worktreeId"].clone();
    assert_eq!(
        frames.first().unwrap()["progress"]["scannedWorktreeCount"],
        0
    );
    let mut append = vec![];
    for frame in frames {
        assert_eq!(frame["kind"], "progress");
        let progress = &frame["progress"];
        assert_eq!(progress["scanId"], "one");
        assert_eq!(progress["totalWorktreeCount"], 1);
        assert_eq!(progress["scannedAt"], scan["scannedAt"]);
        assert_eq!(progress["candidateMode"], "append");
        append.extend(progress["candidates"].as_array().unwrap().iter().cloned());
        assert_eq!(progress["scannedWorktreeCount"], append.len());
    }
    assert_eq!(Value::Array(append), scan["candidates"]);
    for params in [
        json!({"worktreeIds":[],"includeAllWorkspaces":true}),
        json!({"worktreeIds":[id]}),
        json!({}),
    ] {
        let review = peer.call(SCAN, params).await?;
        assert_eq!(review["ok"], true, "{review}");
        let cached = inspect(Offer::read_file(&link)?, RuntimeRequest::CleanupCached).await?;
        assert_eq!(cached["result"], *scan, "{cached}");
    }
    let preview = peer.call("workspaceCleanup.preview", json!({})).await?;
    assert_eq!(preview["result"]["rows"][0]["worktreeId"], id);
    assert_eq!(
        peer.call(
            "workspaceCleanup.runNow",
            json!({"requestId":uuid::Uuid::new_v4()})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let mut editor = Peer::open(&link).await?;
    editor
        .call(
            "workspaceCleanup.reportUnsavedEditors",
            json!({"worktreeIds":[id]}),
        )
        .await?;
    assert!(peer.call(CACHE, json!({})).await?["result"].is_null());
    let current = peer
        .call(SCAN, json!({"includeAllWorkspaces":true}))
        .await?;
    assert!(
        current["result"]["candidates"][0]["blockers"]
            .as_array()
            .unwrap()
            .contains(&json!("dirty-editor-buffer"))
    );
    assert_eq!(
        peer.call(CACHE, json!({})).await?["result"],
        current["result"]
    );
    drop(editor);
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let cached = peer.call(CACHE, json!({})).await?;
        if cached["ok"] == true && cached["result"].is_null() {
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "The completed editor report remained cached: {cached}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    store.remove(&project.path)?;
    store.add_as(&work, ProjectKind::Folder)?;
    for method in [CACHE, STREAM, SCAN] {
        assert_eq!(
            peer.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn cleanup_cache_rechecks_in_place_edits_and_live_terminal_evidence() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let project = tmp.path().join("main");
    let child = tmp.path().join("child");
    fs::create_dir(&project)?;
    fs::create_dir(&home)?;
    git(&project, &["init", "--template=", "-qb", "main"], &home)?;
    git(&project, &["config", "user.name", "Fixture"], &home)?;
    git(
        &project,
        &["config", "user.email", "fixture@example.invalid"],
        &home,
    )?;
    fs::write(project.join("tracked"), "original\n")?;
    git(&project, &["add", "tracked"], &home)?;
    git(&project, &["commit", "-qm", "base"], &home)?;
    git(
        &project,
        &["worktree", "add", "-qb", "child", child.to_str().unwrap()],
        &home,
    )?;
    let store = Store::new(home.clone());
    store.add(&project)?;
    let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::open(&child)?.set_modified(old)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-cleanup-worktree", &child)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let full = json!({"includeAllWorkspaces":true});
    let baseline = peer.call(SCAN, full.clone()).await?;
    assert_eq!(
        baseline["result"]["candidates"][0]["git"]["clean"], true,
        "{baseline}"
    );
    assert_eq!(
        peer.call(CACHE, json!({})).await?["result"],
        baseline["result"]
    );
    fs::write(child.join("tracked"), "modified in place\n")?;
    fs::File::open(&child)?.set_modified(old)?;
    let stale = peer.call(CACHE, json!({})).await?;
    assert!(stale["ok"] == true && stale["result"].is_null(), "{stale}");
    let dirty = peer.call(SCAN, full.clone()).await?;
    assert_eq!(dirty["result"]["candidates"][0]["git"]["clean"], false);
    assert_eq!(
        peer.call(CACHE, json!({})).await?["result"],
        dirty["result"]
    );
    // Model a live interactive terminal using its actual directory identity
    // and worker lease. This fixture launches no PTY command.
    ruca_sessions::Store::at(&home)?;
    let session = ruca_sessions::owner_directory(
        &home.join("sessions").join(uuid::Uuid::new_v4().to_string()),
    )?;
    let owner = fs::File::create_new(session.join("owner.lock"))?;
    owner.try_lock()?;
    let db = rusqlite::Connection::open(session.join("session.sqlite3"))?;
    db.execute_batch("CREATE TABLE session(cwd BLOB,title TEXT,created INTEGER,state TEXT,code INTEGER,error TEXT);
        CREATE TABLE workspace_activity(root BLOB,interactive INTEGER,last_output_at INTEGER);")?;
    let meta = child.metadata()?;
    let key = [meta.dev().to_le_bytes(), meta.ino().to_le_bytes()].concat();
    db.execute("INSERT INTO workspace_activity VALUES(?,1,NULL)", [key])?;
    db.execute(
        "INSERT INTO session VALUES(?,'hidden terminal',1,'running',NULL,NULL)",
        [serde_json::to_vec(child.canonicalize()?.as_os_str())?],
    )?;
    let stale = peer.call(CACHE, json!({})).await?;
    assert!(stale["ok"] == true && stale["result"].is_null(), "{stale}");
    let live = peer.call(SCAN, full).await?;
    assert!(
        live["result"]["candidates"][0]["blockers"]
            .as_array()
            .unwrap()
            .contains(&json!("running-terminal"))
    );
    assert!(!live.to_string().contains("hidden terminal"));
    assert_eq!(fs::read(child.join("tracked"))?, b"modified in place\n");
    Ok(())
}

#[tokio::test]
async fn cleanup_disconnect_does_not_cancel_other_readers_and_nonmatching_reviews_are_busy()
-> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let root = temp.path().join("work");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-cleanup-worktree", &root)],
    )?;
    let mut first = Peer::open(&link).await?;
    let mut other = Peer::open(&link).await?;
    let gate = fs::File::options()
        .read(true)
        .write(true)
        .open(home.join("projects.lock"))?;
    gate.lock()?;
    first
        .send(
            "read",
            STREAM,
            json!({"scanId":"first","includeAllWorkspaces":true}),
        )
        .await?;
    first.send("busy", SCAN, json!({"worktreeIds":[]})).await?;
    let busy = first.recv().await?;
    assert_eq!(busy["id"], "busy");
    assert_eq!(busy["error"]["code"], "cleanup_busy");
    other
        .send(
            "observe",
            STREAM,
            json!({"scanId":"other","includeAllWorkspaces":true}),
        )
        .await?;
    other
        .send(
            "unary",
            SCAN,
            json!({"scanId":"one-shot","includeAllWorkspaces":true}),
        )
        .await?;
    other
        .send("busy", SCAN, json!({"includeAllWorkspaces":false}))
        .await?;
    let busy = other.recv().await?;
    assert_eq!(busy["id"], "busy");
    assert_eq!(busy["error"]["code"], "cleanup_busy");
    drop(first);
    drop(gate);
    let (mut stream, mut unary) = (None, None);
    let mut progress = false;
    while stream.is_none() || unary.is_none() {
        let frame = other.recv().await?;
        assert_eq!(frame["ok"], true, "{frame}");
        if frame["id"] == "unary" {
            assert_ne!(frame["streaming"], true);
            unary = Some(frame["result"].clone());
            continue;
        }
        assert_eq!(frame["id"], "observe");
        assert_eq!(frame["streaming"], true);
        if frame["result"]["kind"] == "progress" {
            progress = true;
            assert_eq!(frame["result"]["progress"]["scanId"], "other");
        } else {
            assert_eq!(frame["result"]["kind"], "result");
            stream = Some(frame["result"]["result"].clone());
        }
    }
    assert!(progress);
    assert_eq!(unary, stream);
    assert_eq!(
        other.call(CACHE, json!({})).await?["result"],
        stream.unwrap()
    );
    Ok(())
}
