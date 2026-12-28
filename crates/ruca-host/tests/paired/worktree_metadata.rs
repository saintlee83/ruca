use super::*;
use ruca_remote::RuntimeRequest;
use ruca_workspace::{Workspace, workspace_meta::Patch};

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
        let creating = ruca_workspace::index::activity::begin_in(&home, &project.path)?;
        assert_eq!(detect().await?["result"]["authoritative"], false);
        // A program that another test starts now can share the open file for a moment.
        creating.unlock()?;
    }
    assert_eq!(detect().await?["result"]["authoritative"], true);
    store.remove(&repo_dir)?;
    store.add(&repo_dir)?;
    assert_eq!(detect().await?["error"]["code"], "permission_denied");
    Ok(())
}

#[tokio::test]
async fn paired_lineage_returns_only_edges_with_two_active_approved_instances() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let repo = temp.path().join("repo");
    fs::create_dir(&home)?;
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"])?;
    for name in ["public", "private"] {
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                name,
                temp.path().join(name).to_str().unwrap(),
            ],
        )?;
    }
    let store = Store::new(home.clone());
    let p = store.add(&repo)?;
    let rows = store.workspaces(&p, false)?;
    let path = |s: &str| {
        &rows
            .iter()
            .find(|w| w.branch.as_deref() == Some(s))
            .unwrap()
            .path
    };
    store.set_parent(&p, path("public"), Some(path("main")))?;
    store.set_parent(&p, path("private"), Some(path("main")))?;
    let link = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-worktree-lineage", path("main")),
            ("--share-worktree-lineage", path("public")),
        ],
    )?;
    let ask = || {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::WorktreeLineageList,
        )
    };
    let value = ask().await?;
    let report = &value["result"];
    let lineage = report["lineage"].as_object().unwrap();
    assert_eq!(lineage.len(), 1);
    assert_eq!(report["workspaceLineage"].as_object().unwrap().len(), 1);
    assert!(
        !value
            .to_string()
            .contains(path("private").to_str().unwrap())
    );
    assert!(report["crossStoreLineage"].as_object().unwrap().is_empty());
    let (id, row) = lineage.iter().next().unwrap();
    let mut peer = super::peer::Peer::open(&link).await?;
    let owner = peer
        .call("worktree.show", serde_json::json!({"worktree":id}))
        .await?;
    assert_eq!(
        owner["result"]["worktree"]["instanceId"],
        row["worktreeInstanceId"]
    );
    let invalid = peer
        .call(
            "worktree.lineageList",
            serde_json::json!({"repo":p.runtime_id()}),
        )
        .await?;
    assert_eq!(invalid["error"]["code"], "invalid_params");
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone
            .call("worktree.lineageList", serde_json::json!({}))
            .await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&p, path("public"), true)?;
    assert!(
        ask().await?["result"]["lineage"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    store.set_archived(&p, path("public"), false)?;
    assert_eq!(&ask().await?["result"], report);
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(ask().await?["error"]["code"], "permission_denied");
    Ok(())
}

#[tokio::test]
async fn caller_parent_respects_publication_scope_and_read_only_identity() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let repo = temp.path().join("caller");
    fs::create_dir(&profile)?;
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"])?;
    let private = temp.path().join("unshared-worktree");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "private",
            private.to_str().unwrap(),
        ],
    )?;
    let store = Store::new(profile.clone());
    let p = store.add(&repo)?;
    assert!(store.published_caller_parent(&p.path)?.is_none());
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--resolve-worktree-parent", &repo)],
    )?;
    let expected = store.published_caller_parent(&p.path)?.unwrap();
    assert!(
        store
            .published_caller_parent(&ruca_workspace::canonical_path(&private)?)?
            .is_none()
    );
    let catalog = profile.join("projects.json");
    let original = fs::read(&catalog)?;
    let mut peer = super::peer::Peer::open(&link).await?;
    let method = "worktree.resolveCallerParent";
    let ask = serde_json::json!({"envParentWorkspace":expected.workspace_key,"cwdParentAmbiguous":true,"cwdParentWorktree":private});
    let response = peer.call(method, ask.clone()).await?;
    assert_eq!(
        response["result"],
        serde_json::json!({"parent":expected,"source":"env-workspace"})
    );
    let denied = peer
        .call(method, serde_json::json!({"cwdParentWorktree":private}))
        .await?;
    assert_eq!(
        denied["result"],
        peer.call(method, serde_json::json!({})).await?["result"]
    );
    assert!(!denied.to_string().contains("unshared-worktree"));
    assert_eq!(peer.call(method,serde_json::json!({"cwdParentWorktree":expected.workspace_key,"cwdParentAmbiguous":true})).await?["result"].get("parent"),None);
    for invalid in [
        serde_json::json!({"cwdParentAmbiguous":false}),
        serde_json::json!({"parentWorkspace":expected.workspace_key}),
    ] {
        assert_eq!(
            peer.call(method, invalid).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(fs::read(catalog)?, original);
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut mobile = super::peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        mobile.call(method, ask.clone()).await?["error"]["code"],
        "permission_denied"
    );
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(
        peer.call(method, ask).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn caller_parent_terminal_requires_its_original_published_git_instance() -> Result<()> {
    use ruca_sessions::control::caller_terminal_parent;

    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let root = temp.path().join("repo");
    fs::create_dir(&profile)?;
    fs::create_dir(&root)?;
    git(&root, &["init", "-b", "main"])?;
    git(&root, &["commit", "--allow-empty", "-m", "fixture"])?;
    let store = Store::new(profile.clone());
    let p = store.add(&root)?;
    let publish = || {
        store.publish_caller_parent(
            &p,
            &p.path,
            &ruca_workspace::lineage::Checkout::read(&p.path, &p.path)?,
        )
    };
    publish()?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let session = sessions.start(
        &p.path,
        &["/bin/cat".into()],
        Path::new(env!("CARGO_BIN_EXE_ruca-host")),
    )?;
    struct Stop(ruca_sessions::Session);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }
    let session = Stop(session);
    let handle = session.0.id().to_string();
    let resolve = || caller_terminal_parent(&store, &handle, std::iter::once(p.path.as_path()));
    let (_, before) = resolve().expect("published interactive checkout");
    assert_eq!(
        Some(before.clone()),
        store.published_caller_parent(&p.path)?
    );
    assert!(caller_terminal_parent(&store, &handle, std::iter::empty()).is_none());
    store.remove(&p.path)?;
    store.add(&p.path)?;
    publish()?;
    assert_ne!(
        store.published_caller_parent(&p.path)?.unwrap().instance_id,
        before.instance_id
    );
    assert!(resolve().is_none());
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn paired_create_uses_an_exact_local_grant_and_an_isolated_checkout() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let raw = temp.path().join("repo");
    fs::create_dir(&profile)?;
    fs::create_dir(&raw)?;
    git(&raw, &["init", "-b", "main"])?;
    fs::write(raw.join("tracked.txt"), b"ordinary checkout\n")?;
    git(&raw, &["add", "tracked.txt"])?;
    git(&raw, &["commit", "-m", "fixture"])?;
    let store = Store::new(profile.clone());
    let p = store.add(&raw)?;
    let sha = store.workspaces(&p, false)?[0].head.clone().unwrap();
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let provided = temp.path().join("owner-repo-alias");
    let unapproved = temp.path().join("unapproved-repo-alias");
    std::os::unix::fs::symlink(&p.path, &provided)?;
    std::os::unix::fs::symlink(&p.path, &unapproved)?;
    let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    host.arg("--allow-create-worktree")
        .arg(&provided)
        .args(["chosen", &sha]);
    let _host = start_command(
        host,
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        &[("--resolve-worktree-parent", &p.path)],
    )?;
    let hook = p.path.join(".git/hooks/post-checkout");
    use std::os::unix::fs::PermissionsExt;
    fs::write(&hook, b"#!/bin/sh\ntouch hook-ran\nexit 1\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))?;
    let mut peer = super::peer::Peer::open(&link).await?;
    let method = "worktree.create";
    let raw = serde_json::json!({"repo":format!("id:{}",p.runtime_id()),"name":"chosen","baseBranch":sha,"displayName":"chosen","displayNameKind":"user","noParent":false,"runHooks":false,"activate":false,"envParentWorkspace":p.path,"cliProvenanceRequest":{}});
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone.call(method, raw.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for (field, value) in [
        ("name", serde_json::json!("other")),
        ("runHooks", true.into()),
        ("startupCommand", "unrequested".into()),
        ("baseBranch", "main".into()),
        ("path", "/unrequested".into()),
    ] {
        let mut wrong = raw.clone();
        wrong[field] = value;
        assert!(peer.call(method, wrong).await?["error"]["code"].is_string());
    }
    let mut alias = raw.clone();
    alias["repo"] = serde_json::json!(&unapproved);
    assert_eq!(
        peer.call(method, alias.clone()).await?["error"]["code"],
        "permission_denied"
    );
    alias["repo"] = serde_json::json!(format!("path:{}", provided.display()));
    let created = peer.call(method, raw.clone()).await?;
    assert_eq!(created["ok"], true, "{created}");
    let result = &created["result"];
    let path = Path::new(result["worktree"]["path"].as_str().unwrap());
    assert_eq!(fs::read(path.join("tracked.txt"))?, b"ordinary checkout\n");
    assert!(!path.join("hook-ran").exists());
    assert_eq!(
        result["lineage"]["capture"],
        serde_json::json!({"source":"env-workspace","confidence":"inferred"})
    );
    assert_eq!(result["warnings"][0]["code"], "CLI_PROVENANCE_UNAVAILABLE");
    assert!(result["workspaceLineage"].is_object());
    fs::write(path.join("tracked.txt"), b"owner edits")?;
    assert_eq!(
        peer.call(method, alias).await?["error"]["code"],
        "worktree_exists"
    );
    assert_eq!(fs::read(path.join("tracked.txt"))?, b"owner edits");
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn paired_create_and_rm_know_the_project_s_own_folder() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let repo = temp.path().join("repo");
    fs::create_dir(&profile)?;
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    fs::write(repo.join("tracked"), b"fixture")?;
    git(&repo, &["add", "tracked"])?;
    git(&repo, &["commit", "-m", "fixture"])?;
    let store = Store::new(profile.clone());
    let p = store.add(&repo)?;
    let trees = temp.path().join("trees");
    store.set_worktree_folder(&p.path, Some(&trees))?;
    let old = store.create_worktree(&p, "old", None)?;
    let pin = ruca_workspace::lineage::Checkout::read(&p.path, &old.path)?;
    let instance = store
        .publish_caller_parent(&p, &old.path, &pin)?
        .instance_id;
    let sha = old.head.clone().unwrap();
    let host = |name: &str| {
        let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        host.arg("--allow-create-worktree")
            .arg(&p.path)
            .args([name, &sha])
            .arg("--allow-remove-worktree")
            .arg(&old.path)
            .args([&sha, &instance]);
        host
    };
    let link = profile.join("runtime.link");
    let running = start_command(host("chosen"), &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = super::peer::Peer::open(&link).await?;
    let create = serde_json::json!({"repo":format!("id:{}",p.runtime_id()),"name":"chosen","baseBranch":sha,"noParent":true});
    // The owner changed the folder after granting it: neither place is what was granted.
    store.set_worktree_folder(&p.path, None)?;
    let refused = peer.call("worktree.create", create.clone()).await?;
    assert_eq!(refused["error"]["code"], "worktree_folder_changed");
    store.set_worktree_folder(&p.path, Some(&trees))?;
    let created = peer.call("worktree.create", create).await?;
    assert_eq!(created["ok"], true, "{created}");
    let made = trees.canonicalize()?.join("repo/chosen");
    assert_eq!(
        created["result"]["worktree"]["path"].as_str(),
        made.to_str()
    );
    assert_eq!(fs::read(made.join("tracked"))?, b"fixture");
    // A worktree in a folder chosen before is still one of Ruca's.
    store.set_worktree_folder(&p.path, None)?;
    let remove =
        serde_json::json!({"worktree":format!("id:{}::{}",p.runtime_id(),old.path.display())});
    let removed = peer.call("worktree.rm", remove).await?;
    assert_eq!(removed["ok"], true, "{removed}");
    assert!(!old.path.exists());
    drop(running);
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn paired_rm_requires_a_clean_exact_managed_instance_and_retains_its_branch() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    fs::create_dir(&profile)?;
    let repo = temp.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    fs::write(repo.join("tracked"), b"fixture")?;
    fs::write(repo.join(".gitignore"), "ignored\n")?;
    git(&repo, &["add", "tracked", ".gitignore"])?;
    git(&repo, &["commit", "-m", "fixture"])?;
    let store = Store::new(profile.clone());
    let p = store.add(&repo)?;
    let w = store.create_worktree(&p, "selected", None)?;
    let pin = ruca_workspace::lineage::Checkout::read(&p.path, &w.path)?;
    let instance = store.publish_caller_parent(&p, &w.path, &pin)?.instance_id;
    let provided = temp.path().join("owner-checkout-alias");
    let unapproved = temp.path().join("unapproved-checkout-alias");
    std::os::unix::fs::symlink(&w.path, &provided)?;
    std::os::unix::fs::symlink(&w.path, &unapproved)?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--allow-remove-worktree")
        .arg(&provided)
        .arg(w.head.as_ref().unwrap())
        .arg(&instance);
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let raw = serde_json::json!({"worktree":format!("id:{}::{}",p.runtime_id(),w.path.display()),"hostId":"local","deleteBranch":false,"runHooks":false,"force":false,"allowUnverifiedPtyStop":false,"allowFailedArchiveHook":false,"waitForBackgroundRemoval":true});
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone.call("worktree.rm", raw.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut peer = super::peer::Peer::open(&link).await?;
    for (field, value) in [
        ("worktree", serde_json::json!(p.path)),
        ("force", true.into()),
        ("deleteBranch", true.into()),
        ("runHooks", true.into()),
    ] {
        let mut wrong = raw.clone();
        wrong[field] = value;
        assert!(peer.call("worktree.rm", wrong).await?["error"]["code"].is_string());
    }
    let mut alias = raw.clone();
    alias["worktree"] = serde_json::json!(&unapproved);
    assert_eq!(
        peer.call("worktree.rm", alias.clone()).await?["error"]["code"],
        "permission_denied"
    );
    alias["worktree"] = serde_json::json!(format!("path:{}", provided.display()));
    fs::write(w.path.join("ignored"), b"never discard")?;
    assert_eq!(
        peer.call("worktree.rm", alias).await?["error"]["code"],
        "worktree_remove_dirty"
    );
    assert_eq!(fs::read(w.path.join("ignored"))?, b"never discard");
    fs::remove_file(w.path.join("ignored"))?;
    let removed = peer.call("worktree.rm", raw.clone()).await?;
    assert_eq!(removed["ok"], true, "{removed}");
    assert_eq!(removed["result"]["removed"], true);
    assert_eq!(
        removed["result"]["preservedBranch"]["branchName"],
        "selected"
    );
    assert!(!w.path.try_exists()?);
    assert_eq!(store.workspaces(&p, false)?.len(), 1);
    assert_eq!(
        peer.call("worktree.rm", raw).await?["result"],
        removed["result"]
    );
    let recovery = ruca_workspace::lineage::recovery::Recovery::read(&store, instance.parse()?)?
        .describe(&store)?;
    assert_eq!(
        fs::read(Path::new(recovery["retainedCheckout"].as_str().unwrap()).join("tracked"))?,
        b"fixture"
    );
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn paired_physical_archive_and_restore_bind_one_branch_and_original_uuid() -> Result<()> {
    use serde_json::json;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let repo = tmp.path().join("repo");
    fs::create_dir(&home)?;
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    fs::write(repo.join("tracked"), "saved")?;
    fs::write(repo.join(".gitignore"), "ignored\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-m", "seed"])?;
    let store = Store::new(home.clone());
    let p = store.add(&repo)?;
    let private_parent = store.create_worktree(&p, "private-parent", None)?;
    let w = store.create_worktree(&p, "chosen", None)?;
    store.set_parent(&p, &w.path, Some(&private_parent.path))?;
    store.workspace_metadata(
        &p,
        &w,
        Patch {
            name: Some("selected label".into()),
            ..Default::default()
        },
    )?;
    let id = store
        .publish_caller_parent(
            &p,
            &w.path,
            &ruca_workspace::lineage::Checkout::read(&p.path, &w.path)?,
        )?
        .instance_id;
    let head = w.head.as_deref().unwrap();
    let link = home.join("a.link");
    let mobile = home.join("mobile.link");
    let start = |flag: &str, id: &str, link: &Path, mobile: Option<&Path>| {
        let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        host.arg(flag).arg(&repo).arg(&w.path).arg(head).arg(id);
        start_command(host, &home, "127.0.0.1:0", link, mobile, &[])
    };
    let first = start("--allow-archive-worktree", &id, &link, Some(&mobile))?;
    let mut peer = super::peer::Peer::open(&link).await?;
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    let key = format!("{}::{}", p.runtime_id(), w.path.display());
    let params = json!({"worktree":format!("id:{key}"),"hostId":"local"});
    let archive = "worktree.archive";
    let restore = "worktree.restore";
    assert_eq!(
        phone.call(archive, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(restore, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for (key, value) in [
        ("worktree", json!(private_parent.path)),
        ("hostId", json!("elsewhere")),
        ("force", json!(true)),
        ("hostId", json!(null)),
    ] {
        let mut wrong = params.clone();
        wrong[key] = value;
        assert!(peer.call(archive, wrong).await?["error"]["code"].is_string());
    }
    fs::write(w.path.join("ignored"), "keep edits")?;
    let conflict = peer.call(archive, params.clone()).await?;
    assert_eq!(conflict["error"]["code"], "worktree_archive_conflict");
    assert!(!conflict.to_string().contains("worktree-archive-staging"));
    assert_eq!(fs::read(w.path.join("ignored"))?, b"keep edits");
    fs::remove_file(w.path.join("ignored"))?;
    let result = json!({"worktreeId":key,"path":w.path,"branch":"chosen"});
    assert_eq!(peer.call(archive, params.clone()).await?["result"], result);
    assert!(!w.path.try_exists()?);
    assert_eq!(peer.call(archive, params.clone()).await?["result"], result);
    drop(first);
    fs::create_dir(&w.path)?;
    fs::write(w.path.join("winner"), "untouched")?;
    let next = home.join("b.link");
    let newer = start("--allow-restore-worktree", &id, &next, None)?;
    let mut peer = super::peer::Peer::open(&next).await?;
    assert_eq!(
        peer.call(archive, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for decision in [json!("run"), json!("inherit"), json!(null)] {
        let mut wrong = params.clone();
        wrong["setupDecision"] = decision;
        assert_eq!(
            peer.call(restore, wrong).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call(restore, params.clone()).await?["error"]["code"],
        "worktree_archive_conflict"
    );
    assert_eq!(fs::read(w.path.join("winner"))?, b"untouched");
    fs::rename(&w.path, tmp.path().join("first-writer"))?;
    let mut safe = params.clone();
    safe["setupDecision"] = json!("skip");
    let reply = peer.call(restore, safe).await?;
    assert_eq!(reply["ok"], true, "{reply}");
    let restored = &reply["result"]["worktree"];
    assert_eq!(restored["id"], key);
    assert_eq!(restored["displayName"], "selected label");
    assert_eq!(restored["git"]["head"], head);
    assert!(restored["parentWorktreeId"].is_null());
    assert!(!reply.to_string().contains("private-parent"));
    let next_id = restored["instanceId"].as_str().unwrap();
    assert_ne!(next_id, id);
    assert_eq!(fs::read(w.path.join("tracked"))?, b"saved");
    assert_eq!(
        peer.call(restore, params.clone()).await?["result"],
        reply["result"]
    );
    drop(newer);
    // A fresh grant may be prepared for the new incarnation before its next archive.
    let fresh = home.join("c.link");
    let _next = start("--allow-restore-worktree", next_id, &fresh, None)?;
    let mut peer = super::peer::Peer::open(&fresh).await?;
    assert_eq!(
        peer.call(restore, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    store.archive_checkout(&p, &w.path, head)?;
    assert_eq!(peer.call(restore, params.clone()).await?["ok"], true);
    store.remove(&p.path)?;
    store.add(&repo)?;
    assert_eq!(
        peer.call(restore, params).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn paired_sort_order_is_scoped_atomic_and_stable_across_host_restarts() -> Result<()> {
    use serde_json::json;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    fs::create_dir(&home)?;
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    git(&repo, &["commit", "--allow-empty", "-m", "seed"])?;
    let store = Store::new(home.clone());
    let project = store.add(&repo)?;
    let a = store.create_worktree(&project, "a", None)?;
    let b = store.create_worktree(&project, "b", None)?;
    let c = store.create_worktree(&project, "c", None)?;
    let private = store.create_worktree(&project, "private", None)?;
    store.workspace_metadata(
        &project,
        &a,
        Patch {
            order: Some(42),
            ..Default::default()
        },
    )?;
    let key = |w: &Workspace| format!("{}::{}", project.runtime_id(), w.path.display());
    let method = "worktree.persistSortOrder";
    let grants = [
        ("--allow-order-worktree", a.path.as_path()),
        ("--allow-order-worktree", b.path.as_path()),
        ("--allow-order-worktree", c.path.as_path()),
    ];
    let link = home.join("first.link");
    let mobile = home.join("mobile.link");
    let first = start(&home, "127.0.0.1:0", &link, Some(&mobile), false, &grants)?;
    let mut peer = super::peer::Peer::open(&link).await?;
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    let request = json!({"orderedIds":[key(&b),key(&a),key(&b),key(&private),key(&c)]});
    assert_eq!(
        phone.call(method, request.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let saved = peer.call(method, request.clone()).await?;
    assert_eq!(saved["result"], json!({"updated":3}), "{saved}");
    let meta = store.project_metadata(&project)?;
    let rank = |w: &Workspace| meta.get(&w.path).and_then(|m| m.runtime_sort_order);
    assert!(rank(&b) > rank(&a) && rank(&a) > rank(&c));
    assert!(rank(&private).is_none());
    assert_eq!(meta[&a.path].order, Some(42));
    assert!(!saved.to_string().contains("private"));
    let sorted = store.workspaces(&project, false)?;
    assert_eq!(&sorted[..3], &[b.clone(), a.clone(), c.clone()]);
    // A foreign host and an entirely unknown ID are skipped. Hidden/unknown rows cannot anchor a change.
    let foreign = json!({"orderedIds":[key(&private),key(&a),"unknown"],"hostIds":["local","ssh:other","local"]});
    assert_eq!(
        peer.call(method, foreign).await?["result"],
        json!({"updated":0})
    );
    assert_eq!(
        peer.call(method, json!({"orderedIds":vec!["unknown";257]}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(method, json!({"orderedIds":[],"hostIds":null}))
            .await?["error"]["code"],
        "invalid_params"
    );
    drop(first);
    let new_link = home.join("next.link");
    let _new = start(&home, "127.0.0.1:0", &new_link, None, false, &grants)?;
    let mut peer = super::peer::Peer::open(&new_link).await?;
    assert_eq!(
        peer.call(method, request.clone()).await?["result"],
        json!({"updated":0})
    );
    let ranked = peer
        .call(
            method,
            json!({"orderedIds":[key(&a),key(&b),key(&c)],"hostIds":["local"]}),
        )
        .await?;
    assert_eq!(ranked["result"], json!({"updated":1}));
    let previous_c = store.project_metadata(&project)?[&c.path].runtime_sort_order;
    store.set_archived(&project, &c.path, true)?;
    assert_eq!(
        peer.call(method, json!({"orderedIds":[key(&c)]})).await?["result"],
        json!({"updated":0})
    );
    assert_eq!(
        store.project_metadata(&project)?[&c.path].runtime_sort_order,
        previous_c
    );
    store.remove(&project.path)?;
    store.add(&project.path)?;
    assert_eq!(
        peer.call(method, request).await?["result"],
        json!({"updated":0})
    );
    assert!(
        store
            .project_metadata(&project)?
            .values()
            .all(|m| m.runtime_sort_order.is_none())
    );
    Ok(())
}

#[tokio::test]
async fn paired_worktree_set_merges_requested_annotations_without_exposing_other_checkouts()
-> Result<()> {
    use serde_json::json;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    fs::create_dir(&home)?;
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    git(&repo, &["commit", "--allow-empty", "-m", "seed"])?;
    let store = Store::new(home.clone());
    let p = store.add(&repo)?;
    let w = store.create_worktree(&p, "chosen", None)?;
    let private = store.create_worktree(&p, "private-parent", None)?;
    store.set_parent(&p, &w.path, Some(&private.path))?;
    let reg = store.publish_caller_parent(
        &p,
        &w.path,
        &ruca_workspace::lineage::Checkout::read(&p.path, &w.path)?,
    )?;
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--edit-worktree-metadata", &w.path),
            ("--allow-order-worktree", &private.path),
        ],
    )?;
    let method = "worktree.set";
    let id = format!("{}::{}", p.runtime_id(), w.path.display());
    let get = json!({"worktree":format!("id:{id}")});
    let mut peer = super::peer::Peer::open(&link).await?;
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone
            .call(method, json!({"worktree":w.path,"isPinned":true}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(method, json!({"worktree":private.path,"comment":"never"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let all = json!({"worktree":format!("path:{}",w.path.display()),"displayName":"Review","comment":"line one\n한글","isPinned":true,"isUnread":true});
    let initial = peer.call(method, all.clone()).await?;
    assert_eq!(initial["ok"], true, "{initial}");
    assert_eq!(initial["result"]["worktree"]["id"], id);
    assert_eq!(initial["result"]["worktree"]["instanceId"], reg.instance_id);
    assert_eq!(initial["result"]["worktree"]["displayName"], "Review");
    assert_eq!(initial["result"]["worktree"]["isUnread"], true);
    assert_eq!(initial["result"]["worktree"]["comment"], "line one\n한글");
    assert!(initial["result"]["worktree"]["parentWorktreeId"].is_null());
    assert!(!initial.to_string().contains("private-parent"));
    // JSON escapes and encrypted transport framing are larger than the plaintext annotation.
    let full = "\u{0007}".repeat(65536);
    let maximum = peer
        .call(method, json!({"worktree":id,"comment":full}))
        .await?;
    assert_eq!(
        maximum["result"]["worktree"]["comment"]
            .as_str()
            .map(str::len),
        Some(65536)
    );
    let mut wide = vec!["x".repeat(400); 255];
    wide.push(format!("{}::{}", p.runtime_id(), private.path.display()));
    assert_eq!(
        peer.call("worktree.persistSortOrder", json!({"orderedIds":wide}))
            .await?["result"]["updated"],
        1
    );
    assert_eq!(
        peer.call(method, all.clone()).await?["result"],
        initial["result"]
    );
    let saved = fs::read(home.join("projects.json"))?;
    assert_eq!(peer.call(method, all).await?["result"], initial["result"]);
    assert_eq!(saved, fs::read(home.join("projects.json"))?);
    for (field, value) in [
        ("sparseDirectories", json!([])),
        ("isArchived", json!(true)),
        ("acknowledgeAttention", json!(true)),
        ("isPinned", json!(null)),
        ("displayName", json!("over\nlines")),
        ("comment", json!("x".repeat(65537))),
    ] {
        let mut bad = json!({"worktree":id,"isUnread":false});
        bad[field] = value;
        assert_eq!(
            peer.call(method, bad).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call(method, get.clone()).await?["result"],
        initial["result"]
    );
    let mut second = super::peer::Peer::open(&link).await?;
    let (first, other) = tokio::join!(
        peer.call(method, json!({"worktree":id,"comment":"second writer"})),
        second.call(
            method,
            json!({"worktree":id,"displayName":"second name","isUnread":false})
        )
    );
    assert_eq!(first?["ok"], true);
    assert_eq!(other?["ok"], true);
    let read = peer.call(method, get.clone()).await?;
    let r = &read["result"]["worktree"];
    assert_eq!(r["comment"], "second writer");
    assert_eq!(r["displayName"], "second name");
    assert_eq!(r["isPinned"], true);
    assert_eq!(r["isUnread"], false);
    let clear = peer
        .call(method, json!({"worktree":id,"displayName":"","comment":""}))
        .await?;
    assert_eq!(clear["result"]["worktree"]["displayName"], "chosen");
    assert_eq!(clear["result"]["worktree"]["comment"], "");
    let owner = store.workspace_metadata(&p, &w, Patch::default())?;
    assert_eq!(owner.parent, Some(private.path.clone()));
    assert!(owner.name.is_none() && owner.pinned);
    store.set_archived(&p, &w.path, true)?;
    assert_eq!(
        peer.call(method, get.clone()).await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&p, &w.path, false)?;
    assert_eq!(peer.call(method, get.clone()).await?["ok"], true);
    store.remove(&p.path)?;
    store.add(&p.path)?;
    assert_eq!(
        peer.call(method, get).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
