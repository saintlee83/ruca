use super::*;
use orca_remote::RuntimeRequest::{FolderPathStatus, FolderWorkspaces};
use orca_workspace::{folders::Selector, workspace_meta::Patch};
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
    assert_eq!(read(by_id()).await?["error"]["code"], "permission_denied");
    assert_eq!(
        read(FolderWorkspaces).await?["result"]["folderWorkspaces"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn folder_update_is_scoped_atomic_and_preserves_effective_metadata_across_restart()
-> Result<()> {
    use super::peer::Peer;
    use orca_transport::offer::ParsedOffer;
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
            .find_references(url, None, Some(&edit.path), true, 1)?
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
