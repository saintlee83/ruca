use super::*;
use ruca_remote::RuntimeRequest::{FolderPathStatus, FolderShow, FolderWorkspaces};
use ruca_workspace::{folders::Selector, workspace_meta::Patch};
use serde_json::json;

#[tokio::test]
async fn folder_records_and_path_status_are_limited_to_the_explicit_runtime_grant() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("parent");
    let selected = root.join("plain");
    let hidden = tmp.path().join("unshared");
    fs::create_dir_all(&selected)?;
    fs::create_dir(&hidden)?;
    let store = Store::new(home.clone());
    let shared = store.add_as(&selected, ProjectKind::Folder)?;
    let hidden = store.add_as(&hidden, ProjectKind::Folder)?;
    let group = store.create_group("Shared group", None, Some(&shared.path))?;
    let unrelated = store.create_group("Unrelated group", None, Some(&shared.path))?;
    store.move_group_project(&shared.path, Some(&group.id), None)?;
    let main = store.workspaces(&shared, false)?.remove(0);
    store.workspace_metadata(
        &shared,
        &main,
        Patch {
            name: Some("Saved label".into()),
            comment: Some("explicitly shared note".into()),
            status: Some("review".into()),
            pinned: Some(true),
            unread: Some(true),
            order: Some(7),
        },
    )?;
    store.set_archived(&shared, &shared.path, true)?;
    let disabled_link = home.join("disabled");
    let disabled = start(
        &home,
        "127.0.0.1:0",
        &disabled_link,
        None,
        false,
        &[("--share-files", &hidden.path)],
    )?;
    assert_eq!(
        inspect(Offer::read_file(&disabled_link)?, FolderWorkspaces).await?["error"]["code"],
        "permission_denied"
    );
    drop(disabled);
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-folder", &shared.path)],
    )?;
    let read = |r| inspect(Offer::read_file(&link).unwrap(), r);
    let list = read(FolderWorkspaces).await?;
    let rows = list["result"]["folderWorkspaces"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["name"], "Saved label");
    assert_eq!(row["comment"], "explicitly shared note");
    assert_eq!(row["isArchived"], true);
    assert_eq!(row["isUnread"], true);
    assert_eq!(row["isPinned"], true);
    assert_eq!(row["workspaceStatus"], "review");
    assert_eq!(row["sortOrder"], 7);
    assert_eq!(row["projectGroupId"], group.id);
    assert_eq!(row["folderPath"], json!(shared.path));
    let id = row["id"].as_str().unwrap();
    let show = || FolderShow(id.to_owned());
    assert_eq!(&read(show()).await?["result"]["folderWorkspace"], row);
    let hidden_id = store.folder_registration(&hidden.path)?.folder_workspace_id;
    let denied = read(FolderShow(hidden_id)).await?;
    assert_eq!(denied["error"]["code"], "permission_denied");
    assert!(!denied.to_string().contains(hidden.path.to_str().unwrap()));
    let mut direct = super::peer::Peer::open(&link).await?;
    for malformed in [
        json!({"path":shared.path}),
        json!({"projectGroupId":group.id}),
        json!({"folderWorkspaceId":" "}),
        json!({"folderWorkspaceId":id,"path":shared.path}),
    ] {
        assert!(direct.call("folderWorkspace.show", malformed).await?["error"]["code"].is_string());
    }
    let by_id = || {
        FolderPathStatus(Selector::FolderWorkspace {
            folder_workspace_id: id.into(),
        })
    };
    let by_group = |id: &str| {
        FolderPathStatus(Selector::ProjectGroup {
            project_group_id: id.into(),
        })
    };
    let by_path = |p: &Path| {
        FolderPathStatus(Selector::Path {
            path: p.to_owned(),
            connection_id: None,
        })
    };
    for request in [by_id(), by_group(&group.id), by_path(&shared.path)] {
        assert_eq!(
            read(request).await?["result"]["status"],
            json!({"path":shared.path,"exists":true})
        );
    }
    for request in [
        by_group(&unrelated.id),
        by_path(&hidden.path),
        by_path(&root),
        by_path(&shared.path.join("child")),
        by_path(&home),
        by_path(&tmp.path().join("missing")),
    ] {
        let response = read(request).await?;
        assert_eq!(response["error"]["code"], "permission_denied");
        assert!(!response.to_string().contains(hidden.path.to_str().unwrap()));
    }
    let status = read(FolderPathStatus(Selector::Path {
        path: shared.path.clone(),
        connection_id: Some("other-host".into()),
    }))
    .await?;
    assert_eq!(status["result"]["status"]["reason"], "unavailable");
    fs::remove_dir(&selected)?;
    assert_eq!(&read(show()).await?["result"]["folderWorkspace"], row);
    assert_eq!(
        read(by_id()).await?["result"]["status"]["reason"],
        "missing"
    );
    assert_eq!(
        read(FolderWorkspaces).await?["result"]["folderWorkspaces"],
        json!(rows)
    );
    fs::write(&selected, "unrelated contents")?;
    assert_eq!(
        read(by_id()).await?["result"]["status"]["reason"],
        "not-directory"
    );
    fs::remove_file(&selected)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&hidden.path, &selected)?;
        assert_eq!(
            read(by_id()).await?["result"]["status"]["reason"],
            "unavailable"
        );
        fs::remove_file(&selected)?;
        fs::rename(&root, tmp.path().join("moved"))?;
        std::os::unix::fs::symlink(&hidden.path, &root)?;
        assert_eq!(
            read(by_id()).await?["result"]["status"]["reason"],
            "unavailable"
        );
        fs::remove_file(&root)?;
        fs::rename(tmp.path().join("moved"), &root)?;
    }
    let code = fs::read_to_string(mobile)?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = json!("runtime");
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    for request in [by_id(), FolderWorkspaces] {
        assert_eq!(
            inspect(Offer::read(forged.as_bytes())?, request).await?["error"]["code"],
            "permission_denied"
        );
    }
    fs::create_dir(&selected)?;
    store.remove(&shared.path)?;
    assert_eq!(read(show()).await?["error"]["code"], "permission_denied");
    store.add_as(&selected, ProjectKind::Folder)?;
    assert_eq!(read(show()).await?["error"]["code"], "permission_denied");
    assert_eq!(read(by_id()).await?["error"]["code"], "permission_denied");
    assert_eq!(
        read(FolderWorkspaces).await?["result"]["folderWorkspaces"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn a_reference_search_names_the_projects_it_left_out() -> Result<()> {
    use super::peer::Peer;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let store = Store::new(home.clone());
    let url = "https://github.com/example/demo/pull/7";
    let mut projects = Vec::new();
    for (name, kind) in [
        ("broken", ProjectKind::Git),
        ("missing", ProjectKind::Folder),
        ("good", ProjectKind::Folder),
    ] {
        let path = tmp.path().join(name);
        fs::create_dir(&path)?;
        if kind == ProjectKind::Git {
            let git = Command::new("git").arg("init").arg(&path).output()?;
            assert!(git.status.success());
        }
        let project = store.add_as(&path, kind)?;
        let ws = store.workspaces(&project, false)?.remove(0);
        store.edit_reference(&project, &ws, url, true)?;
        projects.push(project);
    }
    fs::rename(
        projects[0].path.join(".git"),
        projects[0].path.join("moved"),
    )?;
    fs::rename(&projects[1].path, tmp.path().join("elsewhere"))?;
    let link = home.join("runtime");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-references");
    let _host = start_command(command, &home, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let method = "reference.find";
    let found = peer.call(method, json!({"query":url})).await?["result"].take();
    assert_eq!(found["matches"].as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found["matches"][0]["workspace"]["name"], "good");
    let mut named: Vec<_> = found["leftOut"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    named.sort();
    assert_eq!(named, ["broken", "missing"]);

    // The projects beside the chosen one do not matter, and the chosen one must be searched.
    let path = format!("path:{}", projects[2].path.display());
    let chosen = peer
        .call(method, json!({"query":url,"worktree":path}))
        .await?["result"]
        .take();
    assert_eq!(chosen["matches"].as_array().unwrap().len(), 1, "{chosen}");
    assert!(chosen["leftOut"].is_null());
    for name in ["broken", "missing"] {
        let reply = peer.call(method, json!({"query":url,"repo":name})).await?;
        assert_eq!(reply["error"]["code"], "workspace_unavailable", "{reply}");
    }
    Ok(())
}

#[tokio::test]
async fn folder_update_is_scoped_atomic_and_preserves_effective_metadata_across_restart()
-> Result<()> {
    use super::peer::Peer;
    use ruca_transport::offer::ParsedOffer;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let store = Store::new(home.clone());
    let mut projects = Vec::new();
    for name in ["editable", "shared", "hidden"] {
        let path = tmp.path().join(name);
        fs::create_dir(&path)?;
        projects.push(store.add_as(&path, ProjectKind::Folder)?);
    }
    let [edit, readonly, hidden] = projects.as_slice() else {
        unreachable!()
    };
    let linked = store.create_group("Keep group", None, Some(&edit.path))?;
    store.move_group_project(&edit.path, Some(&linked.id), None)?;
    let ws = store.workspaces(edit, false)?.remove(0);
    store.select_workspace(edit, &ws)?;
    fs::write(edit.path.join("keep.txt"), "workspace content")?;
    let rows = store.folders()?.rows;
    let id = |path: &Path| {
        rows.iter()
            .find(|x| x.folder_path == path)
            .unwrap()
            .id
            .clone()
    };
    let edit_id = id(&edit.path);
    let update = |id: &str, changes: Value| json!({"folderWorkspaceId":id,"requireUniqueId":true,"updates":changes});
    let runtime = home.join("runtime");
    let phone = home.join("mobile");
    let grants = [
        ("--share-folder", readonly.path.as_path()),
        ("--edit-folder", edit.path.as_path()),
    ];
    let host = start(&home, "127.0.0.1:0", &runtime, Some(&phone), false, &grants)?;
    let mut a = Peer::open(&runtime).await?;
    let mut b = Peer::open(&runtime).await?;
    let mobile = MobileProfile::prepare(&fs::read_to_string(&phone)?)?
        .finish()
        .await?;
    let mobile_code = serde_json::to_value(mobile)?["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(mobile_code.as_bytes(), "mobile")?,
        false,
    )
    .await?;
    let method = "folderWorkspace.update";
    for bad in [
        id(&readonly.path),
        id(&hidden.path),
        "/arbitrary/path".into(),
    ] {
        assert_eq!(
            a.call(method, update(&bad, json!({"comment":"denied"})))
                .await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        mobile
            .call(method, update(&edit_id, json!({"name":"denied"})))
            .await?["error"]["code"],
        "permission_denied"
    );
    for patch in [
        json!({"name":"blocked","folderPath":hidden.path}),
        json!({"name":"blocked","linkedTask":{"provider":"jira","type":"issue","number":0,"title":"bad","url":"file:///private.txt"}}),
        json!({"name":"blocked","linkedTask":{"provider":"other","type":"pr","number":7,"title":"bad","url":"https://example.invalid/7"}}),
        json!({"comment":"blocked","isUnread":null}),
        json!({"name":"x\nline"}),
    ] {
        assert_eq!(
            a.call(method, update(&edit_id, patch)).await?["error"]["code"],
            "invalid_params"
        );
    }
    let task = json!({"provider":"gitlab","type":"mr","number":7,"title":"리뷰","url":"https://gitlab.example/team/app/-/merge_requests/7","repoId":"team/app"});
    let mut spaced = task.clone();
    spaced["title"] = " 리뷰 ".into();
    spaced["jiraIdentifier"] = " ".into();
    let first = update(
        &edit_id,
        json!({"name":"Team folder","isPinned":true,"sortOrder":3.75,"manualOrder":-1.5,"lastActivityAt":12345.25}),
    );
    let second = update(
        &edit_id,
        json!({"comment":"회의 메모 🌱","workspaceStatus":"review","isArchived":true,"isUnread":true,"linkedTask":spaced}),
    );
    let (first, second) = tokio::join!(a.call(method, first), b.call(method, second));
    assert_eq!(first?["result"]["folderWorkspace"]["name"], "Team folder");
    assert_eq!(
        second?["result"]["folderWorkspace"]["comment"],
        "회의 메모 🌱"
    );
    assert!(store.selected_workspace().is_err());
    let read = a.call("folderWorkspace.list", json!({})).await?;
    let rows = read["result"]["folderWorkspaces"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let saved = rows.iter().find(|r| r["id"] == edit_id).unwrap();
    for (k,v) in json!({"name":"Team folder","comment":"회의 메모 🌱","workspaceStatus":"review","isPinned":true,"isArchived":true,"isUnread":true,"sortOrder":3.75,"manualOrder":-1.5,"lastActivityAt":12345.25,"projectGroupId":linked.id}).as_object().unwrap(){
        assert_eq!(&saved[k],v,"{k}");
    }
    assert_eq!(saved["linkedTask"], task);
    let url = task["url"].as_str().unwrap();
    let selected = store.references(&edit.path, &edit.path)?;
    assert_eq!(selected.len(), 1);
    assert!(selected[0].selected);
    assert_eq!(
        store
            .find_references(url, None, Some(&edit.path), true, 1, |_, error| {
                error.map_or(Ok(()), Err)
            })?
            .0
            .len(),
        1
    );
    let combined = store.edit_reference(edit, &ws, url, true)?;
    assert_eq!(combined.len(), 1);
    assert!(combined[0].selected);
    assert!(saved["updatedAt"].as_u64() > Some(0));
    assert_eq!(fs::read(edit.path.join("keep.txt"))?, b"workspace content");
    let hidden_row = store
        .folders()?
        .rows
        .into_iter()
        .find(|r| r.folder_path == hidden.path)
        .unwrap();
    assert!(hidden_row.comment.is_empty());
    drop(host);
    fs::rename(&edit.path, tmp.path().join("renamed-by-owner"))?;
    let again = home.join("again");
    let _host = start(&home, "127.0.0.1:0", &again, None, false, &grants)?;
    let mut a = Peer::open(&again).await?;
    let unchanged = a.call(method, update(&edit_id, json!({}))).await?;
    assert_eq!(&unchanged["result"]["folderWorkspace"], saved);
    let reset = a
        .call(
            method,
            update(
                &edit_id,
                json!({"isArchived":false,"comment":"","sortOrder":17,"linkedTask":null}),
            ),
        )
        .await?;
    assert!(reset["result"]["folderWorkspace"]["linkedTask"].is_null());
    let manual = store.references(&edit.path, &edit.path)?;
    assert_eq!(manual.len(), 1);
    assert!(!manual[0].selected);
    assert_eq!(reset["result"]["folderWorkspace"]["sortOrder"], 17);
    assert_eq!(reset["result"]["folderWorkspace"]["manualOrder"], -1.5);
    assert_eq!(reset["result"]["folderWorkspace"]["isArchived"], false);
    assert_eq!(reset["result"]["folderWorkspace"]["comment"], "");
    assert!(!edit.path.exists());
    assert_eq!(
        fs::read(tmp.path().join("renamed-by-owner/keep.txt"))?,
        b"workspace content"
    );
    store.remove(&edit.path)?;
    assert_eq!(
        a.call(method, update(&edit_id, json!({"name":"missing"})))
            .await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn folder_removal_is_atomic_scoped_and_preserves_files_and_sessions() -> Result<()> {
    use super::peer::Peer;
    use ruca_sessions::{Store as Sessions, chat::Provider};
    use ruca_transport::offer::ParsedOffer;
    let temp = tempdir()?;
    let home_dir = tempdir()?; // session storage requires an owner-private profile
    let home = ruca_workspace::canonical_path(home_dir.path())?;
    let store = Store::new(home.clone());
    let register = |name| -> Result<_> {
        let path = temp.path().join(name);
        fs::create_dir(&path)?;
        Ok(store.add_as(&path, ProjectKind::Folder)?)
    };
    let selected = register("selected")?;
    let hidden = register("editable")?;
    let removed_by_owner = register("removed-by-owner")?;
    let missing = register("archived-and-missing")?;
    let id = |p: &Path| -> Result<String> {
        Ok(store
            .folders()?
            .rows
            .into_iter()
            .find(|f| f.folder_path == p)
            .unwrap()
            .id)
    };
    let selected_id = id(&selected.path)?;
    let missing_id = id(&missing.path)?;
    let removed_id = id(&removed_by_owner.path)?;
    let hidden_id = id(&hidden.path)?;
    let chats = Sessions::at(&home)?.chats()?;
    let chat = chats.create(&selected.path, Provider::Claude)?;
    let queued = chats.queue_add(chat, "Unsent draft from this workspace".into())?;
    fs::write(selected.path.join("notes.txt"), "unpublished file")?;
    let ws = store.workspaces(&selected, false)?.remove(0);
    let group = store.create_group("Surviving group", None, None)?;
    store.move_group_project(&selected.path, Some(&group.id), None)?;
    store.select_workspace(&selected, &ws)?;
    store.edit_reference(
        &selected,
        &ws,
        "https://github.com/example/test/issues/17",
        true,
    )?;
    store.set_archived(&missing, &missing.path, true)?;
    let moved = temp.path().join("moved-by-owner");
    fs::rename(&missing.path, &moved)?;
    let runtime = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--edit-folder", &hidden.path),
            ("--allow-remove-folder", &removed_by_owner.path),
            ("--allow-remove-folder", &selected.path),
            ("--allow-remove-folder", &missing.path),
        ],
    )?;
    let method = "folderWorkspace.delete";
    let delete = |id: &str| json!({"folderWorkspaceId":id,"requireUniqueId":true});
    let mut a = Peer::open(&runtime).await?;
    let mut b = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(method, delete(&selected_id)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(method, delete(&hidden_id)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(method, delete("foreign")).await?["error"]["code"],
        "permission_denied"
    );
    let listed = a.call("folderWorkspace.list", json!({})).await?;
    let visible = listed["result"]["folderWorkspaces"].as_array().unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["id"], hidden_id);
    for (param, val, error) in [
        ("runHooks", json!(true), "unsupported_hooks"),
        ("allowFailedArchiveHook", json!(true), "unsupported_hooks"),
        ("runHooks", Value::Null, "invalid_params"),
        ("requireUniqueId", json!("yes"), "invalid_params"),
        ("discardUnsavedDrafts", json!(true), "invalid_params"),
    ] {
        let mut req = delete(&selected_id);
        req[param] = val;
        assert_eq!(a.call(method, req).await?["error"]["code"], error);
    }
    assert!(store.get(&selected.path).is_ok());
    let (first, second) = tokio::join!(
        a.call(method, delete(&selected_id)),
        b.call(method, delete(&selected_id))
    );
    let responses = [first?["result"].clone(), second?["result"].clone()];
    assert!(
        responses.contains(&json!({"deleted":true}))
            && responses.contains(&json!({"deleted":false}))
    );
    assert_eq!(
        a.call(method, delete(&selected_id)).await?["result"],
        json!({"deleted":false})
    );
    assert!(store.selected_workspace().is_err());
    assert!(
        store
            .groups()?
            .iter()
            .find(|g| g.id == group.id)
            .unwrap()
            .projects
            .is_empty()
    );
    assert_eq!(
        fs::read(selected.path.join("notes.txt"))?,
        b"unpublished file"
    );
    assert_eq!(chats.info(chat)?.id, chat);
    assert!(store.get(&hidden.path).is_ok());
    assert_eq!(
        a.call(method, delete(&missing_id)).await?["result"],
        json!({"deleted":true})
    );
    assert!(moved.is_dir() && !missing.path.exists());
    store.remove(&removed_by_owner.path)?;
    store.add_as(&removed_by_owner.path, ProjectKind::Folder)?;
    assert_eq!(
        a.call(method, delete(&removed_id)).await?["error"]["code"],
        "permission_denied"
    );
    let retained = chats.queue_list(chat)?;
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].id, queued.id);
    assert_eq!(retained[0].prompt, "Unsent draft from this workspace");
    let again = store.add_as(&selected.path, ProjectKind::Folder)?;
    assert_eq!(id(&again.path)?, selected_id);
    assert!(store.references(&again.path, &again.path)?.is_empty());
    assert_eq!(
        a.call(method, delete(&selected_id)).await?["error"]["code"],
        "permission_denied"
    );

    // A second host obtains an independent, fresh authorization. The old pin stays retired.
    let fresh = home.join("fresh.link");
    let _fresh_host = start(
        &home,
        "127.0.0.1:0",
        &fresh,
        None,
        false,
        &[("--allow-remove-folder", &again.path)],
    )?;
    assert_eq!(
        b.call(method, delete(&selected_id)).await?["error"]["code"],
        "permission_denied"
    );
    let request = ruca_workspace::folders::Delete {
        folder_workspace_id: selected_id,
        require_unique_id: true,
        run_hooks: false,
        allow_failed_archive_hook: false,
    };
    let result = inspect(
        Offer::read_file(&fresh)?,
        ruca_remote::RuntimeRequest::FolderDelete(request),
    )
    .await?;
    assert_eq!(result["result"], json!({"deleted":true}));
    assert_eq!(chats.info(chat)?.id, chat);
    Ok(())
}

#[tokio::test]
async fn folder_creation_registers_only_the_approved_group_directory_and_replays_once() -> Result<()>
{
    use super::peer::Peer;
    use ruca_transport::offer::ParsedOffer;
    let area = tempdir()?;
    let base = ruca_workspace::canonical_path(area.path())?;
    let home = base.join("private");
    let group_root = base.join("group");
    let target = group_root.join("목록");
    let replacement = group_root.join("rename-me");
    let fallback = base.join("default");
    for path in [&home, &target, &replacement, &fallback] {
        fs::create_dir_all(path)?;
    }
    fs::write(target.join("notes"), "kept")?;
    let store = Store::new(home.clone());
    let group = store.create_group("Approved", None, Some(&group_root))?;
    let other = store.create_group("Different group", None, Some(&group_root))?;
    let default_group = store.create_group("Parent by default", None, Some(&fallback))?;
    let link = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for (id, path) in [
        (&group.id, &target),
        (&group.id, &replacement),
        (&default_group.id, &fallback),
    ] {
        cmd.arg("--allow-create-folder").arg(id).arg(path);
    }
    let _host = start_command(cmd, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "folderWorkspace.create";
    let task = json!({"provider":"github","type":"issue","number":8,"title":"Issue","url":"https://github.com/owner/repo/issues/8"});
    let req = json!({"projectGroupId":group.id,"folderPath":target,"name":"Research", "linkedTask":task,
                   "setupDecision":"skip","runHooks":false,"connectionId":null});
    assert_eq!(
        phone.call(method, req.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call("folderWorkspace.list", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    for bad in [
        json!({"projectGroupId":other.id,"folderPath":target}),
        json!({"projectGroupId":group.id,"folderPath":base}),
        json!({"projectGroupId":group.id,"folderPath":group_root.join("not-created")}),
        json!({"projectGroupId":group.id}),
    ] {
        assert_eq!(
            a.call(method, bad).await?["error"]["code"],
            "permission_denied"
        );
    }
    for (field, value, code) in [
        (
            "connectionId",
            json!("other-host"),
            "unsupported_create_options",
        ),
        ("runHooks", json!(true), "unsupported_create_options"),
        ("setupDecision", json!("run"), "unsupported_create_options"),
        ("startupCommand", json!("unsupported"), "invalid_params"),
        ("linkedTask", json!({"provider":"bad"}), "invalid_params"),
    ] {
        let mut bad = req.clone();
        bad[field] = value;
        assert_eq!(a.call(method, bad).await?["error"]["code"], code);
    }
    assert!(store.folders()?.rows.is_empty());
    assert!(!group_root.join("not-created").exists());
    let (one, two) = tokio::join!(a.call(method, req.clone()), b.call(method, req.clone()));
    let created = one?["result"]["folderWorkspace"].clone();
    assert_eq!(two?["result"]["folderWorkspace"], created);
    assert_eq!(created["folderPath"], json!(target));
    assert_eq!(created["linkedTask"], task);
    assert_eq!(created["name"], "Research");
    assert_eq!(created["projectGroupId"], group.id);
    assert!(created["createdAt"].as_u64().unwrap() > 0);
    assert_eq!(created["updatedAt"], created["createdAt"]);
    let folders = store.folders()?;
    assert_eq!(folders.rows.len(), 1);
    assert_eq!(serde_json::to_value(&folders.rows[0])?, created);
    assert_eq!(
        store
            .groups()?
            .iter()
            .find(|g| g.id == group.id)
            .unwrap()
            .projects
            .as_slice(),
        std::slice::from_ref(&target)
    );
    assert_eq!(fs::read(target.join("notes"))?, b"kept");
    assert_eq!(fs::read_dir(&target)?.count(), 1);

    store.update_folder(serde_json::from_value(json!({"folderWorkspaceId":created["id"],"updates":{"name":"Later edit","comment":"owner-only note"}}))?,|_|true)?;
    assert_eq!(
        a.call(method, req.clone()).await?["result"]["folderWorkspace"],
        created
    );
    let mut different = req.clone();
    different["name"] = json!("Overwrite");
    assert_eq!(
        a.call(method, different).await?["error"]["code"],
        "folder_conflict"
    );
    assert_eq!(store.folders()?.rows[0].comment, "owner-only note");
    assert_eq!(store.folders()?.rows[0].name, "Later edit");

    let fallback_request: ruca_workspace::folders::Create =
        serde_json::from_value(json!({"projectGroupId":default_group.id}))?;
    let row = inspect(
        Offer::read_file(&link)?,
        ruca_remote::RuntimeRequest::FolderCreate(fallback_request),
    )
    .await?;
    assert_eq!(
        row["result"]["folderWorkspace"]["folderPath"],
        json!(fallback)
    );
    for default_path in [json!(null), json!("  ")] {
        let replay = a
            .call(
                method,
                json!({"projectGroupId":default_group.id, "folderPath":default_path}),
            )
            .await?;
        assert_eq!(replay["result"], row["result"]);
    }
    store.remove(&fallback)?;
    assert_eq!(
        a.call(
            method,
            json!({"projectGroupId":default_group.id,"folderPath":null})
        )
        .await?["error"]["code"],
        "folder_conflict"
    );

    #[cfg(unix)]
    {
        fs::rename(&replacement, group_root.join("old"))?;
        fs::create_dir(&replacement)?;
        assert_eq!(
            a.call(
                method,
                json!({"projectGroupId":group.id,"folderPath":replacement})
            )
            .await?["error"]["code"],
            "permission_denied"
        );
    }
    store.update_groups(vec![ruca_workspace::groups::Update {
        group_id: group.id.clone(),
        name: Some("Changed group".into()),
        hook_settings: None,
        root_project_order: None,
        is_collapsed: None,
        tab_order: None,
        color: None,
    }])?;
    assert_eq!(
        a.call(method, req.clone()).await?["error"]["code"],
        "permission_denied"
    );
    store.delete_group(&group.id)?;
    assert_eq!(
        a.call(method, req).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(store.list()?.len(), 1);
    assert_eq!(fs::read_to_string(target.join("notes"))?, "kept");
    Ok(())
}

#[tokio::test]
async fn folder_attachments_merge_two_peers_preserve_selection_and_replay_create() -> Result<()> {
    use super::peer::Peer;
    let tmp = tempdir()?;
    let area = ruca_workspace::canonical_path(tmp.path())?;
    let store = Store::new(area.join("profile"));
    let folder = area.join("work");
    fs::create_dir(&folder)?;
    fs::write(folder.join("untouched"), b"local data")?;
    let group = store.create_group("Research", None, Some(&folder))?;
    let approval = area.join("create.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--allow-create-folder").arg(&group.id).arg(&folder);
    let creation = start_command(
        cmd,
        store.profile_dir(),
        "127.0.0.1:0",
        &approval,
        None,
        &[],
    )?;
    let mut a = Peer::open(&approval).await?;
    let issue = |repo: &str, n: u64, title: &str| json!({"provider":"github","type":"issue","number":n,"url":format!("https://github.com/owner/{repo}/issues/{n}"),"title":title});
    let first = issue("one", 7, "First");
    let other = issue("two", 7, "Other repository");
    let review = json!({"provider":"gitlab","type":"mr","number":2,"url":"https://gitlab.com/owner/repo/-/merge_requests/2","title":"Review"});
    let request =
        json!({"projectGroupId":group.id,"linkedItems":[first, other, review],"linkedTask":review});
    let created =
        a.call("folderWorkspace.create", request.clone()).await?["result"]["folderWorkspace"]
            .clone();
    assert_eq!(created["linkedTask"], review);
    assert_eq!(created["linkedItems"], request["linkedItems"]);
    let id = created["id"].as_str().unwrap();
    let update = |fields: Value| json!({"folderWorkspaceId":id,"updates":fields});
    assert_eq!(
        a.call("folderWorkspace.update", update(json!({"linkedItems":[]})))
            .await?["error"]["code"],
        "permission_denied"
    );
    let runtime = area.join("edit.link");
    let mobile = area.join("mobile.link");
    let edit = start(
        store.profile_dir(),
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[("--edit-folder", &folder)],
    )?;
    let mut b = Peer::open(&runtime).await?;
    let mut c = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let mutate = "folderWorkspace.update";
    assert_eq!(
        phone
            .call(mutate, update(json!({"linkedItems":[]})))
            .await?["error"]["code"],
        "permission_denied"
    );

    // Two editors begin at the same list. The first changes a title, deletes the second repository's issue and adds another issue.
    let base = created["linkedItems"].clone();
    let added = issue("new", 8, "Added elsewhere");
    let mut renamed = first.clone();
    renamed["title"] = json!("Concurrent title");
    b.call(
        mutate,
        update(json!({"linkedItemsBase":base,"linkedItems":[renamed,review,added]})),
    )
    .await?;
    // A stale editor annotates the first URL and removes the selected review without resurrecting the deleted issue.
    let mut annotated = first.clone();
    annotated["url"] = json!("https://github.com/owner/one/issues/7#details");
    let changes = update(
        json!({"linkedItemsBase":base,"linkedItems":[annotated,other],"linkedItemsSelectionChanged":false}),
    );
    let result = c.call(mutate, changes.clone()).await?["result"]["folderWorkspace"].clone();
    annotated["title"] = renamed["title"].clone();
    assert_eq!(result["linkedItems"], json!([annotated, added]));
    assert_eq!(result["linkedTask"], annotated);
    let replay = b.call(mutate, changes).await?;
    assert_eq!(
        replay["result"]["folderWorkspace"]["linkedItems"],
        result["linkedItems"]
    );
    assert_eq!(
        a.call("folderWorkspace.create", request).await?["result"]["folderWorkspace"],
        created
    );
    assert_eq!(
        a.call(
            "folderWorkspace.create",
            json!({"projectGroupId":group.id,"linkedItems":[]})
        )
        .await?["error"]["code"],
        "folder_conflict"
    );
    let references = store.references(&folder, &folder)?;
    assert_eq!(references.len(), 2);
    assert_eq!(references.iter().filter(|r| r.selected).count(), 1);
    let invalid = json!({"linkedItems":[{"provider":"github","type":"issue","number":0}],"comment":"must roll back"});
    assert_eq!(
        c.call(mutate, update(invalid)).await?["error"]["code"],
        "invalid_params"
    );
    for fields in [
        json!({"linkedItems":null}),
        json!({"linkedTask":null,"linkedItemsBase":[{"provider":"github","type":"issue","number":0}]}),
        json!({"linkedItems":[{"provider":"github","type":"issue","number":7,"url":"https://user:pwd@example.invalid/"}]}),
        json!({"linkedItems":[{"provider":"github","type":"issue","number":7,"taskSourceContext":{"accountLabel":"outside"}}]}),
        json!({"linkedItems":vec![first.clone();129]}),
    ] {
        assert_eq!(
            b.call(mutate, update(fields)).await?["error"]["code"],
            "invalid_params"
        );
    }
    let list = b.call("folderWorkspace.list", json!({})).await?;
    let saved = &list["result"]["folderWorkspaces"][0];
    assert_eq!(saved["linkedItems"], result["linkedItems"]);
    assert_eq!(saved["comment"], "");
    // Requesting a review-only list clears a removed issue primary. A selection flag alone cannot select a folder review.
    let review_only=c.call(mutate,update(json!({"linkedItems":[review],"linkedItemsBase":result["linkedItems"],"linkedItemsSelectionChanged":true}))).await?;
    assert_eq!(
        review_only["result"]["folderWorkspace"]["linkedItems"],
        json!([review])
    );
    assert!(review_only["result"]["folderWorkspace"]["linkedTask"].is_null());
    let chosen = c.call(mutate, update(json!({"linkedTask":review}))).await?;
    assert_eq!(chosen["result"]["folderWorkspace"]["linkedTask"], review);
    drop(edit);
    drop(creation);
    let saved = serde_json::to_value(store.folders()?.rows)?;
    assert_eq!(saved[0]["linkedItems"], json!([review]));
    assert_eq!(saved[0]["linkedTask"], review);
    assert_eq!(fs::read(folder.join("untouched"))?, b"local data");
    Ok(())
}
