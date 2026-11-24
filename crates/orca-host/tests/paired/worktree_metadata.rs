use super::*;
use orca_remote::RuntimeRequest;
use orca_workspace::{Workspace, workspace_meta::Patch};

fn git(repo: &Path, args: &[&str]) -> Result<()> {
    let result = Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=ruca fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    anyhow::ensure!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn paired_worktrees_show_owner_metadata_and_only_active_lineage() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&home)?;
    fs::create_dir(&repo_dir)?;
    git(&repo_dir, &["init", "-b", "main"])?;
    git(&repo_dir, &["commit", "--allow-empty", "-m", "fixture"])?;
    for name in ["child", "hidden"] {
        git(
            &repo_dir,
            &[
                "worktree",
                "add",
                "-b",
                name,
                tmp.path().join(name).to_str().unwrap(),
            ],
        )?;
    }
    let store = Store::new(home.clone());
    let project = store.add(&repo_dir)?;
    let all = store.workspaces(&project, false)?;
    let by_branch =
        |s: &str| -> &Workspace { all.iter().find(|r| r.branch.as_deref() == Some(s)).unwrap() };
    let root = all.iter().find(|r| r.is_main).unwrap();
    let child = by_branch("child");
    let hidden = by_branch("hidden");
    store.set_parent(&project, &child.path, Some(&root.path))?;
    store.set_parent(&project, &hidden.path, Some(&root.path))?;
    store.workspace_metadata(
        &project,
        child,
        Patch {
            name: Some("Release queue".into()),
            comment: Some("Korean • 메모\nline 2".into()),
            status: Some("in-review".into()),
            pinned: Some(true),
            unread: Some(true),
            order: Some(-4),
        },
    )?;
    store.workspace_metadata(
        &project,
        hidden,
        Patch {
            name: Some("Archived name".into()),
            ..Default::default()
        },
    )?;
    store.set_archived(&project, &hidden.path, true)?;

    let runtime = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let _host = start(&home, "127.0.0.1:0", &runtime, Some(&mobile), false, &[])?;
    let link = fs::read(&runtime)?;
    let get = |q| inspect(Offer::read(link.as_slice()).unwrap(), q);
    let listed = get(RuntimeRequest::Catalog(Query::Worktrees)).await?;
    let rows = listed["result"]["worktrees"].as_array().unwrap();
    assert_eq!(listed["result"]["totalCount"], 2);
    let (c, p) = (&rows[0], &rows[1]);
    assert_eq!(c["path"], child.path.to_str().unwrap());
    assert_eq!(p["path"], root.path.to_str().unwrap());
    assert_eq!(c["displayName"], "Release queue");
    assert_eq!(c["comment"], "Korean • 메모\nline 2");
    assert_eq!(c["workspaceStatus"], "in-review");
    assert_eq!(c["isPinned"], true);
    assert_eq!(c["isUnread"], true);
    assert_eq!(c["sortOrder"], -4);
    assert_eq!(c["parentWorktreeId"], p["id"]);
    assert_eq!(p["childWorktreeIds"], serde_json::json!([c["id"]]));
    assert!(p.get("workspaceStatus").is_none());
    assert_eq!(p["isUnread"], false);
    let show = |s: String| get(RuntimeRequest::Worktree { selector: s });
    for selector in [
        "name:Release queue".into(),
        "branch:child".into(),
        format!("id:{}", c["id"].as_str().unwrap()),
    ] {
        assert_eq!(show(selector).await?["result"]["worktree"], *c);
    }
    assert_eq!(
        show("name:Archived name".into()).await?["error"]["code"],
        "selector_not_found"
    );
    let device = MobileProfile::prepare(&fs::read_to_string(mobile)?)?
        .finish()
        .await?;
    assert_eq!(
        device.inspect(Query::Worktrees).await?["result"],
        listed["result"]
    );

    // An archived parent must disappear from the surviving child's row immediately.
    store.set_parent(&project, &child.path, Some(&hidden.path))?;
    store.workspace_metadata(
        &project,
        child,
        Patch {
            name: Some("New label".into()),
            unread: Some(false),
            ..Default::default()
        },
    )?;
    let updated = show("name:New label".into()).await?;
    let row = &updated["result"]["worktree"];
    assert!(row["parentWorktreeId"].is_null());
    assert_eq!(row["isUnread"], false);
    assert_eq!(
        show("name:Release queue".into()).await?["error"]["code"],
        "selector_not_found"
    );
    let fresh = device.inspect(Query::Worktrees).await?;
    assert_eq!(&fresh["result"]["worktrees"][0], row);
    assert_eq!(
        fresh["result"]["worktrees"][1]["childWorktreeIds"],
        serde_json::json!([])
    );
    assert!(!fresh.to_string().contains(hidden.path.to_str().unwrap()));

    let scan = || RuntimeRequest::DetectedWorktrees {
        repo: project.runtime_id(),
    };
    assert_eq!(get(scan()).await?["error"]["code"], "permission_denied");
    let granted = home.join("scan.link");
    let _scanner = start(
        &home,
        "127.0.0.1:0",
        &granted,
        None,
        false,
        &[("--share-detected-worktrees", &repo_dir)],
    )?;
    let offer = fs::read(&granted)?;
    let detect = || inspect(Offer::read(offer.as_slice()).unwrap(), scan());
    let snapshot = detect().await?;
    let scan = &snapshot["result"];
    assert_eq!(scan["authoritative"], true);
    assert_eq!(scan["source"], "git");
    let scanned = scan["worktrees"].as_array().unwrap();
    assert_eq!(scanned.len(), 3);
    let archived = scanned.iter().find(|v| v["isArchived"] == true).unwrap();
    assert_eq!(archived["displayName"], "Archived name");
    assert_eq!(archived["head"], hidden.head.as_deref().unwrap());
    assert_eq!(archived["branch"], "refs/heads/hidden");
    assert_eq!(archived["visible"], false);
    assert_eq!(archived["selectedCheckout"], false);
    assert!(
        scanned
            .iter()
            .any(|r| r["path"] == root.path.to_str().unwrap() && r["selectedCheckout"] == true)
    );
    git(
        &repo_dir,
        &["worktree", "remove", hidden.path.to_str().unwrap()],
    )?;
    assert_eq!(
        detect().await?["result"]["worktrees"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    {
        let _creating = orca_workspace::index::activity::begin_in(&home, &project.path)?;
        assert_eq!(detect().await?["result"]["authoritative"], false);
    }
    assert_eq!(detect().await?["result"]["authoritative"], true);
    store.remove(&repo_dir)?;
    store.add(&repo_dir)?;
    assert_eq!(detect().await?["error"]["code"], "permission_denied");
    Ok(())
}
