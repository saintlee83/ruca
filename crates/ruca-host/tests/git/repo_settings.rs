use super::*;

fn requests(selector: &str) -> [RuntimeRequest; 3] {
    [
        RuntimeRequest::RepoSetupScriptImports {
            selector: selector.into(),
        },
        RuntimeRequest::RepoBaseRefDefault {
            selector: selector.into(),
        },
        RuntimeRequest::RepoSparsePresets {
            selector: selector.into(),
        },
    ]
}

async fn query(link: &Path, selector: &str, which: usize) -> Result<Value> {
    let request = requests(selector).into_iter().nth(which).unwrap();
    inspect(Offer::read_file(link)?, request).await
}

async fn denied(link: &Path, selector: &str) -> Result<()> {
    for request in requests(selector) {
        let response = inspect(Offer::read_file(link)?, request).await?;
        assert_eq!(response["error"]["code"], "permission_denied", "{response}");
        assert!(response.get("result").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn repo_settings_uses_local_refs_pinned_imports_and_durable_owner_presets() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let store = Store::new(profile.clone());
    let repo = tmp.path().join("example");
    let foreign = tmp.path().join("other");
    fs::create_dir(&repo)?;
    fs::create_dir(&foreign)?;
    git(&repo, &["init", "-qb", "topic"])?;
    git(&foreign, &["init", "-qb", "private"])?;
    let project = store.add(&repo)?;
    let private = store.add(&foreign)?;
    store.sparse_preset(
        &private.path,
        "private-preset",
        Some(&["private-directory".into()]),
    )?;
    let marker = tmp.path().join("should-not-run");
    let script = format!("touch {}", marker.display());
    fs::create_dir(repo.join(".capy"))?;
    fs::write(
        repo.join(".capy/setup.json"),
        serde_json::to_vec(&json!({"scripts":{"initialize":script,"refresh":"ignored"}}))?,
    )?;
    store.sparse_preset(&project.path, "old", Some(&["historical".into()]))?;
    // A profile written by a previous version has no saved UUID or timestamps.
    let catalog = profile.join("projects.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&catalog)?)?;
    let settings = old["repo_settings"][project.path.to_str().unwrap()]
        .as_object_mut()
        .unwrap();
    assert!(settings.remove("preset_metadata").is_some());
    fs::write(&catalog, serde_json::to_vec(&old)?)?;
    store.sparse_preset(&project.path, "Alpha", Some(&["src".into()]))?;
    let link = profile.join("settings.link");
    let mobile = profile.join("settings.mobile");
    let _host = start_with(&profile, &repo, &link, &mobile, &["--share-repo-settings"])?;
    let id = format!("id:{}", project.runtime_id());
    let bytes = fs::read(&catalog)?;
    assert_eq!(
        query(&link, "name:example", 0).await?["result"],
        json!([{"provider":"capy","label":"Capy","files":[".capy/setup.json"],"setup":script,"unsupportedFields":["scripts.refresh"]}])
    );
    assert_eq!(
        query(&link, &id, 1).await?["result"],
        json!({"defaultBaseRef":null,"remoteCount":0})
    );
    let initial = query(&link, &id, 2).await?;
    let records = initial["result"]["presets"].as_array().unwrap();
    assert_eq!(records.len(), 2);
    let current = &records[0];
    let historic = &records[1];
    let created = current["createdAt"].as_u64().unwrap();
    assert!(created > 0);
    assert_eq!(current["updatedAt"], created);
    assert_eq!(
        uuid::Uuid::parse_str(current["id"].as_str().unwrap())?.get_version_num(),
        4
    );
    assert_eq!(
        current,
        &json!({"id":current["id"],"repoId":project.runtime_id(),"name":"Alpha","directories":["src"],"createdAt":created,"updatedAt":created})
    );
    assert_eq!(historic["name"], "old");
    assert_eq!(historic["createdAt"], 0);
    assert_eq!(historic["updatedAt"], 0);
    assert_eq!(query(&link, &id, 2).await?["result"], initial["result"]);
    assert_eq!(
        fs::read(&catalog)?,
        bytes,
        "reading changed the owner catalog"
    );
    // A separately registered directory inside the project is a distinct owner boundary.
    store.add_as(&repo.join(".capy"), ProjectKind::Folder)?;
    assert_eq!(query(&link, &id, 0).await?["result"], json!([]));
    store.remove(&repo.join(".capy"))?;
    fs::hard_link(
        repo.join(".capy/setup.json"),
        foreign.join("private-source"),
    )?;
    assert_eq!(query(&link, &id, 0).await?["result"], json!([]));
    fs::remove_file(foreign.join("private-source"))?;
    assert_eq!(query(&link, &id, 0).await?["result"][0]["provider"], "capy");

    git(
        &repo,
        &[
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "test",
        ],
    )?;
    store.set_base(&repo, Some("topic"))?;
    git(&repo, &["branch", "master"])?;
    assert_eq!(
        query(&link, &id, 1).await?["result"]["defaultBaseRef"],
        "master"
    );
    git(&repo, &["branch", "main"])?;
    assert_eq!(
        query(&link, &id, 1).await?["result"]["defaultBaseRef"],
        "main"
    );
    git(
        &repo,
        &["remote", "add", "origin", "https://private.invalid/example"],
    )?;
    git(
        &repo,
        &["remote", "add", "backup", "https://second.invalid/example"],
    )?;
    git(&repo, &["update-ref", "refs/remotes/origin/master", "HEAD"])?;
    assert_eq!(
        query(&link, &id, 1).await?["result"],
        json!({"defaultBaseRef":"origin/master","remoteCount":2})
    );
    git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    git(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/unborn",
        ],
    )?;
    assert_eq!(
        query(&link, &id, 1).await?["result"]["defaultBaseRef"],
        "origin/main"
    );
    git(&repo, &["update-ref", "refs/remotes/origin/trunk", "HEAD"])?;
    git(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    )?;
    assert_eq!(
        query(&link, &id, 1).await?["result"],
        json!({"defaultBaseRef":"origin/trunk","remoteCount":2})
    );

    git(
        &repo,
        &[
            "config",
            "remote.fetchOnly.fetch",
            "+refs/heads/*:refs/remotes/fetchOnly/*",
        ],
    )?;
    let private_config = foreign.join("unshared-config");
    fs::write(
        &private_config,
        "[remote \"private\"]\n url = https://private.invalid\n",
    )?;
    git(
        &repo,
        &["config", "include.path", private_config.to_str().unwrap()],
    )?;
    git(&repo, &["pack-refs", "--all", "--prune"])?;
    assert_eq!(
        query(&link, &id, 1).await?["result"],
        json!({"defaultBaseRef":"origin/trunk","remoteCount":3})
    );
    #[cfg(unix)]
    {
        let origin = repo.join(".git/refs/remotes/origin");
        let moved = repo.join(".git/refs/remotes/saved");
        fs::rename(&origin, &moved)?;
        std::os::unix::fs::symlink(&foreign, &origin)?;
        let response = query(&link, &id, 1).await?;
        assert_eq!(response["error"]["code"], "permission_denied", "{response}");
        fs::remove_file(&origin)?;
        fs::rename(&moved, &origin)?;
    }

    store.sparse_preset(&project.path, "Alpha", Some(&["changed".into()]))?;
    let changed = query(&link, &id, 2).await?;
    let changed = &changed["result"]["presets"][0];
    assert_eq!(changed["id"], current["id"]);
    assert_eq!(changed["createdAt"], created);
    assert!(changed["updatedAt"].as_u64().unwrap() >= created);
    assert_eq!(changed["directories"], json!(["changed"]));
    store.sparse_preset(&project.path, "Alpha", None)?;
    store.sparse_preset(&project.path, "Alpha", Some(&["new".into()]))?;
    assert_ne!(
        query(&link, &id, 2).await?["result"]["presets"][0]["id"],
        current["id"]
    );
    store.rename_project(&project.path, "renamed")?;
    denied(&link, "name:example").await?;
    assert_eq!(query(&link, "name:renamed", 2).await?["ok"], true);
    denied(&link, &private.runtime_id()).await?;
    let linked = tmp.path().join("linked");
    store.create_worktree(&project, "linked", Some(&linked))?;
    denied(&link, linked.to_str().unwrap()).await?;
    let read = profile.join("git.link");
    let _git_host = start(&profile, &repo, &read, &profile.join("git.mobile"))?;
    denied(&read, &id).await?;
    let content = fs::read_to_string(&mobile)?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(content.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(hint.to_string())
    );
    for req in requests(&id) {
        assert_eq!(
            inspect(Offer::read(forged.as_bytes())?, req).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert!(!marker.exists());

    // A replacement with an intact Git directory and an identical path is still a new root.
    let moved = tmp.path().join("moved");
    if root_pin::try_move_pinned_root(&repo, &moved)? {
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-qb", "private"])?;
        denied(&link, &id).await?;
        fs::remove_dir_all(&repo)?;
        fs::rename(&moved, &repo)?;
    }
    assert_eq!(
        query(&link, &id, 1).await?["result"]["defaultBaseRef"],
        "origin/trunk"
    );
    store.remove(&project.path)?;
    denied(&link, &id).await?;
    store.add(&repo)?;
    denied(&link, &id).await?;
    Ok(())
}

#[tokio::test]
async fn repo_settings_folder_defaults_and_archived_registration() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let folder = tmp.path().join("notes");
    fs::create_dir(&folder)?;
    let store = Store::new(profile.clone());
    let project = store.add_as(&folder, ProjectKind::Folder)?;
    let link = profile.join("folder.link");
    let _host = start_with(
        &profile,
        &folder,
        &link,
        &profile.join("mobile"),
        &["--share-repo-settings"],
    )?;
    let id = project.runtime_id();
    assert_eq!(query(&link, &id, 0).await?["result"], json!([]));
    assert_eq!(
        query(&link, &id, 1).await?["result"],
        json!({"defaultBaseRef":null,"remoteCount":0})
    );
    assert_eq!(query(&link, &id, 2).await?["result"], json!({"presets":[]}));
    store.set_archived(&project, &folder, true)?;
    denied(&link, &id).await?;
    store.set_archived(&project, &folder, false)?;
    assert_eq!(query(&link, &id, 2).await?["result"], json!({"presets":[]}));
    Ok(())
}

#[tokio::test]
async fn paired_issue_command_reads_only_explicit_project_and_sources() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let store = Store::new(profile.clone());
    let repo = tmp.path().join("example");
    fs::create_dir_all(repo.join(".orca"))?;
    git(&repo, &["init", "-qb", "main"])?;
    let project = store.add(&repo)?;
    let local_path = project.path.join(".orca").join("issue-command");
    let marker = tmp.path().join("not-run");
    let content = format!("touch {}", marker.display());
    fs::write(&local_path, format!("  {content}\n"))?;
    fs::write(repo.join("orca.yaml"), "issueCommand: shared command\n")?;
    let link = profile.join("issues.link");
    let mobile = profile.join("issues.mobile");
    let _host = start_with(&profile, &repo, &link, &mobile, &["--share-issue-command"])?;
    let request = || RuntimeRequest::RepoIssueCommand {
        selector: project.runtime_id(),
    };
    let read = || inspect(Offer::read_file(&link).unwrap(), request());
    assert_eq!(
        read().await?["result"],
        json!({
            "localContent":content,"sharedContent":"shared command","effectiveContent":content,"localFilePath":local_path,"source":"local"
        })
    );
    let write = |content: &str| RuntimeRequest::RepoWriteIssueCommand {
        selector: project.runtime_id(),
        content: content.into(),
    };
    assert_eq!(
        inspect(Offer::read_file(&link)?, write("wrong")).await?["error"]["code"],
        "permission_denied"
    );
    let write_link = profile.join("write.link");
    let _writer = start_with(
        &profile,
        &repo,
        &write_link,
        &profile.join("write.mobile"),
        &["--edit-issue-command"],
    )?;
    assert_eq!(
        inspect(Offer::read_file(&write_link)?, request()).await?["error"]["code"],
        "permission_denied"
    );
    let edit = |content: &str| inspect(Offer::read_file(&write_link).unwrap(), write(content));
    let long = format!("{}{}", "λ".repeat(30_000), " run");
    assert_eq!(edit(&long).await?["result"], json!({"ok":true}));
    assert_eq!(store.repo_issue_command(&project)?.unwrap().content, long);
    assert_eq!(edit("bad\0input").await?["error"]["code"], "invalid_params");
    assert_eq!(read().await?["result"]["effectiveContent"], long);
    assert_eq!(edit("  ").await?["result"], json!({"ok":true}));
    assert_eq!(
        read().await?["result"]["effectiveContent"],
        "shared command"
    );
    assert_eq!(
        store.repo_issue_command(&project)?.unwrap().content,
        "shared command"
    );
    assert_eq!(fs::read_to_string(&local_path)?, format!("  {content}\n"));
    store.set_issue_command(&repo, None)?;
    assert_eq!(read().await?["result"]["effectiveContent"], content);
    denied(&link, &project.runtime_id()).await?;
    let link2 = profile.join("settings-only.link");
    let _settings = start_with(
        &profile,
        &repo,
        &link2,
        &profile.join("settings-only.mobile"),
        &["--share-repo-settings"],
    )?;
    assert_eq!(
        inspect(Offer::read_file(&link2)?, request()).await?["error"]["code"],
        "permission_denied"
    );
    store.set_issue_command(&repo, Some("profile command".into()))?;
    let result = read().await?["result"].clone();
    assert_eq!(result["effectiveContent"], "profile command");
    assert_eq!(result["localStorage"], "profile");
    store.set_issue_command(&repo, None)?;
    store.add_as(&repo.join(".orca"), ProjectKind::Folder)?;
    assert_eq!(read().await?["result"]["source"], "shared");
    store.remove(&repo.join(".orca"))?;
    fs::hard_link(&local_path, tmp.path().join("outside"))?;
    assert_eq!(read().await?["result"]["localContent"], Value::Null);
    let code = fs::read_to_string(mobile)?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(hint.to_string())
    );
    assert_eq!(
        inspect(Offer::read(forged.as_bytes())?, request()).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!marker.exists());
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(edit("stale").await?["error"]["code"], "permission_denied");
    assert_eq!(read().await?["error"]["code"], "permission_denied");
    Ok(())
}

#[tokio::test]
async fn sparse_edits_preserve_identity_and_require_current_project_write_grant() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let repo = tmp.path().join("checkout");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let link = profile.join("edit.link");
    let mobile = profile.join("edit.mobile");
    let _writer = start_with(&profile, &repo, &link, &mobile, &["--edit-sparse-presets"])?;
    let read_link = profile.join("read.link");
    let _reader = start_with(
        &profile,
        &repo,
        &read_link,
        &profile.join("read.mobile"),
        &["--share-repo-settings"],
    )?;
    let select = project.runtime_id();
    let save = |id, name: &str, dir: &str| RuntimeRequest::RepoSaveSparsePreset {
        selector: select.clone(),
        id,
        name: name.into(),
        directories: vec![dir.into()],
    };
    let remove = |id| RuntimeRequest::RepoRemoveSparsePreset {
        selector: select.clone(),
        id,
    };
    let call = |req| inspect(Offer::read_file(&link).unwrap(), req);
    let r = inspect(Offer::read_file(&read_link)?, save(None, "one", "src")).await?;
    assert_eq!(r["error"]["code"], "permission_denied");
    let one = call(save(None, "one", "src/")).await?["result"]["preset"].clone();
    let id = uuid::Uuid::parse_str(one["id"].as_str().unwrap())?;
    assert_eq!(one["directories"], json!(["src"]));
    assert_eq!(
        call(save(None, "one", "src")).await?["result"]["preset"],
        one
    );
    assert_eq!(
        call(save(None, "one", "another")).await?["error"]["code"],
        "preset_name_conflict"
    );
    assert_eq!(
        call(save(Some(id), "renamed", "../private")).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        call(save(Some(uuid::Uuid::new_v4()), "renamed", "lib")).await?["error"]["code"],
        "invalid_params"
    );
    store.sparse_preset(&repo, "owner", Some(&["owner-dir".into()]))?;
    assert_eq!(
        call(save(Some(id), "owner", "new")).await?["error"]["code"],
        "preset_name_conflict"
    );
    let renamed = call(save(Some(id), "renamed", "lib")).await?["result"]["preset"].clone();
    assert_eq!(renamed["id"], one["id"]);
    assert_eq!(renamed["createdAt"], one["createdAt"]);
    assert_eq!(renamed["directories"], json!(["lib"]));
    let listed = query(&read_link, &select, 2).await?;
    assert!(
        listed["result"]["presets"]
            .as_array()
            .unwrap()
            .contains(&renamed)
    );
    assert_eq!(
        query(&link, &select, 2).await?["error"]["code"],
        "permission_denied"
    );
    let code = fs::read_to_string(mobile)?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(hint.to_string())
    );
    assert_eq!(
        inspect(Offer::read(forged.as_bytes())?, remove(id)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(store.sparse_preset_records(&project)?.len(), 2);
    for _ in 0..2 {
        assert_eq!(call(remove(id)).await?["result"], json!({"removed":true}));
    }
    assert_eq!(store.sparse_preset_records(&project)?[0].name, "owner");
    let epoch = store.grant_repo_settings(&project)?;
    store.remove(&repo)?;
    let replacement = store.add(&repo)?;
    store.grant_repo_settings(&replacement)?;
    assert_eq!(
        call(save(None, "one", "src")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        store
            .save_shared_sparse_preset(&replacement, &epoch, None, "one", &["src".into()])
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(store.sparse_preset_records(&replacement)?.is_empty());
    assert!(!repo.join("lib").exists());
    Ok(())
}

#[tokio::test]
async fn paired_base_change_uses_pinned_git_and_drives_the_next_owner_worktree() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let repo = tmp.path().join("checkout");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "--object-format=sha256", "-qb", "main"])?;
    let commit = |title: &str| {
        git(
            &repo,
            &[
                "-c",
                "user.name=Owner",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                title,
            ],
        )
    };
    commit("original")?;
    let first = git(&repo, &["rev-parse", "HEAD"])?;
    git(&repo, &["branch", "release"])?;
    git(
        &repo,
        &[
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=test@example.invalid",
            "tag",
            "-a",
            "release",
            "-m",
            "release",
        ],
    )?;
    commit("newer")?;
    git(&repo, &["pack-refs", "--all", "--prune"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let link = profile.join("base.link");
    let _writer = start_with(
        &profile,
        &repo,
        &link,
        &profile.join("base.mobile"),
        &["--edit-repo-base"],
    )?;
    let read = profile.join("read.link");
    let _reader = start_with(
        &profile,
        &repo,
        &read,
        &profile.join("read.mobile"),
        &["--share-repo-settings", "--edit-sparse-presets"],
    )?;
    let request = |name: &str| RuntimeRequest::RepoSetBaseRef {
        selector: project.runtime_id(),
        name: name.into(),
    };
    let set = |name: &str| inspect(Offer::read_file(&link).unwrap(), request(name));
    assert_eq!(
        inspect(Offer::read_file(&read)?, request("HEAD")).await?["error"]["code"],
        "permission_denied"
    );
    for name in [
        "-remote",
        "HEAD~1",
        "refs/notes/private",
        "main:secret",
        "does-not-exist",
    ] {
        assert_eq!(
            set(name).await?["error"]["code"],
            "invalid_params",
            "{name}"
        );
    }
    assert_eq!(set("release").await?["error"]["code"], "ref_ambiguous");
    for name in ["HEAD", &first, "refs/tags/release", "refs/heads/release"] {
        let response = set(name).await?;
        assert_eq!(
            response["result"]["repo"]["worktreeBaseRef"], name,
            "{response}"
        );
        assert_eq!(response["result"]["repo"]["id"], project.runtime_id());
    }
    // A later namesake tag must not redirect an already selected short branch name.
    git(&repo, &["branch", "unique", &first])?;
    assert_eq!(
        set("unique").await?["result"]["repo"]["worktreeBaseRef"],
        "refs/heads/unique"
    );
    git(&repo, &["tag", "unique", "HEAD"])?;
    let wt = tmp.path().join("feature");
    store.create_worktree(&project, "from-paired-base", Some(&wt))?;
    assert_eq!(git(&wt, &["rev-parse", "HEAD"])?, first);
    assert_ne!(git(&repo, &["rev-parse", "HEAD"])?, first);
    let packed = repo.join(".git/packed-refs");
    fs::hard_link(&packed, tmp.path().join("shared-packed"))?;
    assert_eq!(
        set("refs/heads/release").await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_file(tmp.path().join("shared-packed"))?;

    #[cfg(unix)]
    {
        let external = tmp.path().join("outside");
        fs::create_dir(&external)?;
        fs::write(external.join("hidden"), &first)?;
        std::os::unix::fs::symlink(&external, repo.join(".git/refs/heads/moved"))?;
        assert_eq!(
            set("moved/hidden").await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        store.repo_settings(&repo)?.base_ref.as_deref(),
        Some("refs/heads/unique")
    );
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(set("HEAD").await?["error"]["code"], "permission_denied");
    Ok(())
}
